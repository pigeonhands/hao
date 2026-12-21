//! String encryption removes plaintext literals, injects a decoder, and the
//! decoded strings print correctly when run under `dotnet`.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::constants::Constants;
use hao_obf::protections::rename::{NameMode, Rename};
use hao_obf::Obfuscator;

/// A console app printing two string literals.
fn greeting_module() -> Module {
    let mut module = Module::new("Greet", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();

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
            e.ldstr("hello secret world")
                .emit(Instruction::call(write_line.clone()));
            e.ldstr("ünïcödé ✓").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn any_ldstr_equals(module: &Module, text: &str) -> bool {
    module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(&i.operand, Operand::String(s) if s == text))
        })
    })
}

#[test]
fn removes_plaintext_and_injects_decoder() {
    let mut module = greeting_module();
    assert!(any_ldstr_equals(&module, "hello secret world"));

    Obfuscator::new()
        .add_protection(Constants::new())
        .obfuscate(&mut module)
        .unwrap();

    assert!(
        !any_ldstr_equals(&module, "hello secret world"),
        "plaintext literal must be gone"
    );
    assert!(
        !any_ldstr_equals(&module, "ünïcödé ✓"),
        "unicode plaintext literal must be gone"
    );
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoStrings"),
        "decoder type injected"
    );
}

#[test]
fn reports_encrypted_count_via_events() {
    use hao_obf::pipeline::ProgressEvent;

    let mut module = greeting_module();
    let mut literals = 0usize;
    Obfuscator::new()
        .add_protection(Constants::new())
        .obfuscate_with(&mut module, &mut |e: &ProgressEvent| {
            if let ProgressEvent::Report { count, detail } = e {
                if *detail == "literals encrypted" {
                    literals += *count;
                }
            }
        })
        .unwrap();
    assert_eq!(
        literals, 2,
        "both string literals should be reported as encrypted"
    );
}

fn run(module: &Module) -> Option<String> {
    run_named(module, "Greet")
}

