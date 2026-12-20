mod common;

use std::process::Command;

use hao::prelude::well_known::{SystemRuntimeInteropServicesType, SystemType};
use hao::prelude::*;

fn body(instructions: Vec<Instruction>) -> Option<MethodBody> {
    Some(MethodBody {
        instructions,
        ..Default::default()
    })
}

fn hello_world() -> Module {
    let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));

    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let string = module.corlib_type(SystemType::String).unwrap();
    let concat = module
        .import_method_on(
            &string,
            "Concat",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING, TypeSig::STRING]),
        )
        .unwrap();

    let public_class = TypeAttributes::Public | TypeAttributes::BeforeFieldInit;
    let greeter = module.add_type(TypeDef::new(
        public_class,
        "Hello",
        "Greeter",
        Some(object.clone()),
    ));
    let name = greeter.add_field(Field::new(
        FieldFlags::Private,
        "name",
        FieldSig {
            ty: TypeSig::STRING,
        },
    ));

    let ctor = greeter.add_method(Method::new_ctor(vec![TypeSig::STRING]));
    {
        let mut c = ctor.get_mut();
        c.params
            .push(hao::dotnet::entries::Entry::new(Param::new(1, "name")));
        c.body = body(vec![
            Instruction::ldarg(0),
            Instruction::call(object_ctor),
            Instruction::ldarg(0),
            Instruction::ldarg(1),
            Instruction::new(OpCode::Stfld, Operand::Token(name.into())),
            Instruction::ret(),
        ]);
    }

    let greet = greeter.add_method(Method::new(
        MethodFlags::Public | MethodFlags::HideBySig,
        "Greet",
        MethodSig::new_instance(TypeSig::STRING, vec![]),
    ));
    greet.get_mut().body = body(vec![
        Instruction::ldstr("Hello, "),
        Instruction::ldarg(0),
        Instruction::new(
            OpCode::Ldfld,
            Operand::Token(greeter.get().fields[0].clone().into()),
        ),
        Instruction::call(concat),
        Instruction::ret(),
    ]);

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Hello",
        "Program",
        Some(object),
    ));
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Main",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    main.get_mut().body = body(vec![
        Instruction::ldstr("hao"),
        Instruction::newobj(ctor),
        Instruction::callvirt(greet),
        Instruction::call(write_line),
        Instruction::ret(),
    ]);
    module.entry_point = Some(main);
    module
}

#[test]
fn write_new_module() {
    let module = hello_world();
    let data = module.write().unwrap();

    let reloaded = Module::from_bytes(&data).unwrap();
    assert_eq!(reloaded.name(), "Hello.exe");
    assert_eq!(
        reloaded
            .find_method("Hello.Greeter", "Greet")
            .unwrap()
            .get()
            .name,
        "Greet"
    );
    assert_eq!(reloaded.entry_point.as_ref().unwrap().get().name, "Main");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("new_module");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Hello.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Hello.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet").arg(dir.join("Hello.dll")).output() else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, hao\n");
}

/// The mid-build metadata seam is byte-identical to the plain write path when
/// the hook leaves the metadata untouched. `NoHook` runs the seam (its
/// `on_metadata` default is a no-op), so these bytes exercise the new code path
/// yet must match `Module::write` exactly.
#[test]
fn metadata_seam_default_is_byte_identical() {
    use hao::dotnet::{NoHook, WriterOptions};

    let module = hello_world();
    let plain = module.write().unwrap();

    // Default options (hook is `None`, the seam is skipped entirely).
    let default_opts = module.write_with_options(WriterOptions::default()).unwrap();
    assert_eq!(
        plain, default_opts,
        "default options must match Module::write"
    );

    // A no-op hook: the seam runs and calls `on_metadata`, which does nothing.
    let mut hook = NoHook;
    let through_seam = module
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .unwrap();
    assert_eq!(
        plain, through_seam,
        "running the seam with a no-op on_metadata must stay byte-identical"
    );
}

