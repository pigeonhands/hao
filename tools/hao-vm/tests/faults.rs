//! The runtime's own checks throw, as in .NET: dereferencing `null` throws
//! `NullReferenceException`, an index outside an array
//! `IndexOutOfRangeException`. The caller's `catch` sees them.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{ObjectMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    field: Entry<Field>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Faults", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Faults", "Holder").unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let node = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Faults",
        "Node",
        Some(object),
    ));
    let field = node.add_field(Field::new(
        FieldFlags::Public,
        "Value",
        FieldSig { ty: TypeSig::INT32 },
    ));
    Fixture {
        module,
        holder,
        field,
    }
}

impl Fixture {
    /// `try { <body>; return 0; } catch (<exception>) { return 1; }`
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
            Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![]))
                .with_body(emit.finish()),
        );
        run_method(&method, &[])
    }
}

const NULL_REFERENCE: SystemType = SystemType::NullReferenceException;
const OUT_OF_RANGE: SystemType = SystemType::IndexOutOfRangeException;

#[test]
fn a_field_of_null_throws() {
    let mut f = fixture();
    let field = f.field.clone();
    let read = f.caught(NULL_REFERENCE, |e| {
        e.op(OpCode::Ldnull).ldfld(field.clone()).op(OpCode::Pop);
    });
    assert_eq!(read, Some(Value::I32(1)));
    let write = f.caught(NULL_REFERENCE, |e| {
        e.op(OpCode::Ldnull).ldc_i4(5).stfld(field);
    });
    assert_eq!(write, Some(Value::I32(1)));
}

#[test]
fn a_virtual_call_on_null_throws() {
    let mut f = fixture();
    let to_string = f
        .module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let thrown = f.caught(NULL_REFERENCE, |e| {
        e.op(OpCode::Ldnull).callvirt(to_string).op(OpCode::Pop);
    });
    assert_eq!(thrown, Some(Value::I32(1)));
}

#[test]
fn the_length_of_a_null_array_throws() {
    let mut f = fixture();
    let thrown = f.caught(NULL_REFERENCE, |e| {
        e.op(OpCode::Ldnull).op(OpCode::Ldlen).op(OpCode::Pop);
    });
    assert_eq!(thrown, Some(Value::I32(1)));
}

#[test]
fn an_index_outside_the_array_throws() {
    let mut f = fixture();
    let int = f.module.corlib_type(SystemType::Int32).unwrap();
    let read = f.caught(OUT_OF_RANGE, |e| {
        e.ldc_i4(2).newarr(int.clone());
        e.ldc_i4(2).op(OpCode::Ldelem_I4).op(OpCode::Pop);
    });
    assert_eq!(read, Some(Value::I32(1)));
    let write = f.caught(OUT_OF_RANGE, |e| {
        e.ldc_i4(2).newarr(int.clone());
        e.ldc_i4(-1).ldc_i4(7).op(OpCode::Stelem_I4);
    });
    assert_eq!(write, Some(Value::I32(1)));
    // In range, nothing is thrown.
    let fine = f.caught(OUT_OF_RANGE, |e| {
        e.ldc_i4(2).newarr(int);
        e.ldc_i4(1).op(OpCode::Ldelem_I4).op(OpCode::Pop);
    });
    assert_eq!(fine, Some(Value::I32(0)));
}