fn run_named(module: &Module, asm: &str) -> Option<String> {
    let data = module.write().expect("write");
    let out = hao::testing::run_under_dotnet(&data, asm).ok()?;
    assert!(
        out.status.success(),
        "exe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn decoded_strings_print_correctly() {
    let mut module = greeting_module();
    Obfuscator::new()
        .add_protection(Constants::new())
        .obfuscate(&mut module)
        .unwrap();
    match run(&module) {
        Some(stdout) => assert_eq!(stdout, "hello secret world\nünïcödé ✓\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn full_pipeline_with_constants_runs() {
    let mut module = greeting_module();
    // All protections (constants + rename publics + control-flow) together.
    Obfuscator::all()
        .remove_protection::<Rename>()
        .add_protection(Rename {
            mode: NameMode::Short,
            rename_public: true,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    assert!(!any_ldstr_equals(&module, "hello secret world"));
    match run(&module) {
        Some(stdout) => assert_eq!(stdout, "hello secret world\nünïcödé ✓\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app printing a full-width integer literal.
fn number_module() -> Module {
    let mut module = Module::new("Num", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let write_line_int = module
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
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(123456).emit(Instruction::call(write_line_int));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

fn has_ldc_i4(module: &Module, value: i32) -> bool {
    module.all_methods().iter().any(|m| {
        m.get().body.as_ref().is_some_and(|b| {
            b.instructions.iter().any(|i| {
                matches!(i.opcode, OpCode::Ldc_I4 | OpCode::Ldc_I4_S)
                    && matches!(&i.operand, Operand::Int32(v) if *v == value)
            })
        })
    })
}

#[test]
fn encrypts_numbers() {
    let mut module = number_module();
    assert!(has_ldc_i4(&module, 123456));
    Obfuscator::new()
        .add_protection(Constants {
            strings: false,
            numbers: true,
            arrays: false,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    assert!(!has_ldc_i4(&module, 123456), "numeric literal must be gone");
    match run_named(&module, "Num") {
        Some(stdout) => assert_eq!(stdout, "123456\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn buffer_mode_strings_run_under_dotnet() {
    use hao_obf::protections::constants::LiteralStorage;
    let mut module = greeting_module();
    assert!(any_ldstr_equals(&module, "hello secret world"));
    Obfuscator::new()
        .add_protection(Constants {
            storage: LiteralStorage::Buffer,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    // Plaintext gone, and no `ldstr` of the encoded blob remains at a call site:
    // the bytes live in the FieldRVA buffer type instead.
    assert!(!any_ldstr_equals(&module, "hello secret world"));
    assert!(
        module
            .all_types()
            .iter()
            .any(|t| t.get().name == "HaoConstBuffer"),
        "FieldRVA buffer type injected"
    );
    assert!(
        module
            .all_methods()
            .iter()
            .filter(|m| m.get().name == "Main")
            .all(|m| m.get().body.as_ref().is_some_and(|b| !b
                .instructions
                .iter()
                .any(|i| matches!(i.opcode, OpCode::Ldstr)))),
        "no ldstr blobs left at the call sites"
    );
    match run(&module) {
        Some(stdout) => assert_eq!(stdout, "hello secret world\nünïcödé ✓\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app printing the *same* string literal twice, so per-site keying
/// can be observed to encode the two sites differently.
fn repeated_literal_module() -> Module {
    let mut module = Module::new("Rep", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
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
            e.ldstr("repeat me")
                .emit(Instruction::call(write_line.clone()));
            e.ldstr("repeat me").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn per_site_keys_encode_each_site_differently_and_run() {
    let mut module = repeated_literal_module();
    Obfuscator::new()
        .add_protection(Constants {
            per_site_keys: true,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    assert!(!any_ldstr_equals(&module, "repeat me"));

    // The string decoder gains an `int key` parameter.
    let decode = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Decode")
        .unwrap();
    assert_eq!(
        decode.get().signature.params.len(),
        2,
        "per-site decoder takes (string, int key)"
    );

    // The two sites encode the same literal to different ciphertexts.
    let main = module.find_method("Program", "Main").unwrap();
    let encoded: Vec<String> = main
        .get()
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter_map(|i| match &i.operand {
            Operand::String(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(encoded.len(), 2, "both sites still carry an encoded ldstr");
    assert_ne!(
        encoded[0], encoded[1],
        "the same literal must encode differently per site"
    );

    match run_named(&module, "Rep") {
        Some(stdout) => assert_eq!(stdout, "repeat me\nrepeat me\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn buffer_mode_numbers_run_under_dotnet() {
    use hao_obf::protections::constants::LiteralStorage;
    let mut module = number_module();
    Obfuscator::new()
        .add_protection(Constants {
            strings: false,
            numbers: true,
            arrays: false,
            storage: LiteralStorage::Buffer,
            ..Default::default()
        })
        .obfuscate(&mut module)
        .unwrap();
    assert!(!has_ldc_i4(&module, 123456), "numeric literal must be gone");
    match run_named(&module, "Num") {
        Some(stdout) => assert_eq!(stdout, "123456\n"),
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A library whose one method calls itself (`int F(int n) => n == 0 ? 7 : F(n - 1)`):
/// the call's operand is the method being rewritten.
fn self_recursive_module() -> Module {
    let mut module = Module::new("Rec", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let program = module.add_static_class("", "Rec").unwrap();
    let f = program.add_method(Method::public_static(
        "F",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    ));
    let call_self = Instruction::call(f.clone());
    f.get_mut().body = Some(Emitter::build(|e| {
        let recurse = e.label();
        e.ldarg(0).branch(OpCode::Brtrue, recurse);
        e.ldc_i4(0x1234_5678).ret();
        e.mark(recurse);
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).emit(call_self).ret();
    }));
    module
}

#[test]
fn self_recursive_method_is_encrypted_in_every_storage_mode() {
    use hao_obf::protections::constants::LiteralStorage;
    for storage in [LiteralStorage::PerLiteral, LiteralStorage::Buffer] {
        let mut module = self_recursive_module();
        Obfuscator::new()
            .add_protection(Constants {
                storage,
                ..Default::default()
            })
            .obfuscate(&mut module)
            .unwrap();
        assert!(!has_ldc_i4(&module, 0x1234_5678), "{storage:?}");
    }
}
