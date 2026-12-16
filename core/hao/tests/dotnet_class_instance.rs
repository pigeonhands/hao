//! `dotnet_class!` instance classes: auto default ctor, auto-properties
//! (backing field + `get_`/`set_` accessors + a `Property` row), instance
//! methods, and an explicit ctor. The headline test builds a real instance
//! class, news it up, sets it through property setters and reads it back
//! through getters under `dotnet` (skipped when the SDK is absent).

use hao::dotnet::signature::SignatureFlags;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use std::process::Command;

/// `new Point(); p.X = 3; p.Y = 4; return p.X + p.Y;` must exit with code 7.
#[test]
fn instance_properties_run_under_dotnet() {
    let mut module = Module::new("App", ModuleKind::Console, TargetRuntime::NetCore(9));

    let point = hao::dotnet_class! { &mut module =>
        class "App".Point {
            prop X: i32;
            prop Y: i32;
        }
    }
    .unwrap();

    // Each `prop` yields a backing field, a get_/set_ pair, and a Property row;
    // with no declared ctor, a parameterless default ctor is generated.
    {
        let pt = point.get();
        let field_names: Vec<_> = pt.fields.iter().map(|f| f.get().name.clone()).collect();
        assert_eq!(field_names, ["X", "Y"]);
        let method_names: Vec<_> = pt.methods.iter().map(|m| m.get().name.clone()).collect();
        assert_eq!(method_names, ["get_X", "set_X", "get_Y", "set_Y", ".ctor"]);
        assert_eq!(pt.properties.len(), 2);
        for prop in &pt.properties {
            let prop = prop.get();
            assert!(
                prop.signature.has_this,
                "{} is an instance property",
                prop.name
            );
            assert!(prop.getter.is_some() && prop.setter.is_some());
        }
        // The default ctor chains to a base `.ctor` (one `call`).
        let ctor = pt.find_method(".ctor").unwrap();
        assert!(ctor.get().signature.params.is_empty());
    }

    // A `static int Main()` whose exit code is the property round-trip result.
    let ctor = point.get().find_method(".ctor").unwrap();
    let set_x = point.get().find_method("set_X").unwrap();
    let set_y = point.get().find_method("set_Y").unwrap();
    let get_x = point.get().find_method("get_X").unwrap();
    let get_y = point.get().find_method("get_Y").unwrap();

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
            Instruction::simple(OpCode::Stloc_0),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::ldc_i4(3),
            Instruction::callvirt(set_x),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::ldc_i4(4),
            Instruction::callvirt(set_y),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(get_x),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(get_y),
            Instruction::simple(OpCode::Add),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::OBJECT],
        ..Default::default()
    });
    module.entry_point = Some(main);

    let bytes = module.write().unwrap();
    // Reload to prove the metadata parses back.
    let reread = Module::from_bytes(&bytes).unwrap();
    assert!(reread.find_method("App.Point", "get_X").is_some());

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("dotnet_class_instance");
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
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Fields, instance methods, static methods, an explicit ctor and a read-only
/// property all land with the right flags and survive a write/read round trip.
#[test]
fn instance_members_round_trip() {
    let mut module = Module::new("Members", ModuleKind::Dll, TargetRuntime::NetCore(9));

    let ctor_body = Emitter::build(|e| {
        e.ret();
    });
    let answer_body = Emitter::build(|e| {
        e.ldc_i4(42).ret();
    });
    let make_body = Emitter::build(|e| {
        e.op(OpCode::Ldnull).ret();
    });

    let widget = hao::dotnet_class! { &mut module =>
        class "Members".Widget {
            field tag: i32;
            prop Value: i32;
            prop Label: string { get; }
            ctor(v: i32) = ctor_body;
            fn Answer(self) -> i32 = answer_body;
            fn Make() -> object = make_body;
        }
    }
    .unwrap();

    let w = widget.get();

    // `field tag` is a public instance field.
    let tag = w.find_field("tag").unwrap();
    let tag = tag.get();
    assert!(tag.flags.contains(FieldFlags::Public));
    assert!(!tag.flags.contains(FieldFlags::Static));

    // `prop Value` is read/write; `prop Label` is read-only.
    let value = w
        .properties
        .iter()
        .find(|p| p.get().name == "Value")
        .unwrap();
    assert!(value.get().getter.is_some() && value.get().setter.is_some());
    let label = w
        .properties
        .iter()
        .find(|p| p.get().name == "Label")
        .unwrap();
    assert!(label.get().getter.is_some() && label.get().setter.is_none());
    assert!(w.find_method("set_Label").is_none());

    // An explicit ctor suppresses the auto default: exactly one `.ctor`, taking int.
    let ctors: Vec<_> = w
        .methods
        .iter()
        .filter(|m| m.get().name == ".ctor")
        .collect();
    assert_eq!(ctors.len(), 1);
    assert_eq!(ctors[0].get().signature.params, [TypeSig::INT32]);

    // `fn Answer(self)` is instance (HAS_THIS); `fn Make()` is static.
    let answer = w.find_method("Answer").unwrap();
    assert!(answer
        .get()
        .signature
        .flags
        .contains(SignatureFlags::HAS_THIS));
    let make = w.find_method("Make").unwrap();
    assert!(!make
        .get()
        .signature
        .flags
        .contains(SignatureFlags::HAS_THIS));

    // Round-trips.
    let bytes = module.write().unwrap();
    let reread = Module::from_bytes(&bytes).unwrap();
    assert!(reread.find_method("Members.Widget", "get_Value").is_some());
    assert!(reread.find_method("Members.Widget", "Answer").is_some());
}
