//! TypeScramble turns a static method's class-typed signature into method
//! generic parameters and rewrites call sites to a method-spec; the program
//! still runs under `dotnet`.

use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::typescramble::{Aggression, TypeScramble};
use hao_obf::Obfuscator;

/// A module with `class Box {}`, `static Box Pick(Box a, Box b) => a;` and a
/// `Main` that calls `Pick(new Box(), new Box())` then prints "ok".
fn box_module() -> Module {
    let mut module = Module::new("Scramble", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    // public class Box { public Box() {} }
    let box_ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Box",
        Some(object.clone()),
    ));
    let box_ctor = box_ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    let box_sig = TypeSig::class(TypeDefOrRef::TypeDef(box_ty.clone()));

    // static class Program
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    // static Box Pick(Box a, Box b) => a;
    let pick = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Pick",
            MethodSig::new_static(box_sig.clone(), vec![box_sig.clone(), box_sig.clone()]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ret();
        })),
    );
    // static void Main() { Pick(new Box(), new Box()); Console.WriteLine("ok"); }
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.emit(Instruction::newobj(box_ctor.clone()));
            e.emit(Instruction::newobj(box_ctor));
            e.emit(Instruction::call(pick));
            e.pop();
            e.ldstr("ok").emit(Instruction::call(write_line));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A module with an INSTANCE method `int Widget.Combine(int n, string s, Widget
/// other) => n + s.Length;` and a `Main` printing `new Widget().Combine(3,
/// "hello", new Widget())` → 8. Exercises Moderate: an instance method with
/// `int` + `string` + `class` params.
fn widget_module() -> Module {
    let mut module = Module::new("Widget", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let string_ty = module.corlib_type(SystemType::String).unwrap();
    let get_length = module
        .import_method_on(
            &string_ty,
            "get_Length",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .unwrap();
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

    let widget = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "App",
        "Widget",
        Some(object.clone()),
    ));
    let widget_sig = TypeSig::class(TypeDefOrRef::TypeDef(widget.clone()));
    let widget_ctor = widget.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    // int Combine(int n, string s, Widget other) => n + s.Length;  (arg0 = this)
    widget.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Combine",
            MethodSig::new_instance(
                TypeSig::INT32,
                vec![TypeSig::INT32, TypeSig::STRING, widget_sig.clone()],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(1); // n
            e.ldarg(2); // s
            e.emit(Instruction::call(get_length)); // s.Length
            e.op(OpCode::Add);
            e.ret();
        })),
    );

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let combine = find_method(&module, "Combine");
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.emit(Instruction::newobj(widget_ctor.clone())); // a (receiver)
            e.ldc_i4(3);
            e.ldstr("hello");
            e.emit(Instruction::newobj(widget_ctor.clone())); // other
            e.emit(Instruction::call(combine)); // a.Combine(3, "hello", b)
            e.emit(Instruction::call(write_line_int));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A module exercising Aggressive: two static methods with `int` locals used in
/// arithmetic, where a scrambled `Driver` calls a scrambled `Compute` (so the
/// call site must remap through `Driver`'s own generic). Prints `Driver(5)` = 20.
///   `int Compute(int a, int b) { int t = a*b; return t+a; }`  (5,2 -> 15)
///   `int Driver(int x)         { int y = Compute(x,2); return y+x; }` (5 -> 20)
fn compute_driver_module() -> Module {
    let mut module = Module::new("Agg", ModuleKind::Console, TargetRuntime::NetCore(9));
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
        "App",
        "Program",
        Some(object),
    ));
    let compute = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Compute",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let t = e.declare_local(TypeSig::INT32);
            e.ldarg(0).ldarg(1).op(OpCode::Mul).stloc(t); // t = a * b
            e.ldloc(t).ldarg(0).op(OpCode::Add).ret(); // return t + a
        })),
    );
    let driver = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Driver",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let y = e.declare_local(TypeSig::INT32);
            e.ldarg(0)
                .ldc_i4(2)
                .emit(Instruction::call(compute))
                .stloc(y); // y = Compute(x, 2)
            e.ldloc(y).ldarg(0).op(OpCode::Add).ret(); // return y + x
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5)
                .emit(Instruction::call(driver))
                .emit(Instruction::call(write_line_int));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A module with `sealed class Holder { int A; string B; }` used externally
