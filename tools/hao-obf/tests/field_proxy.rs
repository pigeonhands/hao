//! Field proxy redirects field accesses through generated get/set proxies, and
//! the program still runs correctly under `dotnet`.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::field_proxy::FieldProxy;
use hao_obf::Obfuscator;

/// A module whose `Main` sets and reads both a static field and an instance
/// field, printing a value that depends on both, so proxied get/set must be
/// correct for the output to match.
fn fields_module() -> Module {
    let mut module = Module::new("Flds", ModuleKind::Console, TargetRuntime::NetCore(9));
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
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    // class Box { public int V; public Box() {} }
    let boxed = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Box",
        Some(object.clone()),
    ));
    let v = boxed.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    boxed.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    let box_ctor = boxed.get().methods[0].clone();

    // static class Program { static int S; static void Main() {...} }
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let s = program.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "S",
        FieldSig { ty: TypeSig::INT32 },
    ));

    // Main:  S = 40; var b = new Box(); b.V = 2; Console.WriteLine(S + b.V);
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let b = e.declare_local(TypeSig::class(TypeDefOrRef::TypeDef(boxed.clone())));
            e.ldc_i4(40).stsfld(s.clone()); // stsfld
            e.emit(Instruction::newobj(box_ctor)).stloc(b);
            e.ldloc(b).ldc_i4(2).stfld(v.clone()); // stfld
            e.ldsfld(s.clone()); // ldsfld
            e.ldloc(b).ldfld(v.clone()); // ldfld
            e.op(OpCode::Add);
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Generated proxies are named `get_N` / `set_N` and emitted into the field's
/// own declaring type.
fn proxy_method_count(module: &Module) -> usize {
    module
        .all_methods()
        .iter()
        .filter(|m| {
            let name = &m.get().name;
            let digits = name
                .strip_prefix("get_")
                .or_else(|| name.strip_prefix("set_"));
            digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
        .count()
}

#[test]
fn generates_field_proxies() {
    let mut module = fields_module();
    Obfuscator::new()
        .add_protection(FieldProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    // Four accesses: stsfld, stfld, ldsfld, ldfld.
    assert_eq!(proxy_method_count(&module), 4, "one proxy per field access");

    // The original accesses are gone from Main — all routed through calls.
    let main = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Main")
        .unwrap();
    let md = main.get();
    let body = md.body.as_ref().unwrap();
    assert!(
        !body.instructions.iter().any(|i| matches!(
            i.opcode,
            OpCode::Ldfld | OpCode::Stfld | OpCode::Ldsfld | OpCode::Stsfld
        )),
        "field accesses in Main are replaced by calls"
    );
}

#[test]
fn proxied_fields_program_still_runs() {
    let mut module = fields_module();
    Obfuscator::new()
        .add_protection(FieldProxy::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let Ok(output) = hao::testing::run_under_dotnet(&data, "Flds") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "field-proxied exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // 40 + 2 = 42.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

#[test]
fn initonly_field_store_is_not_proxied() {
    // Store-proxying a readonly field would be unverifiable; the store must stay
    // a direct `stsfld`. Loads of it may still be proxied.
    let mut module = Module::new("Ro", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "C",
        Some(object),
    ));
    let ro = program.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::InitOnly,
        "RO",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let ro_store = ro.clone();
    program.add_method(Method::new_cctor().with_body(Emitter::build(move |e| {
        e.ldc_i4(7).stsfld(ro_store).ret();
    })));
    program.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldsfld(ro).ret();
            }),
        ),
    );

    Obfuscator::new()
        .add_protection(FieldProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    let cctor = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().is_cctor())
        .unwrap();
    assert!(
        cctor
            .get()
            .body
            .clone()
            .unwrap()
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Stsfld),
        "the initonly store must stay a direct stsfld, not a proxy call"
    );
    assert!(
        !module
            .all_methods()
            .into_iter()
            .any(|m| m.get().name.starts_with("set_")),
        "no setter proxy should be generated for a readonly field"
    );
}

/// A `volatile.`-prefixed static-field load must not be redirected to a `call`
/// (that would strand the prefix on a `call`, which is invalid IL). The plain
/// store is still proxied; the prefixed load is left in place and the program
/// runs.
#[test]
fn prefixed_field_access_is_not_proxied() {
    let mut module = Module::new("Vol", ModuleKind::Console, TargetRuntime::NetCore(9));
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
        "App",
        "Program",
        Some(object),
    ));
    let v = program.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    // Main: V = 5; Console.WriteLine(volatile. ldsfld V);
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).stsfld(v.clone());
            e.emit(Instruction::new(OpCode::Volatile, Operand::None));
            e.ldsfld(v.clone());
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(FieldProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    // The plain store is proxied (1 proxy); the volatile load stays a ldsfld
    // right after the volatile. prefix.
    assert_eq!(
        proxy_method_count(&module),
        1,
        "only the plain store is proxied"
    );
    let main = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Main")
        .unwrap();
    let body = main.get().body.clone().unwrap();
    let vol = body
        .instructions
        .iter()
        .position(|i| i.opcode == OpCode::Volatile)
        .expect("volatile. prefix survives");
    assert_eq!(
        body.instructions[vol + 1].opcode,
        OpCode::Ldsfld,
        "the prefixed load is left in place"
    );

    let data = module.write().expect("write");
    let Ok(output) = hao::testing::run_under_dotnet(&data, "Vol") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "volatile field exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "5\n");
}

/// Several sites performing the same (field, access) share one generated proxy
/// rather than each getting its own, and the program still prints the right sum.
#[test]
fn repeated_access_shares_one_proxy() {
    let mut module = Module::new("Dedup", ModuleKind::Console, TargetRuntime::NetCore(9));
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
        "App",
        "Program",
        Some(object),
    ));
    let n = program.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    // Main: N = 7; Console.WriteLine(N + N + N);  (three ldsfld of the same field)
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7).stsfld(n.clone());
            e.ldsfld(n.clone()).ldsfld(n.clone()).op(OpCode::Add);
            e.ldsfld(n.clone()).op(OpCode::Add);
            e.emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);

    Obfuscator::new()
        .add_protection(FieldProxy::new())
        .obfuscate(&mut module)
        .unwrap();

    // One store proxy and one load proxy — the three loads share the load proxy.
    assert_eq!(
        proxy_method_count(&module),
        2,
        "the repeated load reuses a single proxy"
    );
    let load_proxy = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name.starts_with("get_"))
        .expect("a load proxy");
    let main = module.find_method("App.Program", "Main").unwrap();
    let calls = main
        .get()
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter(|i| matches!(&i.operand, Operand::Token(t) if t == &MemberToken::from(load_proxy.clone())))
        .count();
    assert_eq!(calls, 3, "all three loads call the one shared proxy");

    let data = module.write().expect("write");
    let Ok(output) = hao::testing::run_under_dotnet(&data, "Dedup") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "dedup exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "21\n");
}
