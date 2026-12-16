//! Control-flow flattening rewrites a method through a switch dispatcher while
//! preserving behaviour (checked by running under `dotnet`), and leaves unsafe
//! or ineligible methods untouched.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::controlflow::ControlFlow;
use hao_obf::protections::rename::{NameMode, Rename};
use hao_obf::Obfuscator;

/// A module with `int SumTo(int n)` (a loop) called twice from `Main`, which
/// prints the results.
fn sum_module() -> Module {
    let mut module = Module::new("Sum", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));

    // int SumTo(int n) { int sum=0; for (int i=0; i<=n; i++) sum+=i; return sum; }
    let sum_to = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "SumTo",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let sum = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let loop_top = e.label();
            let done = e.label();
            e.ldc_i4(0).stloc(sum);
            e.ldc_i4(0).stloc(i);
            e.mark(loop_top);
            e.ldloc(i).ldarg(0).branch(OpCode::Bgt, done); // if i > n break
            e.ldloc(sum).ldloc(i).op(OpCode::Add).stloc(sum); // sum += i
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i); // i++
            e.branch(OpCode::Br, loop_top);
            e.mark(done);
            e.ldloc(sum).ret();
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).emit(Instruction::call(sum_to.clone()));
            e.emit(Instruction::call(write_line.clone()));
            e.ldc_i4(10).emit(Instruction::call(sum_to));
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn method_has_switch(module: &Module, name: &str) -> bool {
    module.all_methods().iter().any(|m| {
        let m = m.get();
        m.name == name
            && m.body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Switch))
    })
}

#[test]
fn flattens_into_a_switch() {
    let mut module = sum_module();
    // Rename off so method names stay findable; control-flow on.
    Obfuscator::new()
        .add_protection(ControlFlow::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(
        method_has_switch(&module, "SumTo"),
        "SumTo should be flattened through a switch"
    );
    // The dispatcher applies an opaque-predicate key transform (an xor).
    let has_xor = module.all_methods().iter().any(|m| {
        let m = m.get();
        m.name == "SumTo"
            && m.body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Xor))
    });
    assert!(has_xor, "dispatcher should xor the state with a key");
}

#[test]
fn flattened_executable_still_runs() {
    let mut module = sum_module();
    Obfuscator::all()
        .remove_protection::<Rename>()
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Sum.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Sum.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Sum.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "flattened exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // SumTo(5) = 15, SumTo(10) = 55.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "15\n55\n");
}

#[test]
fn full_pipeline_rename_and_flatten_runs() {
    // Both protections together, with rename renaming publics too.
    let mut module = sum_module();
    Obfuscator::all()
        .remove_protection::<Rename>()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_full");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Sum.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Sum.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Sum.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "obfuscated exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "15\n55\n");
}

fn count_opcode(module: &Module, name: &str, opcode: OpCode) -> usize {
    module
        .all_methods()
        .iter()
        .find(|m| m.get().name == name)
        .and_then(|m| {
            m.get()
                .body
                .as_ref()
                .map(|b| b.instructions.iter().filter(|i| i.opcode == opcode).count())
        })
        .unwrap_or(0)
}

/// The keyed (default) mode chains the dispatcher state through the register
/// (`state ^= delta`) on every edge, so a flattened method has many `xor`s — one
/// per transition plus the dispatcher's — not the single dispatcher `xor` of the
/// absolute `Switch` mode.
#[test]
fn keyed_mode_chains_state_through_xor() {
    use hao_obf::protections::controlflow::Mode;

    let mut keyed = sum_module();
    Obfuscator::new()
        .add_protection(ControlFlow {
            mode: Mode::KeyedSwitch,
        })
        .obfuscate(&mut keyed)
        .unwrap();

    let mut absolute = sum_module();
    Obfuscator::new()
        .add_protection(ControlFlow { mode: Mode::Switch })
        .obfuscate(&mut absolute)
        .unwrap();

    assert!(method_has_switch(&keyed, "SumTo"));
    assert!(method_has_switch(&absolute, "SumTo"));
    let keyed_xors = count_opcode(&keyed, "SumTo", OpCode::Xor);
    let absolute_xors = count_opcode(&absolute, "SumTo", OpCode::Xor);
    assert_eq!(
        absolute_xors, 1,
        "absolute Switch only xors in the dispatcher"
    );
    assert!(
        keyed_xors > absolute_xors + 1,
        "keyed mode adds a per-edge xor (keyed={keyed_xors}, absolute={absolute_xors})"
    );
}

