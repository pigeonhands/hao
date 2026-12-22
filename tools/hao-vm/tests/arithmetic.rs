//! Arithmetic faults in a concrete run throw the exception .NET throws, and
//! only that: a checked float conversion in range is a value, a native
//! integer mixes with an `int32`, and an unspecified result stops the run.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::value::FloatWidth;
use hao_vm::{run_method, run_method_explained, Value, VmError};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Arith", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Arith", "Holder").unwrap();
    Fixture { module, holder }
}

impl Fixture {
    /// `static <ret> Entry() { <body> }`
    fn method(&mut self, ret: TypeSig, body: impl FnOnce(&mut Emitter)) -> Entry<Method> {
        self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(Emitter::build(body)),
        )
    }

    /// `try { <body>; return 0; } catch (<exception>) { return 1; }`, where
    /// `<body>` leaves nothing on the stack.
    fn caught(&mut self, exception: SystemType, body: impl FnOnce(&mut Emitter)) -> Option<Value> {
        let exception = self.module.corlib_type(exception).unwrap();
        let mut emit = Emitter::new();
        let result = emit.declare_local(TypeSig::INT32);
        emit.try_catch(
            exception,
            |e| {
                body(e);
                e.ldc_i4(0).stloc(result);
            },
            |e| {
                e.op(OpCode::Pop).ldc_i4(1).stloc(result);
            },
        );
        emit.ldloc(result).ret();
        let method = self.holder.add_method(
            Method::public_static("Caught", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(emit.finish()),
        );
        run_method(&method, &[])
    }
}

fn ldc_r8(e: &mut Emitter, value: f64) {
    e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(value)));
}

#[test]
fn a_checked_float_conversion_in_range_is_its_value() {
    let mut f = fixture();
    let method = f.method(TypeSig::INT32, |e| {
        ldc_r8(e, 41.75);
        e.op(OpCode::Conv_Ovf_I4).ret();
    });
    assert_eq!(run_method(&method, &[]), Some(Value::I32(41)));
}

#[test]
fn a_checked_float_conversion_out_of_range_throws_overflow() {
    let mut f = fixture();
    let thrown = f.caught(SystemType::OverflowException, |e| {
        ldc_r8(e, 300.0);
        e.op(OpCode::Conv_Ovf_U1).op(OpCode::Pop);
    });
    assert_eq!(thrown, Some(Value::I32(1)));
    let nan = f.caught(SystemType::OverflowException, |e| {
        ldc_r8(e, f64::NAN);
        e.op(OpCode::Conv_Ovf_I8).op(OpCode::Pop);
    });
    assert_eq!(nan, Some(Value::I32(1)));
}

#[test]
fn integer_division_by_zero_throws_divide_by_zero() {
    let mut f = fixture();
    let thrown = f.caught(SystemType::DivideByZeroException, |e| {
        e.ldc_i4(7).ldc_i4(0).op(OpCode::Rem).op(OpCode::Pop);
    });
    assert_eq!(thrown, Some(Value::I32(1)));
    let overflow = f.caught(SystemType::OverflowException, |e| {
        e.ldc_i4(i32::MIN)
            .ldc_i4(-1)
            .op(OpCode::Div)
            .op(OpCode::Pop);
    });
    assert_eq!(overflow, Some(Value::I32(1)));
}

#[test]
fn a_native_int_mixes_with_an_int32_without_a_spurious_overflow() {
    let mut f = fixture();
    let field = f.holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Offset",
        FieldSig {
            ty: TypeSig::NATIVE_INT,
        },
    ));
    // static long Entry() => (long)(checked(Offset + 2) + (nint)40);
    let method = f.method(TypeSig::INT64, |e| {
        e.ldsfld(field.clone())
            .ldc_i4(2)
            .op(OpCode::Add_Ovf)
            .ldc_i4(40)
            .op(OpCode::Conv_I)
            .op(OpCode::Add)
            .op(OpCode::Conv_I8)
            .ret();
    });
    let mut statics = hao_vm::StaticStore::new();
    statics.mark_initialized(&f.holder);
    assert_eq!(
        hao_vm::Run::method(&method).statics(&mut statics).value(),
        Some(Value::I64(42))
    );
}

#[test]
fn an_unspecified_conversion_stops_the_run() {
    let mut f = fixture();
    let method = f.method(TypeSig::INT32, |e| {
        ldc_r8(e, f64::NAN);
        e.op(OpCode::Conv_I4).ret();
    });
    assert!(matches!(
        run_method_explained(&method, &[]),
        Err(VmError::Unresolved(_))
    ));
}

#[test]
fn float32_arithmetic_rounds_to_float32() {
    let mut f = fixture();
    let method = f.method(TypeSig::FLOAT32, |e| {
        e.emit(Instruction::new(
            OpCode::Ldc_R4,
            Operand::Float32(16_777_216.0),
        ));
        e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.0)));
        e.op(OpCode::Add).ret();
    });
    assert_eq!(
        run_method(&method, &[]),
        Some(Value::F64(16_777_216.0, FloatWidth::R4))
    );
}
