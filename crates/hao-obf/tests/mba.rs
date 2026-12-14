//! MBA substitution must emit well-typed IL. In particular `long` arithmetic
//! must not be rewritten (the expansions splice in `int32` constants), or the
//! JIT rejects the method with `InvalidProgramException`. This builds a module
//! mixing `int` and `long` arithmetic, obfuscates it, and runs it under
//! `dotnet`: a mistyped expansion would fail to JIT.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::mba::Mba;
use hao_obf::Obfuscator;

/// A console module whose `Main` computes `int` and `long` sums/differences and
/// prints each, exercising both the rewritten (int) and left-alone (long) paths.
fn arithmetic_module() -> Module {
    let mut module = Module::new("Mba", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let write_long = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT64]),
        )
        .unwrap();

    let holder = module.add_static_class("Mba", "Holder").unwrap();
    // static int IntOp(int a, int b) => (a + b) + (a - b)  (= 2a); all int-typed,
    // so both `add` and `sub` get MBA-expanded.
    let int_op = holder.add_method(
        Method::public_static(
            "IntOp",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add);
            e.ldarg(0).ldarg(1).op(OpCode::Sub);
            e.op(OpCode::Add).ret();
        })),
    );
    // static long LongOp(long a, long b) => (a + b) - (a - b)  (= 2b); must stay
    // int64-clean (left un-expanded) or the JIT rejects it.
    let long_op = holder.add_method(
        Method::public_static(
            "LongOp",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64, TypeSig::INT64]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add);
            e.ldarg(0).ldarg(1).op(OpCode::Sub);
            e.op(OpCode::Sub).ret();
        })),
    );

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7).ldc_i4(3).emit(Instruction::call(int_op));
            e.emit(Instruction::call(write_int));
            e.ldc_i8(7).ldc_i8(3).emit(Instruction::call(long_op));
            e.emit(Instruction::call(write_long));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn mba_output_is_well_typed_under_dotnet() {
    let mut module = arithmetic_module();
    Obfuscator::new()
        .add_protection(Mba::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mba_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Mba.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Mba.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Mba.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "MBA-obfuscated exe failed (likely mistyped IL): {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // IntOp(7,3) = (7+3)+(7-3) = 14 ; LongOp(7,3) = (7+3)-(7-3) = 6.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "14\n6\n");
}