/// The absolute `Switch` mode still flattens and runs correctly.
#[test]
fn absolute_switch_mode_runs() {
    use hao_obf::protections::controlflow::Mode;
    let mut module = sum_module();
    Obfuscator::new()
        .add_protection(ControlFlow { mode: Mode::Switch })
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_switch");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Sum.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Sum.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Sum.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "absolute-switch exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "15\n55\n");
}

#[test]
fn jump_mode_preserves_behaviour() {
    use hao_obf::protections::controlflow::Mode;
    let mut module = sum_module();
    Obfuscator::new()
        .add_protection(ControlFlow { mode: Mode::Jump })
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_jump");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Sum.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Sum.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Sum.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "jumbled exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "15\n55\n");
}

/// A keyed flatten of a method whose straight-line prefix (an `if`/`else`)
/// precedes a `try`/`catch`: the prefix is flattened through a switch dispatcher
/// while the exception region is preserved verbatim, and the result still runs.
#[test]
fn keyed_mode_flattens_prefix_before_try_catch() {
    use hao_obf::protections::controlflow::Mode;

    let mut module = Module::new("Guard2", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let exception = module.corlib_type(("System", "Exception")).unwrap();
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

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // int Classify(int x) {
    //     int r; if (x > 0) r = 1; else r = 2;      // straight-line prefix
    //     try { r = r + 100 / x; } catch { r = -1; } // region (x==0 throws)
    //     return r;
    // }
    let classify = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Classify",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let r = e.declare_local(TypeSig::INT32);
            e.ldarg(0).ldc_i4(0).op(OpCode::Cgt);
            e.if_else(
                |e| {
                    e.ldc_i4(1).stloc(r);
                },
                |e| {
                    e.ldc_i4(2).stloc(r);
                },
            );
            e.try_catch(
                exception,
                |e| {
                    e.ldloc(r)
                        .ldc_i4(100)
                        .ldarg(0)
                        .op(OpCode::Div)
                        .op(OpCode::Add)
                        .stloc(r);
                },
                |e| {
                    e.pop();
                    e.ldc_i4(-1).stloc(r);
                },
            );
            e.ldloc(r).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            for x in [5, -4, 0] {
                e.ldc_i4(x).emit(Instruction::call(classify.clone()));
                e.emit(Instruction::call(write_line.clone()));
            }
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(ControlFlow {
            mode: Mode::KeyedSwitch,
        })
        .obfuscate(&mut module)
        .unwrap();

    // The prefix was flattened (a switch dispatcher appeared) and the exception
    // region survives intact.
    assert!(
        method_has_switch(&module, "Classify"),
        "the prefix before the try should be flattened through a switch"
    );
    let classify = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Classify")
        .unwrap();
    assert!(
        !classify
            .get()
            .body
            .as_ref()
            .unwrap()
            .exception_handlers
            .is_empty(),
        "exception region preserved"
    );

    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_prefix");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Guard2.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Guard2.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Guard2.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "prefix-flattened exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Classify(5)=1+20=21, Classify(-4)=2+(-25)=-23, Classify(0) throws -> -1.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "21\n-23\n-1\n");
}

#[test]
fn jump_mode_handles_exception_regions() {
    use hao::prelude::well_known::SystemType;
    use hao_obf::protections::controlflow::Mode;

    let mut module = Module::new("Guard", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let exception = module.corlib_type(("System", "Exception")).unwrap();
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

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // int Classify(int x) { int r; if (x>0) r=1 else r=2; try { r+=10 } catch { r=-1 } return r; }
    let classify = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Classify",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let r = e.declare_local(TypeSig::INT32);
            e.ldarg(0).ldc_i4(0).op(OpCode::Cgt);
            e.if_else(
                |e| {
                    e.ldc_i4(1).stloc(r);
                },
                |e| {
                    e.ldc_i4(2).stloc(r);
                },
            );
            e.try_catch(
                exception,
                |e| {
                    e.ldloc(r).ldc_i4(10).op(OpCode::Add).stloc(r);
                },
                |e| {
                    e.pop();
                    e.ldc_i4(-1).stloc(r);
                },
            );
            e.ldloc(r).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).emit(Instruction::call(classify));
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(ControlFlow { mode: Mode::Jump })
        .obfuscate(&mut module)
        .unwrap();

    // The exception handler survives.
    let classify = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Classify")
        .unwrap();
    assert!(
        !classify
            .get()
            .body
            .as_ref()
            .unwrap()
            .exception_handlers
            .is_empty(),
        "exception region preserved"
    );

    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cflow_eh");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Guard.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Guard.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Guard.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "EH-jumbled exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "11\n");
}
