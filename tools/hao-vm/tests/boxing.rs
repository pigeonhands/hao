//! Typed boxing: a box is a non-null object that remembers the type it was
//! boxed as, which `isinst`, `unbox.any`, `ToString` and `Convert` read.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{ConvertMethod, ObjectMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Boxing", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `static <ret> name() { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Boxing", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![]))
            .with_body(Emitter::build(body)),
    )
}

/// `<test> ? 1 : 0` for a reference on the stack: whether it is non-null.
fn non_null(e: &mut Emitter) {
    let yes = e.label();
    let end = e.label();
    e.branch(OpCode::Brtrue, yes);
    e.ldc_i4(0).branch(OpCode::Br, end);
    e.mark(yes);
    e.ldc_i4(1);
    e.mark(end);
}

#[test]
fn a_box_of_zero_is_not_null() {
    // object o = 0; return o != null;
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "Zero", TypeSig::INT32, move |e| {
        e.ldc_i4(0).box_(int);
        non_null(e);
        e.ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1)));
}

#[test]
fn isinst_matches_the_boxed_type_exactly() {
    // object o = 65 (an int); one bit per test that holds.
    let mut module = module();
    let types = [
        SystemType::Int32,     // 1: it is an int
        SystemType::Char,      // 2: not a char, though the bits are 'A'
        SystemType::ValueType, // 4: every box is a ValueType
        SystemType::String,    // 8: never a string
        SystemType::Int64,     // 16: not a long
    ]
    .map(|t| module.corlib_type(t).unwrap());
    let int = types[0].clone();
    let m = method(&mut module, "Is", TypeSig::INT32, move |e| {
        let boxed = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(65).box_(int).stloc(boxed);
        e.ldc_i4(0);
        for (bit, ty) in types.into_iter().enumerate() {
            e.ldloc(boxed).isinst(ty);
            non_null(e);
            e.ldc_i4(bit as i32).op(OpCode::Shl).op(OpCode::Or);
        }
        e.ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1 | 4)));
}

#[test]
fn unbox_any_checks_the_boxed_type() {
    // try { return (long)(object)7; } catch (InvalidCastException) { return -1; }
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let long = module.corlib_type(SystemType::Int64).unwrap();
    let invalid_cast = module
        .corlib_type(SystemType::InvalidCastException)
        .unwrap();
    let null_reference = module
        .corlib_type(SystemType::NullReferenceException)
        .unwrap();
    let int_again = int.clone();
    let wrong = method(&mut module, "Wrong", TypeSig::INT64, move |e| {
        let result = e.declare_local(TypeSig::INT64);
        e.try_catch(
            invalid_cast,
            |e| {
                e.ldc_i4(7).box_(int).unbox_any(long).stloc(result);
            },
            |e| {
                e.pop().ldc_i8(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&wrong, &[]), Some(Value::I64(-1)));

    // try { return (int)(object)null; } catch (NullReferenceException) { return -2; }
    let null = method(&mut module, "Null", TypeSig::INT32, move |e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            null_reference,
            |e| {
                e.op(OpCode::Ldnull).unbox_any(int_again).stloc(result);
            },
            |e| {
                e.pop().ldc_i4(-2).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&null, &[]), Some(Value::I32(-2)));
}

#[test]
fn an_enum_unboxes_as_its_underlying_type_but_isnt_one() {
    // enum Color { Red, Green, Blue }   object o = Color.Blue;
    let mut module = module();
    let enum_type = module.corlib_type(SystemType::Enum).unwrap();
    let color = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Boxing",
        "Color",
        Some(enum_type.clone()),
    ));
    color.add_field(Field::new(
        FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
        "value__",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let color_box = color.clone();
    // (int)o == 2, o is int (no), o is Enum (yes): 2 + 0 + 10
    let m = method(&mut module, "Unbox", TypeSig::INT32, move |e| {
        let boxed = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(2).box_(color_box).stloc(boxed);
        e.ldloc(boxed).unbox_any(int.clone());
        e.ldloc(boxed).isinst(int);
        non_null(e);
        e.op(OpCode::Add);
        e.ldloc(boxed).isinst(enum_type);
        non_null(e);
        e.ldc_i4(10).op(OpCode::Mul).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(12)));
}

#[test]
fn to_string_and_convert_read_the_boxed_type() {
    // ((object)true).ToString()
    let mut module = module();
    let boolean = module.corlib_type(SystemType::Boolean).unwrap();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let m = method(&mut module, "Text", TypeSig::STRING, move |e| {
        e.ldc_i4(1).box_(boolean).callvirt(to_string).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::Str("True".into())));

    // Convert.ToInt64((object)uint.MaxValue): the box is a uint, so 2^32 - 1.
    let uint = module.corlib_type(SystemType::UInt32).unwrap();
    let to_int64 = module
        .import_well_known_method(ConvertMethod::ToInt64Obj)
        .unwrap();
    let m = method(&mut module, "Convert", TypeSig::INT64, move |e| {
        e.ldc_i4(-1).box_(uint).call(to_int64).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I64(0xFFFF_FFFF)));
}

fn class(module: &mut Module, name: &str) -> (Entry<TypeDef>, Entry<Method>) {
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Boxing",
        name,
        Some(object),
    ));
    let ctor = ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    (ty, ctor)
}

fn typed(opcode: OpCode, ty: impl Into<MemberToken>) -> hao::dotnet::il::Instruction {
    hao::dotnet::il::Instruction::new(opcode, hao::dotnet::il::Operand::Token(ty.into()))
}

#[test]
fn boxing_a_reference_type_leaves_the_reference() {
    // `box T` where T is a class, as shared generic code instantiated on a
    // class does: the reference itself, which may be null.
    let mut module = module();
    let (thing, _) = class(&mut module, "Thing");
    // static bool IsSet(Thing t) => (object)t != null;
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.emit(typed(OpCode::Box, thing.clone()));
        non_null(e);
        e.ret();
    });
    let run = |arg: Value| hao_vm::Run::body(&body).args(&[arg]).value();
    assert_eq!(run(Value::Null), Some(Value::I32(0)));
    // Whether an unknown reference is null isn't known.
    assert_eq!(run(Value::Unknown), None);
    let instance = hao_vm::ObjectBuilder::new(thing).build();
    assert_eq!(run(instance), Some(Value::I32(1)));
}