/// The mid-build seam can duplicate a row and inject an un-deduplicated blob;
/// the irregular metadata still round-trips through the loader.
#[test]
fn metadata_seam_can_edit_rows_and_heaps() {
    use hao::dotnet::{MetadataEdit, MetadataTable, WriterHook, WriterOptions};

    struct Edit {
        type_refs_before: usize,
        type_refs_after: usize,
    }
    impl WriterHook for Edit {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            self.type_refs_before = md.row_count(MetadataTable::TypeRef);
            // An un-deduplicated heap blob and a duplicated TypeRef decoy row.
            let _ = md.add_blob_no_dedup(b"hao-decoy-blob");
            assert!(md.duplicate_last_row(MetadataTable::TypeRef));
            self.type_refs_after = md.row_count(MetadataTable::TypeRef);
            Ok(())
        }
    }

    let module = hello_world();
    let mut hook = Edit {
        type_refs_before: 0,
        type_refs_after: 0,
    };
    let bytes = module
        .write_with_options(WriterOptions::default().with_hook(&mut hook))
        .unwrap();
    assert_eq!(hook.type_refs_after, hook.type_refs_before + 1);

    // The edited image still loads and its code is intact.
    let reloaded = Module::from_bytes(&bytes).unwrap();
    assert_eq!(reloaded.name(), "Hello.exe");
    assert!(reloaded.find_method("Hello.Greeter", "Greet").is_some());
}

/// Two owned hooks registered through `add_hook` both fire, in registration
/// order, for `on_metadata` and `on_image_bytes`.
#[test]
fn metadata_seam_runs_multiple_owned_hooks_in_order() {
    use std::sync::{Arc, Mutex};

    use hao::dotnet::{MetadataEdit, WriterHook, WriterOptions};

    // Each hook records its label into a shared log on both callbacks, so the
    // log captures the order the two hooks ran in each phase.
    struct Recorder {
        label: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }
    impl WriterHook for Recorder {
        fn on_metadata(&mut self, _md: &mut MetadataEdit) -> hao::error::Result<()> {
            self.log
                .lock()
                .unwrap()
                .push(format!("meta:{}", self.label));
            Ok(())
        }
        fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
            self.log
                .lock()
                .unwrap()
                .push(format!("bytes:{}", self.label));
            bytes.extend_from_slice(self.label.as_bytes());
            Ok(())
        }
    }

    let module = hello_world();
    let log = Arc::new(Mutex::new(Vec::new()));

    let mut options = WriterOptions::default();
    options.add_hook(Box::new(Recorder {
        label: "first",
        log: log.clone(),
    }));
    options.add_hook(Box::new(Recorder {
        label: "second",
        log: log.clone(),
    }));
    let bytes = module.write_with_options(options).unwrap();

    // Both hooks fired, metadata phase before bytes phase, each in order.
    assert_eq!(
        *log.lock().unwrap(),
        ["meta:first", "meta:second", "bytes:first", "bytes:second"]
    );
    // Trailers were appended in order and the image still loads.
    assert!(bytes.ends_with(b"firstsecond"));
    assert!(Module::from_bytes(&bytes).is_ok());
}

