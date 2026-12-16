//! The basic-block CFG round-trips a body unchanged, and a reordered layout is
//! still correct — the latter checked by running it under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::blocks::Cfg;

/// `max(a, b)` as a method body: exercises a conditional branch and a join.
fn max_body() -> MethodBody {
    Emitter::build(|e| {
        let use_b = e.label();
        e.ldarg(0).ldarg(1).branch(OpCode::Blt, use_b); // if a < b goto use_b
        e.ldarg(0).ret();
        e.mark(use_b);
        e.ldarg(1).ret();
    })
}

/// A body with a switch.
fn switch_body() -> MethodBody {
    Emitter::build(|e| {
        let a = e.label();
        let b = e.label();
        let done = e.label();
        e.ldarg(0).switch(vec![a, b]);
        e.ldc_i4(100).branch(OpCode::Br, done);
        e.mark(a);
        e.ldc_i4(200).branch(OpCode::Br, done);
        e.mark(b);
        e.ldc_i4(300).branch(OpCode::Br, done);
        e.mark(done);
        e.ret();
    })
}

/// A body with a try/catch.
fn try_catch_body(exception: TypeDefOrRef) -> MethodBody {
    Emitter::build(|e| {
        let done = e.label();
        e.try_catch(
            exception,
            |e| {
                e.ldc_i4(1).pop();
            },
            |e| {
                e.pop();
            },
        );
        e.mark(done);
        e.ret();
    })
}

fn assert_identity(body: &MethodBody) {
    let cfg = Cfg::parse(body);
    let round = cfg.generate_identity();
    assert_eq!(
        round.instructions, body.instructions,
        "instructions differ after identity round-trip"
    );
    assert_eq!(
        round.exception_handlers, body.exception_handlers,
        "handlers differ after identity round-trip"
    );
}

#[test]
fn identity_round_trip_conditional() {
    assert_identity(&max_body());
}

#[test]
fn identity_round_trip_switch() {
    assert_identity(&switch_body());
}

#[test]
fn identity_round_trip_try_catch() {
    // Build a throwaway module just to get a TypeDefOrRef for the catch type.
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let exception = module.corlib_type(SystemType::Object).unwrap();
    assert_identity(&try_catch_body(exception));
}

#[test]
fn parses_expected_block_count() {
    let cfg = Cfg::parse(&max_body());
    // blocks: [ldarg0,ldarg1,blt] [ldarg0,ret] [ldarg1,ret]
    assert_eq!(cfg.len(), 3, "expected 3 basic blocks");
}

/// Reorder the non-entry blocks and confirm the body still computes the same
/// result when run. Uses a method with no exception handlers.
#[test]
fn reordered_layout_preserves_behaviour() {
    let mut module = Module::new("Reorder", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    // int Choose(int x): if (x > 0) return 111; else return 222;
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let choose = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Choose",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let pos = e.label();
            e.ldarg(0).ldc_i4(0).branch(OpCode::Bgt, pos);
            e.ldc_i4(222).ret();
            e.mark(pos);
            e.ldc_i4(111).ret();
        })),
    );

    // Reorder Choose's blocks (keep entry first, reverse the rest).
    {
        let cfg = {
            let m = choose.get();
            Cfg::parse(m.body.as_ref().unwrap())
        };
        let n = cfg.len();
        let mut order: Vec<usize> = (0..n).collect();
        order[1..].reverse();
        let new_body = cfg.generate(&order);
        choose.get_mut().body = Some(new_body);
    }

    // Main: Console.WriteLine(Choose(5)); Console.WriteLine(Choose(-3));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).emit(Instruction::call(choose.clone()));
            e.emit(Instruction::call(write_line.clone()));
            e.ldc_i4(-3).emit(Instruction::call(choose));
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    let data = module.write().expect("write reordered module");
    let reloaded = Module::from_bytes(&data).expect("reload");
    assert!(reloaded.entry_point.is_some());

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("blocks_reorder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Reorder.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Reorder.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Reorder.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "reordered exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "111\n222\n");
}
