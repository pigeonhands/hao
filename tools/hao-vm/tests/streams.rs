//! `MemoryStream`: a byte the run doesn't know is never read or written as
//! if it were known, a stream over a caller's `byte[]` doesn't grow it, and
//! the work a stream call does is charged to the run's budgets.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{MemoryStreamMethod, StreamMethod, SystemType};
use hao::prelude::*;
use hao_vm::{Limit, Run, Value, VmError, VmLimits, VmOptions};

struct Io {
    module: Module,
}

impl Io {
    fn new() -> Self {
        Io {
            module: Module::new("Io", ModuleKind::Dll, TargetRuntime::NetCore(9)),
        }
    }

    fn method(
        &mut self,
        method: impl Into<hao::prelude::well_known::WellKnownMethod>,
    ) -> MemberToken {
        self.module.import_well_known_method(method).unwrap()
    }

    fn byte(&mut self) -> TypeDefOrRef {
        self.module.corlib_type(SystemType::Byte).unwrap()
    }
}

fn bytes(values: &[Value]) -> Value {
    Value::array(Some(TypeSig::Primitive(PrimitiveType::U1)), values.to_vec())
}

fn thrown(result: Result<Value, VmError>) -> String {
    match result {
        Err(VmError::Threw { description, .. }) => description,
        other => panic!("expected an exception, got {other:?}"),
    }
}

#[test]
fn reading_a_byte_the_run_doesnt_know_isnt_the_end_of_the_stream() {
    let mut io = Io::new();
    let (over, read_byte) = (
        io.method(MemoryStreamMethod::NewBytes),
        io.method(StreamMethod::ReadByte),
    );
    // return new MemoryStream(buffer).ReadByte();
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.emit(Instruction::newobj(over));
        e.emit(Instruction::callvirt(read_byte));
        e.ret();
    });
    let known = [bytes(&[Value::I32(7)])];
    assert_eq!(Run::body(&body).args(&known).value(), Some(Value::I32(7)));
    let empty = [bytes(&[])];
    assert_eq!(Run::body(&body).args(&empty).value(), Some(Value::I32(-1)));
    let unknown = [bytes(&[Value::Unknown])];
    assert_eq!(Run::body(&body).args(&unknown).value(), None);
}

#[test]
fn writing_a_byte_the_run_doesnt_know_doesnt_write_zero() {
    let mut io = Io::new();
    let (new, write, to_array) = (
        io.method(MemoryStreamMethod::New),
        io.method(StreamMethod::Write),
        io.method(MemoryStreamMethod::ToArray),
    );
    // var s = new MemoryStream(); s.Write(source, 0, 1); return s.ToArray()[0];
    let body = Emitter::build(|e| {
        e.emit(Instruction::newobj(new));
        e.op(OpCode::Dup).ldarg(0).ldc_i4(0).ldc_i4(1);
        e.emit(Instruction::callvirt(write));
        e.emit(Instruction::callvirt(to_array));
        e.ldc_i4(0).op(OpCode::Ldelem_U1).ret();
    });
    let known = [bytes(&[Value::I32(7)])];
    assert_eq!(Run::body(&body).args(&known).value(), Some(Value::I32(7)));
    let unknown = [bytes(&[Value::Unknown])];
    assert_eq!(Run::body(&body).args(&unknown).value(), None);
}

/// `var s = new MemoryStream(buffer); s.Write(source, 0, <count>); return buffer.Length;`
fn write_over_buffer(io: &mut Io, count: i32) -> hao::dotnet::il::MethodBody {
    let (over, write) = (
        io.method(MemoryStreamMethod::NewBytes),
        io.method(StreamMethod::Write),
    );
    Emitter::build(|e| {
        e.ldarg(0);
        e.emit(Instruction::newobj(over));
        e.ldarg(1).ldc_i4(0).ldc_i4(count);
        e.emit(Instruction::callvirt(write));
        e.ldarg(0).op(OpCode::Ldlen).op(OpCode::Conv_I4).ret();
    })
}

#[test]
fn a_stream_over_an_array_writes_it_but_doesnt_grow_it() {
    let mut io = Io::new();
    let source = bytes(&[Value::I32(1), Value::I32(2), Value::I32(3)]);

    let within = write_over_buffer(&mut io, 2);
    let buffer = bytes(&[Value::I32(0), Value::I32(0)]);
    let args = [buffer.clone(), source.clone()];
    assert_eq!(Run::body(&within).args(&args).value(), Some(Value::I32(2)));
    assert_eq!(buffer.as_bytes(), Some(vec![1, 2]));

    let past_the_end = write_over_buffer(&mut io, 3);
    let buffer = bytes(&[Value::I32(0), Value::I32(0)]);
    let args = [buffer.clone(), source];
    let exception = thrown(Run::body(&past_the_end).args(&args).explained());
    assert!(
        exception.starts_with("System.NotSupportedException"),
        "{exception}"
    );
    let Value::Array(items) = &buffer else {
        unreachable!()
    };
    assert_eq!(items.borrow().len(), 2);
}

