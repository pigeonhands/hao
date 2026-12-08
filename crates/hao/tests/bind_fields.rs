//! `managed_body!` with a `module:` + a `bind(T)` parameter whose fields the
//! body reads and writes. A static `Bump(Game.Player p)` built entirely from the
//! Rust binding — `p.Health = p.Health + 10;` — compiles to real `ldfld`/`stfld`
//! against the resolved field, proven by running it under `dotnet` (skipped when
//! the SDK is absent).

use hao::dotnet::bind::DotnetObject;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use std::process::Command;

/// The Rust type bound to the in-module `Game.Player`.
#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
#[allow(dead_code)]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
}

/// `new Player(); p.Health = 5; Bump(p); return p.Health;` must exit with 15.
#[test]
fn bind_field_read_write_runs_under_dotnet() {
    let mut module = Module::new("App", ModuleKind::Console, TargetRuntime::NetCore(9));

    // A real `Game.Player { int Health }` (default ctor auto-generated).
    let player = hao::dotnet_class! { &mut module =>
        class "Game".Player {
            field Health: i32;
        }
    }
    .unwrap();

    // `void Bump(Game.Player p) { p.Health = p.Health + 10; }` — the `bind(Player)`
    // parameter resolves `Game.Player` and its `Health` field from the Rust type.
    let bump_body = hao::managed_body! {
        module: &mut module,
        params(p: bind(Player)),
        result: (),
        body {
            let h: i32 = p.Health;
            let bumped: i32 = h + 10;
            p.Health = bumped;
            return;
        },
    }
    .unwrap();

    let player_sig = TypeSig::class(module.import_type("Game.Player").unwrap());

    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let bump = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Bump",
            MethodSig::new_static(TypeSig::VOID, vec![player_sig.clone()]),
        )
        .with_body(bump_body),
    );

    // Glue `Main` (prebuilt IL): construct a Player, seed Health, Bump it, read back.
    let ctor = player.get().find_method(".ctor").unwrap();
    let health = player.get().find_field("Health").unwrap();
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Main",
        MethodSig::new_static(TypeSig::INT32, vec![]),
    ));
    main.get_mut().body = Some(MethodBody {
        instructions: vec![
            Instruction::newobj(ctor),
            Instruction::stloc(0),
            Instruction::ldloc(0),
            Instruction::ldc_i4(5),
            Instruction::stfld(health.clone()),
            Instruction::ldloc(0),
            Instruction::call(bump),
            Instruction::ldloc(0),
            Instruction::ldfld(health),
            Instruction::ret(),
        ],
        locals: vec![player_sig],
        ..Default::default()
    });
    module.entry_point = Some(main);

    let bytes = module.write().unwrap();
    // The field IL parses back.
    let reread = Module::from_bytes(&bytes).unwrap();
    assert!(reread.find_method("App.Program", "Bump").is_some());

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bind_fields");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.dll"), &bytes).unwrap();
    std::fs::write(
        dir.join("App.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("App.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(
        output.status.code(),
        Some(15),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A `dotnet_class!` static method with a `bind(Player)` parameter: the class
/// resolves the .NET param type and the body reads/writes its field. Exit 15.
#[test]
fn dotnet_class_bind_param_runs_under_dotnet() {
    let mut module = Module::new("App", ModuleKind::Console, TargetRuntime::NetCore(9));

    let player = hao::dotnet_class! { &mut module =>
        class "Game".Player {
            field Health: i32;
        }
    }
    .unwrap();

    // `static void Heal(Game.Player p) { p.Health = p.Health + 10; }` — the
    // `bind(Player)` param type is resolved by dotnet_class! itself.
    let heals = hao::dotnet_class! { &mut module =>
        static class "App".Heals {
            fn Heal(p: bind(Player)) -> () = managed {
                body {
                    let h: i32 = p.Health;
                    let bumped: i32 = h + 10;
                    p.Health = bumped;
                    return;
                }
            };
        }
    }
    .unwrap();

    let ctor = player.get().find_method(".ctor").unwrap();
    let health = player.get().find_field("Health").unwrap();
    let heal = heals.get().find_method("Heal").unwrap();
    let player_sig = TypeSig::class(module.import_type("Game.Player").unwrap());

    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Main",
        MethodSig::new_static(TypeSig::INT32, vec![]),
    ));
    main.get_mut().body = Some(MethodBody {
        instructions: vec![
            Instruction::newobj(ctor),
            Instruction::stloc(0),
            Instruction::ldloc(0),
            Instruction::ldc_i4(5),
            Instruction::stfld(health.clone()),
            Instruction::ldloc(0),
            Instruction::call(heal),
            Instruction::ldloc(0),
            Instruction::ldfld(health),
            Instruction::ret(),
        ],
        locals: vec![player_sig],
        ..Default::default()
    });
    module.entry_point = Some(main);

    let bytes = module.write().unwrap();
    Module::from_bytes(&bytes).unwrap();

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bind_dc_param");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.dll"), &bytes).unwrap();
    std::fs::write(
        dir.join("App.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("App.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(
        output.status.code(),
        Some(15),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `new(Player { health: 42 })` then read `p.Health` must exit with 42.
#[test]
fn new_runs_under_dotnet() {
    let mut module = Module::new("App", ModuleKind::Console, TargetRuntime::NetCore(9));

    let _player = hao::dotnet_class! { &mut module =>
        class "Game".Player {
            field Health: i32;
        }
    }
    .unwrap();

    // `static int Main() { var p = new Player(); p.Health = 42; return p.Health; }`,
    // where the object is built by `new(..)` from a Rust `Player` value.
    let main_body = hao::managed_body! {
        module: &mut module,
        params(),
        result: i32,
        body {
            let p: bind(Player) = new(Player { health: 42 });
            let h: i32 = p.Health;
            return h;
        },
    }
    .unwrap();

    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(main_body),
    );
    module.entry_point = Some(main);

    let bytes = module.write().unwrap();
    Module::from_bytes(&bytes).unwrap();

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bind_new");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.dll"), &bytes).unwrap();
    std::fs::write(
        dir.join("App.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("App.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `dotnet_class! { .. as RustName }` generates a `RustName` binding (its
/// `DotnetType` schema + `RustName::register(module)`), and that generated type
/// drives a `bind(RustName)` body — the whole loop with no hand-written struct.
#[test]
fn as_clause_generates_a_usable_binding() {
    use hao::dotnet::bind::DotnetType;
    use hao::dotnet::il::OpCode;

    // Item form: no `<module> =>` prefix; emits `PlayerRust` + `register`.
    hao::dotnet_class! {
        class "Game".Player as PlayerRust {
            field Health: i32;
        }
    }

    // The generated schema binds the (dotted) .NET name to the Rust name.
    assert_eq!(<PlayerRust as DotnetType>::DOTNET_NAME, "Game.Player");
    assert_eq!(<PlayerRust as DotnetType>::DOTNET_FIELDS, &["Health"]);

    // `register` builds the real .NET type in a module.
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let player = PlayerRust::register(&mut module).unwrap();
    assert_eq!(player.get().full_name(), "Game.Player");

    // `bind` resolves the now-defined type as a ref (rather than creating one).
    assert!(PlayerRust::bind(&mut module).is_ok());

    // And the generated binding is usable as a `bind(T)` param, resolving the
    // field off the module exactly like a hand-written `#[derive(DotnetObject)]`.
    let body = hao::managed_body! {
        module: &mut module,
        params(p: bind(PlayerRust)),
        result: i32,
        body {
            let h: i32 = p.Health;
            return h;
        },
    }
    .unwrap();
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(
        ops.contains(&OpCode::Ldfld),
        "reads Health via ldfld: {ops:?}"
    );
}

/// A `managed_body!` may *return* a `bind(T)`: the result slot resolves to the
/// bound .NET type (so the body can `new` and return one).
#[test]
fn bind_result_type_resolves() {
    use hao::dotnet::il::OpCode;

    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }
    .unwrap();

    let body = hao::managed_body! {
        module: &mut module,
        params(),
        result: bind(Player),
        body {
            let p: bind(Player) = new(Player { health: 7 });
            return p;
        },
    }
    .unwrap();

    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(
        ops.contains(&OpCode::Newobj),
        "constructs a Player: {ops:?}"
    );
    assert!(ops.contains(&OpCode::Ret), "returns it: {ops:?}");
}

/// A `register(T)` parameter registers `T`'s .NET type if the module lacks it,
/// then resolves it (so the body can read its fields).
#[test]
fn register_param_ensures_the_type() {
    use hao::dotnet::il::OpCode;

    // An `as`-generated binding (it has an inherent `register`).
    hao::dotnet_class! {
        class "Game".Player as PlayerRust { field Health: i32; }
    }

    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    assert!(
        module.find_type_by_full_name("Game.Player").is_none(),
        "not registered yet"
    );

    let body = hao::managed_body! {
        module: &mut module,
        params(p: register(PlayerRust)),
        result: i32,
        body {
            let h: i32 = p.Health;
            return h;
        },
    }
    .unwrap();

    // `register(PlayerRust)` created the type during resolution.
    assert!(
        module.find_type_by_full_name("Game.Player").is_some(),
        "register(T) added the type"
    );
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(ops.contains(&OpCode::Ldfld), "reads Health: {ops:?}");
}

/// `bind class … as RustName` resolves an existing type (never adds it): its
/// `bind()` imports the type, `bind(RustName)` reads a resolved field, and a
/// signature-only `fn` becomes a handle resolver.
#[test]
fn bind_class_as_resolves_type_and_methods() {
    use hao::dotnet::il::{Emitter, OpCode};

    // Resolve-only bindings to existing types (signature-only members).
    hao::dotnet_class! { bind class "Game".Player as PlayerBound { field Health: i32; } }
    hao::dotnet_class! { bind class "Game".Logic as LogicBound { fn Compute() -> i32; } }

    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // Define the real types first.
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }
    .unwrap();
    hao::dotnet_class! { &mut module =>
        static class "Game".Logic {
            fn Compute() -> i32 = Emitter::build(|e| {
                e.ldc_i4(5).ret();
            });
        }
    }
    .unwrap();

    // `bind()` resolves the existing Player (it does not create one).
    assert!(PlayerBound::bind(&mut module).is_ok());

    // `bind(PlayerBound)` reads the resolved `Health` field.
    let body = hao::managed_body! {
        module: &mut module,
        params(p: bind(PlayerBound)),
        result: i32,
        body {
            let h: i32 = p.Health;
            return h;
        },
    }
    .unwrap();
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(ops.contains(&OpCode::Ldfld), "reads Health: {ops:?}");

    // The generated method handle resolves `Compute`.
    let compute = LogicBound::Compute(&mut module).unwrap();
    assert_eq!(compute.get().name, "Compute");
}

/// The `bind class` expression form returns the resolved `Entry<TypeDef>`, and
/// errors on a missing member or an absent type.
#[test]
fn bind_class_expression_resolves_and_errors() {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    hao::dotnet_class! { &mut module =>
        class "Game".Player { field Health: i32; }
    }
    .unwrap();

    let resolved = hao::dotnet_class! { &mut module =>
        bind class "Game".Player { field Health: i32; }
    }
    .unwrap();
    assert_eq!(resolved.get().full_name(), "Game.Player");

    let missing_field = hao::dotnet_class! { &mut module =>
        bind class "Game".Player { field Nope: i32; }
    };
    assert!(
        missing_field.is_err(),
        "a declared-but-absent field must error"
    );

    let absent = hao::dotnet_class! { &mut module => bind class "Game".Ghost {} };
    assert!(absent.is_err(), "an absent type must error");
}