#[test]
fn unbox_any_to_a_reference_type_is_a_cast() {
    let mut module = module();
    let (thing, new_thing) = class(&mut module, "Thing");
    let (other, new_other) = class(&mut module, "Other");
    let invalid_cast = module
        .corlib_type(SystemType::InvalidCastException)
        .unwrap();
    // try { var t = (Thing)(object)new <made>(); return 1; }
    // catch (InvalidCastException) { return 2; }
    let cast = |made: Entry<Method>, to: Entry<TypeDef>| {
        let invalid_cast = invalid_cast.clone();
        Emitter::build(move |e| {
            let done = e.label();
            let result = e.declare_local(TypeSig::INT32);
            e.try_catch(
                invalid_cast,
                |e| {
                    e.newobj(made);
                    e.emit(typed(OpCode::Unbox_Any, to));
                    e.op(OpCode::Pop).ldc_i4(1).stloc(result);
                    e.branch(OpCode::Leave, done);
                },
                |e| {
                    e.op(OpCode::Pop).ldc_i4(2).stloc(result);
                    e.branch(OpCode::Leave, done);
                },
            );
            e.mark(done);
            e.ldloc(result).ret();
        })
    };
    let same = cast(new_thing, thing.clone());
    assert_eq!(hao_vm::Run::body(&same).value(), Some(Value::I32(1)));
    let different = cast(new_other, thing);
    assert_eq!(hao_vm::Run::body(&different).value(), Some(Value::I32(2)));
    let _ = other;
}

#[test]
fn unbox_any_of_a_reference_to_a_value_type_throws() {
    let mut module = module();
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    // return (int)(object)"text";
    let body = Emitter::build(|e| {
        e.ldstr("text");
        e.emit(typed(OpCode::Unbox_Any, int32));
        e.ret();
    });
    match hao_vm::Run::body(&body).explained() {
        Err(hao_vm::VmError::Threw { description, .. }) => {
            assert_eq!(description, "System.InvalidCastException")
        }
        other => panic!("expected an InvalidCastException, got {other:?}"),
    }
}
