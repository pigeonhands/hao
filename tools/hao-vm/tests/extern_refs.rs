//! `ref` and `out` arguments of a P/Invoke: the handler reads and writes
//! the caller's variable through the pointer it is handed.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::*;
use hao_vm::{ExternCall, ExternHandler, ExternOutcome, Host, Run, StaticStore, Value, VmOptions};

/// `bool TryRead(int seed, out int value)`: stores `seed * 2` to `value`.
struct Doubles;

impl ExternHandler for Doubles {
    fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
        let [Value::I32(seed), Value::ElemRef(cell, at)] = call.args else {
            return ExternOutcome::Bail;
        };
        cell.borrow_mut()[*at] = Value::I32(seed * 2);
        ExternOutcome::Value(Value::I32(1))
    }
}

struct Fixture {
    _module: Module,
    try_read: Entry<Method>,
    holder: Entry<TypeDef>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Refs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let library = module.add_module_ref("reader");
    let holder = module.add_static_class("Refs", "Holder").unwrap();
    let try_read = holder.add_method(Method::new_pinvoke(
        "TryRead",
        MethodSig::new_static(
            TypeSig::BOOL,
            vec![TypeSig::INT32, TypeSig::ByRef(Box::new(TypeSig::INT32))],
        ),
        library,
        "TryRead",
        PInvokeMapFlags::empty(),
    ));
    Fixture {
        _module: module,
        try_read,
        holder,
    }
}

fn run(method: &Entry<Method>, args: &[Value]) -> Option<Value> {
    let options = VmOptions {
        host: Host {
            pinvoke: Some(&Doubles),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    let mut statics = StaticStore::new();
    Run::method(method)
        .args(args)
        .statics(&mut statics)
        .options(options)
        .value()
}

fn caller(
    f: &Fixture,
    name: &str,
    params: Vec<TypeSig>,
    body: hao::dotnet::il::MethodBody,
) -> Entry<Method> {
    f.holder.add_method(
        Method::public_static(name, MethodSig::new_static(TypeSig::INT32, params)).with_body(body),
    )
}

#[test]
fn an_out_local_is_written_by_the_handler() {
    let f = fixture();
    let try_read = f.try_read.clone();
    // int value; TryRead(21, out value); return value;
    let body = Emitter::build(|e| {
        let value = e.declare_local(TypeSig::INT32);
        e.ldc_i4(21);
        e.emit(Instruction::new(OpCode::Ldloca_S, Operand::Local(value)));
        e.call(try_read).op(OpCode::Pop);
        e.ldloc(value).ret();
    });
    let method = caller(&f, "Local", vec![], body);
    assert_eq!(run(&method, &[]), Some(Value::I32(42)));
}

#[test]
fn an_out_argument_is_written_by_the_handler() {
    let f = fixture();
    let try_read = f.try_read.clone();
    // static int Argument(int value) { TryRead(4, out value); return value; }
    let body = Emitter::build(|e| {
        e.ldc_i4(4);
        e.emit(Instruction::ldarga(0));
        e.call(try_read).op(OpCode::Pop);
        e.ldarg(0).ret();
    });
    let method = caller(&f, "Argument", vec![TypeSig::INT32], body);
    assert_eq!(run(&method, &[Value::I32(0)]), Some(Value::I32(8)));
}

#[test]
fn an_out_static_is_written_by_the_handler() {
    let f = fixture();
    let try_read = f.try_read.clone();
    let slot = f.holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Slot",
        FieldSig { ty: TypeSig::INT32 },
    ));
    // TryRead(5, out Slot); return Slot;
    let body = Emitter::build(|e| {
        e.ldc_i4(5);
        e.emit(Instruction::new(
            OpCode::Ldsflda,
            Operand::Token(slot.clone().into()),
        ));
        e.call(try_read).op(OpCode::Pop);
        e.ldsfld(slot).ret();
    });
    let method = caller(&f, "Static", vec![], body);
    assert_eq!(run(&method, &[]), Some(Value::I32(10)));
}
