//! What typed locations hold and give back: string literals that aren't
//! valid UTF-16, arrays initialized from field data by element type,
//! zero-initialized locals, and struct values that are copies once loaded.

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::{RuntimeHelpersMethod, StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::{Emulator, Run, Value, VmString};

fn module() -> Module {
    Module::new("Typed", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

#[test]
fn a_literal_with_an_unpaired_surrogate_is_a_string() {
    let units = vec![0x61, 0xD800, 0x62];
    let literal = Instruction::new(OpCode::Ldstr, Operand::RawString(units.clone()));
    let expected = Value::Str(VmString::from_units(units));

    let mut emulator = Emulator::new(0, 0);
    emulator.emulate(&literal);
    assert_eq!(emulator.pop(), expected);

    let mut module = module();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let body = MethodBody {
        instructions: vec![literal.clone(), Instruction::ret()],
        ..Default::default()
    };
    assert_eq!(Run::body(&body).value(), Some(expected));
    let body = MethodBody {
        instructions: vec![literal, Instruction::callvirt(length), Instruction::ret()],
        ..Default::default()
    };
    assert_eq!(Run::body(&body).value(), Some(Value::I32(3)));
}

/// `var a = new <elem>[<len>] { <data> }; return a[<index>];`
fn initialized_element(
    element: SystemType,
    load: OpCode,
    data: Vec<u8>,
    len: i32,
    index: i32,
) -> Option<Value> {
    let mut module = module();
    let elem = module.corlib_type(element).unwrap();
    let init_array = module
        .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
        .unwrap();
    let holder = module.add_static_class("Typed", "Holder").unwrap();
    let mut field = Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "Data",
        FieldSig { ty: TypeSig::INT32 },
    );
    field.initial_value = Some(data);
    let data = holder.add_field(field);
    let body = Emitter::build(|e| {
        e.ldc_i4(len).newarr(elem).op(OpCode::Dup);
        e.emit(Instruction::ldtoken(data));
        e.emit(Instruction::call(init_array));
        e.ldc_i4(index).op(load).ret();
    });
    Run::body(&body).value()
}

#[test]
fn initialize_array_decodes_by_element_type() {
    let doubles: Vec<u8> = [1.5f64, -2.25]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    assert_eq!(
        initialized_element(SystemType::Double, OpCode::Ldelem_R8, doubles, 2, 1),
        Some(Value::F64(-2.25, hao_vm::value::FloatWidth::R8))
    );
    let singles: Vec<u8> = [0.5f32, 3.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(
        initialized_element(SystemType::Single, OpCode::Ldelem_R4, singles, 2, 0),
        Some(Value::F64(0.5, hao_vm::value::FloatWidth::R4))
    );
    let shorts: Vec<u8> = [-2i16, 5].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(
        initialized_element(SystemType::Int16, OpCode::Ldelem_I2, shorts, 2, 0),
        Some(Value::I32(-2))
    );
    let signed: Vec<u8> = vec![0xFF, 1];
    assert_eq!(
        initialized_element(SystemType::SByte, OpCode::Ldelem_I1, signed, 2, 0),
        Some(Value::I32(-1))
    );
    let longs: Vec<u8> = [7i64, -9].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(
        initialized_element(SystemType::Int64, OpCode::Ldelem_I8, longs, 2, 1),
        Some(Value::I64(-9))
    );
}

#[test]
fn locals_of_a_body_that_initializes_them_start_at_zero() {
    // int n; string s; return n + (s == null ? 5 : 0);
    let mut body = Emitter::build(|e| {
        let n = e.declare_local(TypeSig::INT32);
        let s = e.declare_local(TypeSig::STRING);
        let null = e.label();
        e.ldloc(n).ldloc(s).branch(OpCode::Brfalse, null);
        e.ret();
        e.mark(null);
        e.ldc_i4(5).op(OpCode::Add).ret();
    });
    assert!(body.init_locals);
    assert_eq!(Run::body(&body).value(), Some(Value::I32(5)));
    // Without `.locals init` what they hold isn't defined.
    body.init_locals = false;
    assert_eq!(Run::body(&body).value(), None);
}

struct Points {
    module: Module,
    point: Entry<TypeDef>,
    x: Entry<Field>,
}

/// `struct Point { public int X; }`
fn points() -> Points {
    let mut module = module();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let point = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Typed",
        "Point",
        Some(value_type),
    ));
    let x = point.add_field(Field::new(
        FieldFlags::Public,
        "X",
        FieldSig { ty: TypeSig::INT32 },
    ));
    Points { module, point, x }
}

impl Points {
    fn sig(&self) -> TypeSig {
        TypeSig::ValueType(TypeDefOrRef::TypeDef(self.point.clone()))
    }
}

#[test]
fn a_loaded_struct_is_a_copy_of_the_local() {
    let f = points();
    // Point p; p.X = 1; var seen = p /* on the stack */; p.X = 2; return seen.X;
    let body = Emitter::build(|e| {
        let p = e.declare_local(f.sig());
        e.ldloca(p).ldc_i4(1).stfld(f.x.clone());
        e.ldloc(p);
        e.ldloca(p).ldc_i4(2).stfld(f.x.clone());
        e.ldfld(f.x.clone()).ret();
    });
    assert_eq!(Run::body(&body).value(), Some(Value::I32(1)));
}

#[test]
fn a_loaded_struct_field_is_a_copy_of_the_field() {
    let mut f = points();
    let object = f.module.corlib_type(SystemType::Object).unwrap();
    let holder = f.module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Typed",
        "Holder",
        Some(object),
    ));
    let at = holder.add_field(Field::new(
        FieldFlags::Public,
        "At",
        FieldSig { ty: f.sig() },
    ));
    let ctor = holder.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    // var h = new Holder(); h.At.X = 1; var seen = h.At; h.At.X = 2; return seen.X;
    let body = Emitter::build(|e| {
        let h = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(holder.clone())));
        e.emit(Instruction::newobj(ctor));
        e.stloc(h);
        e.ldloc(h).emit(Instruction::ldflda(at.clone()));
        e.ldc_i4(1).stfld(f.x.clone());
        e.ldloc(h).ldfld(at.clone());
        e.ldloc(h).emit(Instruction::ldflda(at.clone()));
        e.ldc_i4(2).stfld(f.x.clone());
        e.ldfld(f.x.clone()).ret();
    });
    assert_eq!(Run::body(&body).value(), Some(Value::I32(1)));
}