/// (newobj + field access) and `Run()` returning `h.A + h.B.Length`. Max turns
/// `Holder` into `` Holder`2<T0,T1> `` and every reference into `Holder<int,string>`.
///   `Run()`: h.A = 7; h.B = "xy"; return 7 + 2 = 9.
fn holder_module() -> Module {
    let mut module = Module::new("Holder", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let string_ty = module.corlib_type(SystemType::String).unwrap();
    let get_length = module
        .import_method_on(
            &string_ty,
            "get_Length",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .unwrap();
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

    // sealed class Holder { public int A; public string B; public Holder(){} }
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::BeforeFieldInit,
        "App",
        "Holder",
        Some(object.clone()),
    ));
    let a_field = holder.add_field(Field::new(
        FieldFlags::Public,
        "A",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let b_field = holder.add_field(Field::new(
        FieldFlags::Public,
        "B",
        FieldSig {
            ty: TypeSig::STRING,
        },
    ));
    let holder_ctor = holder.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    let holder_sig = TypeSig::class(TypeDefOrRef::TypeDef(holder.clone()));

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    let run = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Run",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let h = e.declare_local(holder_sig.clone());
            e.emit(Instruction::newobj(holder_ctor.clone())).stloc(h); // h = new Holder()
            e.ldloc(h).ldc_i4(7).stfld(a_field.clone()); // h.A = 7
            e.ldloc(h).ldstr("xy").stfld(b_field.clone()); // h.B = "xy"
            e.ldloc(h).ldfld(a_field.clone()); // h.A
            e.ldloc(h)
                .ldfld(b_field.clone())
                .emit(Instruction::call(get_length)); // h.B.Length
            e.op(OpCode::Add).ret(); // return h.A + h.B.Length
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.emit(Instruction::call(run))
                .emit(Instruction::call(write_line_int));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Writes `module` as `asm` and runs it under dotnet, returning stdout (or
/// `None` when dotnet is absent).
fn run_module(module: &Module, asm: &str, name: &str) -> Option<String> {
    let data = module.write().expect("write");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{asm}.dll")), &data).unwrap();
    std::fs::write(
        dir.join(format!("{asm}.runtimeconfig.json")),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let out = Command::new("dotnet")
        .arg(dir.join(format!("{asm}.dll")))
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "exe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn find_method(module: &Module, name: &str) -> Entry<Method> {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == name)
        .expect("method")
}

#[test]
fn scrambles_signature_to_generics() {
    let mut module = box_module();
    Obfuscator::new()
        .add_protection(TypeScramble::new())
        .obfuscate(&mut module)
        .unwrap();

    let pick = find_method(&module, "Pick");
    let pick = pick.get();
    assert_eq!(pick.signature.generic_param_count, 1, "one generic param");
    assert!(
        pick.signature.flags.contains(SignatureFlags::GENERIC),
        "sig marked generic"
    );
    assert!(
        matches!(pick.signature.ret, TypeSig::MVar(0)),
        "return type scrambled to !!0, got {:?}",
        pick.signature.ret
    );
    assert!(
        pick.signature
            .params
            .iter()
            .all(|p| matches!(p, TypeSig::MVar(0))),
        "params scrambled to !!0"
    );
}

#[test]
fn scrambled_program_still_runs() {
    let mut module = box_module();
    Obfuscator::new()
        .add_protection(TypeScramble::new())
        .obfuscate(&mut module)
        .unwrap();
    let data = module.write().expect("write");

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scramble_run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Scramble.dll"), &data).unwrap();
    std::fs::write(
        dir.join("Scramble.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let Ok(output) = Command::new("dotnet")
        .arg(dir.join("Scramble.dll"))
        .output()
    else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert!(
        output.status.success(),
        "scrambled exe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ok\n");
}

#[test]
fn conservative_skips_instance_methods() {
    // The instance method `Combine` is untouched at the default level.
    let mut module = widget_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Conservative))
        .obfuscate(&mut module)
        .unwrap();
    let combine = find_method(&module, "Combine");
    assert_eq!(
        combine.get().signature.generic_param_count,
        0,
        "Conservative leaves instance methods concrete"
    );
}

#[test]
fn moderate_scrambles_instance_method_mixed_types() {
    let mut module = widget_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Moderate))
        .obfuscate(&mut module)
        .unwrap();

    let combine = find_method(&module, "Combine");
    let combine = combine.get();
    // Distinct types int, string, Widget -> three method generics; the return
    // (int) dedups with the first param, so it is !!0.
    assert_eq!(
        combine.signature.generic_param_count, 3,
        "int, string, Widget"
    );
    assert!(combine.signature.flags.contains(SignatureFlags::GENERIC));
    assert!(matches!(combine.signature.ret, TypeSig::MVar(0)));
    assert!(
        combine
            .signature
            .params
            .iter()
            .all(|p| matches!(p, TypeSig::MVar(_))),
        "every param scrambled to a method generic, got {:?}",
        combine.signature.params
    );
}

#[test]
fn max_genericizes_a_type_definition() {
    let mut module = holder_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Max))
        .obfuscate(&mut module)
        .unwrap();

    // Holder became a generic type `Holder`2<T0, T1>` with its fields as !0/!1.
    let holder = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "Holder`2")
        .expect("Holder was renamed with its arity");
    let holder = holder.get();
    assert_eq!(holder.generic_params.len(), 2);
    let a = holder.find_field("A").unwrap();
    let b = holder.find_field("B").unwrap();
    assert!(matches!(a.get().signature.ty, TypeSig::Var(0)));
    assert!(matches!(b.get().signature.ty, TypeSig::Var(1)));
}