/// A new assembly calling a method defined in another loaded assembly.
#[test]
fn call_into_another_module() {
    let sample = sample!();
    let library = Module::from_bytes(&sample.bytes).unwrap();
    let add = library.find_method("Sample.Calc", "Add").unwrap();

    let mut module = Module::new("Caller", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let add = module.import_foreign_method(&add, &library).unwrap();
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
    let object = module.corlib_type(SystemType::Object).unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let main = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static,
        "Main",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    ));
    main.get_mut().body = body(vec![
        Instruction::ldc_i4(40),
        Instruction::ldc_i4(2),
        Instruction::call(add),
        Instruction::call(write_line),
        Instruction::ret(),
    ]);
    module.entry_point = Some(main);
    assert!(module.find_assembly_ref("Sample").is_some());

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("caller");
    std::fs::create_dir_all(&dir).unwrap();
    module.write_to_path(dir.join("Caller.dll")).unwrap();
    std::fs::write(dir.join("Sample.dll"), &sample.bytes).unwrap();
    std::fs::copy(
        sample.dir.join("Sample.runtimeconfig.json"),
        dir.join("Caller.runtimeconfig.json"),
    )
    .unwrap();
    let output = Command::new("dotnet")
        .arg(dir.join("Caller.dll"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

#[test]
fn builder_helpers() {
    use hao::dotnet::{
        entries::CustomAttributeCtor,
        il::{Emitter, HandlerKind},
    };

    let mut module = Module::new(
        "Helpers",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(8),
    );
    let exports = module.add_static_class("Native", "Exports").unwrap();
    let uco = module
        .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)
        .unwrap();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let max = module
        .import_corlib_method(
            SystemType::Math,
            "Max",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; 2]),
        )
        .unwrap();

    // try { result = Math.Max(a, b); } catch (Exception) { result = -1; } return result;
    let mut e = Emitter::new();
    let result = e.declare_local(TypeSig::INT32);
    e.try_catch(
        exception,
        |e| {
            e.ldarg(0).ldarg(1).call(&max).stloc(result);
        },
        |e| {
            e.pop().ldc_i4(-1).stloc(result);
        },
    );
    e.ldloc(result).ret();
    exports.add_method(
        Method::public_static(
            "SafeMax",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; 2]),
        )
        .with_attribute(uco)
        .with_body(e.finish()),
    );
    module.set_assembly_name("Helpers.Renamed");

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    assert_eq!(
        reloaded.assembly.as_ref().unwrap().get().name,
        "Helpers.Renamed"
    );
    let ty = reloaded.find_type(("Native", "Exports")).unwrap();
    assert!(ty.get().is_static() && ty.get().is_visible());
    let method = reloaded.find_method("Native.Exports", "SafeMax").unwrap();
    let method = method.get();
    assert!(method.is_public() && method.is_static());
    assert_eq!(
        method.custom_attributes[0].type_name(),
        "System.Runtime.InteropServices.UnmanagedCallersOnlyAttribute"
    );
    assert!(matches!(
        method.custom_attributes[0].constructor,
        CustomAttributeCtor::MemberRef(_)
    ));
    let body = method.body.as_ref().unwrap();
    assert_eq!(body.exception_handlers.len(), 1);
    assert!(matches!(
        body.exception_handlers[0].kind,
        HandlerKind::Catch(_)
    ));
}

/// https://github.com/pigeonhands/hao/issues/3 — the last FieldRVA entry is a
/// static field of an external value type (`System.Guid`), so its initializer
/// size can't be determined without resolving mscorlib.
#[test]
fn field_rva_external_value_type_is_lenient() {
    fn repro() -> Module {
        let mut module = Module::new(
            "FieldRvaRepro",
            ModuleKind::Dll,
            TargetRuntime::NetFramework,
        );
        let owner = module.add_static_class("Repro", "Data").unwrap();
        let guid = module.corlib_type(SystemType::Guid).unwrap();
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
            "Value",
            FieldSig {
                ty: TypeSig::ValueType(guid),
            },
        );
        field.initial_value = Some(vec![0; 16]);
        owner.add_field(field);
        module
    }

    let bytes = repro().write().unwrap();

    // Lenient by default: the module opens, the un-sizable initializer skipped.
    let module = Module::from_bytes(&bytes).expect("lenient load should succeed");
    let data = module.find_type(("Repro", "Data")).expect("Repro.Data");
    let field = data.get().find_field("Value").expect("Value field");
    assert!(
        field.get().initial_value.is_none(),
        "un-sizable initializer should be skipped",
    );

    // Opt-out restores the hard error.
    let err = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_strict_field_rva(true),
    )
    .unwrap_err();
    assert!(
        format!("{err:?}").contains("FieldRVA data size"),
        "expected a FieldRVA size error, got: {err:?}",
    );
}

/// A created entry's rid is the caller's to set; writing numbers rows itself.
#[test]
fn set_rid_on_created_entries() {
    let mut module = Module::new("Rids", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let ty = module.add_static_class("Rids", "Holder").unwrap();
    let method = ty.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(body(vec![Instruction::new(OpCode::Ret, Operand::None)]).unwrap()),
    );
    assert_eq!(method.rid(), 0);
    method.set_rid(42);
    ty.set_rid(7);
    assert_eq!((ty.rid(), method.rid()), (7, 42));

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    let run = reloaded.find_method("Rids.Holder", "Run").unwrap();
    assert_eq!(run.rid(), 1);
}