#[test]
fn an_unwritten_struct_element_loads_as_a_zeroed_struct() {
    let f = points();
    // return new Point[2][1].X;
    let body = Emitter::build(|e| {
        e.ldc_i4(2).newarr(f.point.clone()).ldc_i4(1);
        e.emit(Instruction::new(
            OpCode::Ldelem,
            Operand::Token(f.point.clone().into()),
        ));
        e.ldfld(f.x.clone()).ret();
    });
    assert_eq!(Run::body(&body).value(), Some(Value::I32(0)));
    // The element itself is a struct, not a number.
    let body = Emitter::build(|e| {
        e.ldc_i4(2).newarr(f.point.clone()).ldc_i4(1);
        e.emit(Instruction::new(
            OpCode::Ldelem,
            Operand::Token(f.point.clone().into()),
        ));
        e.ret();
    });
    assert!(matches!(Run::body(&body).value(), Some(Value::Object(_))));
}

#[test]
fn a_loaded_struct_argument_is_a_copy_of_the_argument() {
    let mut f = points();
    let app = f.module.add_static_class("Typed", "App").unwrap();
    let x = f.x.clone();
    // static int Seen(Point p) { var seen = p; p.X = 2; return seen.X; }
    let seen = app.add_method(
        Method::public_static("Seen", MethodSig::new_static(TypeSig::INT32, vec![f.sig()]))
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.emit(Instruction::ldarga(0));
                e.ldc_i4(2).stfld(x.clone());
                e.ldfld(x).ret();
            })),
    );
    let point = hao_vm::ObjectBuilder::new(f.point.clone())
        .field(&f.x, Value::I32(1))
        .build();
    assert_eq!(
        Run::method(&seen).args(&[point]).value(),
        Some(Value::I32(1))
    );
}
