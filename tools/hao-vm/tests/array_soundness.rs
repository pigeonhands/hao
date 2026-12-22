//! What arrays hold: a typed store narrows to the element type and a typed
//! load extends from its width, and the abstract emulator forgets an array's
//! contents once code it doesn't follow may have changed them.

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::interp::StaticStore;
use hao_vm::value::Value;
use hao_vm::Emulator;

fn emulate(args: &[Value], body: &MethodBody) -> Value {
    let mut emu = Emulator::new(args.len(), body.locals.len());
    for (i, arg) in args.iter().enumerate() {
        emu.set_arg(i, arg.clone());
    }
    for insn in &body.instructions {
        emu.emulate(insn);
    }
    emu.peek()
}

#[test]
fn a_store_narrows_to_the_element_type_and_a_load_extends() {
    let bytes = Value::byte_array(&[0; 2]);
    // a[0] = 300; return a[0];  (a: byte[])
    let stored = Emitter::build(|e| {
        e.ldarg(0).ldc_i4(0).ldc_i4(300).op(OpCode::Stelem_I1);
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(
        emulate(std::slice::from_ref(&bytes), &stored),
        Value::I32(44)
    );
    // a[1] = 200; return (sbyte)a[1] read by ldelem.i1
    let signed = Emitter::build(|e| {
        e.ldarg(0).ldc_i4(1).ldc_i4(200).op(OpCode::Stelem_I1);
        e.ldarg(0).ldc_i4(1).op(OpCode::Ldelem_I1);
    });
    assert_eq!(emulate(&[bytes], &signed), Value::I32(-56));
}

#[test]
fn a_store_at_an_unknown_index_forgets_every_element() {
    let bytes = Value::byte_array(&[1, 2]);
    let body = Emitter::build(|e| {
        e.ldarg(0).ldarg(1).ldc_i4(9).op(OpCode::Stelem_I1);
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(emulate(&[bytes, Value::Unknown], &body), Value::Unknown);
}

struct Fixture {
    _module: Module,
    reader: Entry<Method>,
    field: Entry<Field>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Arr", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let holder = module.add_static_class("Arr", "Holder").unwrap();
    let bytes = TypeSig::SzArray(Box::new(TypeSig::ValueType(byte)));
    // static extern void Read(byte[] buffer)  (another assembly's, say)
    let reader = holder.add_method(Method::public_static(
        "Read",
        MethodSig::new_static(TypeSig::VOID, vec![bytes.clone()]),
    ));
    let field = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Buffer",
        FieldSig { ty: bytes },
    ));
    Fixture {
        _module: module,
        reader,
        field,
    }
}

#[test]
fn an_array_passed_to_a_call_is_forgotten() {
    let f = fixture();
    // Read(b); return b[0];
    let body = Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(f.reader.clone()));
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(emulate(&[Value::byte_array(&[7])], &body), Value::Unknown);
    // The array is forgotten too, not only its contents: a write after the
    // call isn't taken as what it holds.
    let rewritten = Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(f.reader.clone()));
        e.ldarg(0).ldc_i4(0).ldc_i4(5).op(OpCode::Stelem_I1);
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(
        emulate(&[Value::byte_array(&[7])], &rewritten),
        Value::Unknown
    );
}

#[test]
fn an_array_stored_to_a_field_is_forgotten() {
    let f = fixture();
    // Buffer = b; b[0] = 5; Read(null); return b[0];
    let body = Emitter::build(|e| {
        e.ldarg(0).stsfld(f.field.clone());
        e.ldarg(0).ldc_i4(0).ldc_i4(5).op(OpCode::Stelem_I1);
        e.op(OpCode::Ldnull)
            .emit(Instruction::call(f.reader.clone()));
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(emulate(&[Value::byte_array(&[7])], &body), Value::Unknown);
}

#[test]
fn an_array_element_pointer_passed_to_a_call_is_forgotten() {
    let f = fixture();
    let body = Emitter::build(|e| {
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelema);
        e.emit(Instruction::call(f.reader.clone()));
        e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_U1);
    });
    assert_eq!(emulate(&[Value::byte_array(&[7])], &body), Value::Unknown);
}

#[test]
fn a_concrete_run_narrows_fields_and_statics() {
    let mut module = Module::new("Arr", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Arr", "Holder").unwrap();
    let small = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Small",
        FieldSig {
            ty: TypeSig::Primitive(PrimitiveType::I2),
        },
    ));
    // Small = 0x18000; return Small;
    let body = Emitter::build(|e| {
        e.ldc_i4(0x18000).stsfld(small.clone());
        e.ldsfld(small.clone()).ret();
    });
    assert_eq!(
        hao_vm::Run::body(&body)
            .statics(&mut StaticStore::new())
            .value(),
        Some(Value::I32(-0x8000))
    );
}
