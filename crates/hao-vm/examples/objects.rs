//! Object support: generate an in-module class with a constructor, a field and
//! instance methods, then interpret code that news it up, mutates it, and reads
//! it back. The module is built in memory with `hao` — no input file.
//!
//! This stays hand-built on purpose: the ctor and `Inc`/`Get` bodies read and
//! write the field (`ldfld`/`stfld`), which `dotnet_class!` does not yet emit
//! for custom method bodies (see `object_input.rs` for the auto-property form
//! the macro does cover).
//!
//! Run with: `cargo run -p hao-vm --example objects`

use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{eval_with_statics, StaticStore, Value};

fn main() {
    // public class Counter {
    //     int N;
    //     Counter(int start) { N = start; }
    //     void Inc()         { N = N + 1; }
    //     int  Get()         { return N; }
    // }
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Demo",
        "Counter",
        Some(object),
    ));
    let field = class.add_field(Field::new(
        FieldFlags::Public,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let fld = || Operand::Token(field.clone().into());

    let ctor = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::RTSpecialName | MethodFlags::HideBySig,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::simple(OpCode::Ldarg_1),
                Instruction::new(OpCode::Stfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    let inc = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Inc",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, fld()),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Add),
                Instruction::new(OpCode::Stfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );

    // Counter c = new Counter(40); c.Inc(); c.Inc(); return c.Get();   => 42
    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(40),
            Instruction::newobj(ctor),
            Instruction::simple(OpCode::Stloc_0),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(inc.clone()),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(inc),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(get),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::OBJECT],
        ..Default::default()
    };

    // In-module construction/calls run in the stateful mode.
    let result = eval_with_statics(&caller, &[], &mut StaticStore::new());
    println!("new Counter(40); Inc(); Inc(); Get()  => {result:?}");
    assert_eq!(result, Some(Value::I32(42)));
}