#[test]
fn a_growing_stream_is_charged_to_the_heap_budget() {
    let mut io = Io::new();
    let byte = io.byte();
    let (new, write) = (
        io.method(MemoryStreamMethod::New),
        io.method(StreamMethod::Write),
    );
    // var chunk = new byte[1024]; var s = new MemoryStream();
    // while (true) s.Write(chunk, 0, 1024);
    let body = Emitter::build(|e| {
        let chunk = e.declare_local(TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1)));
        e.ldc_i4(1024).newarr(byte).stloc(chunk);
        e.emit(Instruction::newobj(new));
        let again = e.label();
        e.mark(again);
        e.op(OpCode::Dup).ldloc(chunk).ldc_i4(0).ldc_i4(1024);
        e.emit(Instruction::callvirt(write));
        e.branch(OpCode::Br, again);
    });
    let options = VmOptions {
        limits: VmLimits {
            heap_bytes: 1 << 20,
            steps: 1 << 30,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    let stopped = Run::body(&body).options(options).explained();
    assert!(
        matches!(stopped, Err(VmError::LimitExceeded(Limit::HeapBytes))),
        "{stopped:?}"
    );
}

#[test]
fn stream_reads_are_charged_to_the_step_budget() {
    let mut io = Io::new();
    let byte = io.byte();
    let (over, read) = (
        io.method(MemoryStreamMethod::NewBytes),
        io.method(StreamMethod::Read),
    );
    // var from = new byte[1 << 20]; var to = new byte[1 << 20];
    // while (true) new MemoryStream(from).Read(to, 0, 1 << 20);
    let body = Emitter::build(|e| {
        let array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
        let (from, to) = (e.declare_local(array.clone()), e.declare_local(array));
        e.ldc_i4(1 << 20).newarr(byte.clone()).stloc(from);
        e.ldc_i4(1 << 20).newarr(byte).stloc(to);
        let again = e.label();
        e.mark(again);
        e.ldloc(from);
        e.emit(Instruction::newobj(over));
        e.ldloc(to).ldc_i4(0).ldc_i4(1 << 20);
        e.emit(Instruction::callvirt(read));
        e.op(OpCode::Pop);
        e.branch(OpCode::Br, again);
    });
    let options = VmOptions {
        limits: VmLimits {
            steps: 100_000,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    let (_, report) = Run::body(&body).options(options).reported().unwrap();
    assert_eq!(report.limit_hit, Some(Limit::Steps));
    // Each megabyte read costs its share of steps, so the loop runs a few
    // times, not the tens of thousands its instruction count alone allows.
    assert!(report.steps < 200_000, "{}", report.steps);
}

/// `return new MemoryStream(from).<method>(buffer, offset, count);`, or 0 for
/// a `method` without a result, with `buffer`, `offset` and `count` as the
/// arguments.
fn transfer(io: &mut Io, method: StreamMethod) -> hao::dotnet::il::MethodBody {
    let byte = io.byte();
    let (over, transfer) = (io.method(MemoryStreamMethod::NewBytes), io.method(method));
    Emitter::build(|e| {
        e.ldc_i4(3).newarr(byte);
        e.emit(Instruction::newobj(over));
        e.ldarg(0).ldarg(1).ldarg(2);
        e.emit(Instruction::callvirt(transfer));
        if method == StreamMethod::Write {
            e.ldc_i4(0);
        }
        e.ret();
    })
}

#[test]
fn a_range_outside_the_buffer_throws() {
    let mut io = Io::new();
    let (read, write) = (
        transfer(&mut io, StreamMethod::Read),
        transfer(&mut io, StreamMethod::Write),
    );
    let buffer = || bytes(&[Value::I32(0), Value::I32(0)]);
    let args = |buffer, offset, count| [buffer, Value::I32(offset), Value::I32(count)];
    for body in [&read, &write] {
        for (offset, count) in [(0, 3), (1, 2), (3, 0), (-1, 1), (0, -1), (1, i32::MAX)] {
            let exception = thrown(
                Run::body(body)
                    .args(&args(buffer(), offset, count))
                    .explained(),
            );
            assert!(
                exception.starts_with("System.ArgumentOutOfRangeException"),
                "{offset}, {count}: {exception}"
            );
        }
        let exception = thrown(Run::body(body).args(&args(Value::Null, -1, -1)).explained());
        assert!(
            exception.starts_with("System.ArgumentNullException"),
            "{exception}"
        );
    }
    let run = |body, offset, count| Run::body(body).args(&args(buffer(), offset, count)).value();
    assert_eq!(run(&read, 0, 2), Some(Value::I32(2)));
    assert_eq!(run(&read, 2, 0), Some(Value::I32(0)));
    assert_eq!(run(&write, 0, 2), Some(Value::I32(0)));
}