/// `skip_method_bodies` leaves bodies `None` while metadata stays intact.
#[test]
fn skip_method_bodies_leaves_bodies_none() {
    let mut module = Module::new("Skip", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let ty = module.add_static_class("Skip", "Holder").unwrap();
    ty.add_method(
        Method::public_static(
            "Run",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(
            body(vec![
                Instruction::new(OpCode::Ldarg_0, Operand::None),
                Instruction::new(OpCode::Ret, Operand::None),
            ])
            .unwrap(),
        ),
    );
    let bytes = module.write().unwrap();

    // Eager (default) load decodes the body.
    let eager = Module::from_bytes(&bytes).unwrap();
    let run = eager.find_method("Skip.Holder", "Run").unwrap();
    assert!(
        run.get().body.is_some(),
        "default load should decode bodies"
    );

    // Skipping leaves the body `None` but keeps metadata and signature.
    let lazy = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_skip_method_bodies(true),
    )
    .unwrap();
    let ty = lazy.find_type(("Skip", "Holder")).expect("Skip.Holder");
    let run = ty.get().find_method("Run").expect("Run method");
    let run = run.get();
    assert!(run.body.is_none(), "skipped body should be None");
    assert_eq!(run.signature.params, vec![TypeSig::INT32]);
    assert_eq!(run.signature.ret, TypeSig::INT32);
}

#[test]
fn add_delegate_round_trips() {
    let mut module = Module::new("Dele", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // void Handler(int, string)
    let invoke = MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32, TypeSig::STRING]);
    let ty = module.add_delegate("Events", "Handler", invoke).unwrap();
    assert!(ty.get().is_delegate());
    // Back-references are wired by the module helper.
    let invoke_method = ty.get().find_method("Invoke").unwrap();
    assert!(invoke_method
        .get()
        .declaring_type
        .upgrade()
        .is_some_and(|d| d.ptr_eq(&ty)));

    let reloaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    let delegate = reloaded.find_type(("Events", "Handler")).unwrap();
    let delegate = delegate.get();
    assert!(delegate.is_delegate());
    assert_eq!(delegate.kind(), TypeKind::Delegate);

    let ctor = delegate.find_method(".ctor").unwrap();
    assert_eq!(ctor.get().impl_flags, MethodImplFlags::Runtime);
    assert_eq!(
        ctor.get().signature.params,
        vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]
    );

    let invoke = delegate.find_method("Invoke").unwrap();
    let invoke = invoke.get();
    assert_eq!(invoke.impl_flags, MethodImplFlags::Runtime);
    assert!(invoke
        .flags
        .contains(MethodFlags::Virtual | MethodFlags::NewSlot));
    assert_eq!(
        invoke.signature.params,
        vec![TypeSig::INT32, TypeSig::STRING]
    );
}

#[test]
fn find_type_accepts_any_type_name() {
    let mut module = Module::new("Q", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let added = module.add_static_class("Game.Scripts", "Player").unwrap();

    // Dotted string, explicit tuple, and WellKnown all resolve the same type.
    let by_dotted = module.find_type("Game.Scripts.Player").unwrap();
    let by_tuple = module.find_type(("Game.Scripts", "Player")).unwrap();
    assert!(by_dotted.ptr_eq(&added));
    assert!(by_tuple.ptr_eq(&added));
    // Object isn't defined in this module.
    assert!(module
        .find_type(hao::prelude::well_known::SystemType::Object)
        .is_none());
    assert!(module.find_type(("Game.Scripts", "Enemy")).is_none());
}

#[test]
fn executables_keep_their_kind_and_extension() {
    for kind in [ModuleKind::Console, ModuleKind::Windows, ModuleKind::Dll] {
        let mut module = Module::new("App", kind, TargetRuntime::NetCore(9));
        let extension = if kind == ModuleKind::Dll {
            "dll"
        } else {
            "exe"
        };
        module.set_assembly_name("Renamed");
        assert_eq!(module.name(), format!("Renamed.{extension}"));

        let loaded = Module::from_bytes(&module.write().unwrap()).unwrap();
        assert_eq!(loaded.kind(), kind);
        assert_eq!(loaded.name(), format!("Renamed.{extension}"));
    }
}