#[test]
fn max_scrambled_program_still_runs() {
    let reference = holder_module();
    let mut module = holder_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Max))
        .obfuscate(&mut module)
        .unwrap();
    match (
        run_module(&module, "Holder", "scramble_holder"),
        run_module(&reference, "Holder", "scramble_holder_ref"),
    ) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "9\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn aggressive_genericizes_locals_and_remaps_caller() {
    let mut module = compute_driver_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Aggressive))
        .obfuscate(&mut module)
        .unwrap();

    // Both methods scrambled over the single distinct type `int` -> one generic.
    let compute = find_method(&module, "Compute");
    assert_eq!(compute.get().signature.generic_param_count, 1);

    // Driver's call to Compute is remapped through Driver's own generic: the
    // MethodSpec instantiation is !!0 (Driver's), not the concrete int.
    let driver = find_method(&module, "Driver");
    let driver = driver.get();
    let body = driver.body.as_ref().unwrap();
    let spec = body
        .instructions
        .iter()
        .find_map(|i| match &i.operand {
            Operand::Token(MemberToken::MethodSpec(s)) => Some(s.clone()),
            _ => None,
        })
        .expect("Driver calls Compute via a MethodSpec");
    assert_eq!(
        spec.get().instantiation,
        vec![TypeSig::MVar(0)],
        "the call site passes Driver's own generic, not concrete int"
    );
}

#[test]
fn aggressive_scrambled_program_still_runs() {
    let reference = compute_driver_module();
    let mut module = compute_driver_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Aggressive))
        .obfuscate(&mut module)
        .unwrap();
    match (
        run_module(&module, "Agg", "scramble_agg"),
        run_module(&reference, "Agg", "scramble_agg_ref"),
    ) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "20\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn moderate_scrambled_instance_method_still_runs() {
    let reference = widget_module();
    let mut module = widget_module();
    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Moderate))
        .obfuscate(&mut module)
        .unwrap();
    match (
        run_module(&module, "Widget", "scramble_widget"),
        run_module(&reference, "Widget", "scramble_widget_ref"),
    ) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "8\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A `const` (literal) field and a `HasFieldRVA` field keep their concrete type
/// when their declaring type is genericized at Max; only the ordinary instance
/// field becomes a generic variable.
#[test]
fn literal_and_fieldrva_fields_are_not_genericized() {
    let mut module = Module::new("Lit", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    // sealed class C { public int N; const int K = 5; static int[] Data /*FieldRVA*/; }
    let c = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::BeforeFieldInit,
        "App",
        "C",
        Some(object),
    ));
    c.add_field(Field::new(
        FieldFlags::Public,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    c.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::Literal | FieldFlags::HasDefault,
        "K",
        FieldSig { ty: TypeSig::INT32 },
    ));
    c.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "Data",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::INT32),
        },
    ));

    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Max))
        .obfuscate(&mut module)
        .unwrap();

    let c = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name.starts_with("C`"))
        .expect("C was genericized");
    let c = c.get();
    assert!(
        matches!(
            c.find_field("N").unwrap().get().signature.ty,
            TypeSig::Var(_)
        ),
        "the ordinary field is genericized"
    );
    assert_eq!(
        c.find_field("K").unwrap().get().signature.ty,
        TypeSig::INT32,
        "the literal field keeps its concrete type"
    );
    assert_eq!(
        c.find_field("Data").unwrap().get().signature.ty,
        TypeSig::sz_array(TypeSig::INT32),
        "the FieldRVA field keeps its concrete type"
    );
}

/// A vararg method (non-default calling convention) is left unscrambled — its
/// signature cannot carry the GENERIC convention.
#[test]
fn vararg_method_is_not_scrambled() {
    let mut module = Module::new("Va", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let c = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "C",
        Some(object.clone()),
    ));
    let obj_ty = TypeSig::class(TypeDefOrRef::TypeDef(c.clone()));
    let mut sig = MethodSig::new_static(obj_ty.clone(), vec![obj_ty.clone()]);
    sig.calling_convention = CallingConvention::VarArg;
    c.add_method(
        Method::public_static("V", sig).with_body(Emitter::build(|e| {
            e.ldarg(0).ret();
        })),
    );

    Obfuscator::new()
        .add_protection(TypeScramble::with_level(Aggression::Aggressive))
        .obfuscate(&mut module)
        .unwrap();

    let v = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "V")
        .unwrap();
    let v = v.get();
    assert!(
        v.generic_params.is_empty(),
        "a vararg method is not turned generic"
    );
    assert_eq!(
        v.signature.calling_convention,
        CallingConvention::VarArg,
        "its calling convention is untouched"
    );
    assert!(
        !matches!(v.signature.ret, TypeSig::MVar(_)),
        "its signature is not scrambled"
    );
}
