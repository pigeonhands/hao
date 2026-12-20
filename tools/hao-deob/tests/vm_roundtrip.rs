//! Round-trips hao-obf's VM protection through hao-deob's devirtualizer: build a
//! small console program with a few static `int(int…)` methods (arithmetic, a
//! `switch` with branches, and a static call), virtualize them with hao-obf's
//! opt-in `Vm` protection, then devirtualize and confirm the original CIL comes
//! back (opcode sequence), the `HaoVm` interpreter is gone, and — when `dotnet`
//! is present — the recovered image runs with identical output to the original.
//!
//! **Independent adversaries** (see [[obf-deob-independence]]). hao-obf's VM
//! randomizes its encoding per build on three axes: the opcode-tag alphabet, the
//! LCG-encrypted bytecode blob, and an `OperandCipher` that XOR-keys every slot
//! index, immediate, branch target and the `switch` count. hao-deob's static
//! decoder reverse-engineers all three from the *emitted interpreter* — the tag
//! map from the `.cctor`'s `OpMap`, the LCG key from its decrypt loop, and the
//! three operand keys from the `ldc` literals inside the interpreter's byte
//! readers — with no hao-obf dependency (the ISA model is hao-deob's own). The
//! obf is NOT weakened to make these pass; its correctness is independently
//! proven by execution in `hao-obf/tests/vm.rs`.

use std::process::Command;

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::vm::Vm;
use hao_obf::Obfuscator;

/// Builds a console module with `Add`/`Helper`/`Compute` (all virtualizable
/// `int(int…)` statics) and a `Main` that prints their results.
fn build_module() -> Module {
    let mut m = Module::new("VmApp", ModuleKind::Console, TargetRuntime::NetCore(9));
    m.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let console = m
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_int = m
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));

    // static int Add(int a, int b) => a + b;
    let add = program.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );

    // static int Helper(int x) => x * 2;
    let helper = program.add_method(
        Method::public_static(
            "Helper",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(2).op(OpCode::Mul).ret();
        })),
    );

    // static int Compute(int n) {
    //     switch (n) {
    //         case 0: return Helper(10);
    //         case 1: return n + 100;
    //         default: if (n > 3) return n * n; else return -n;
    //     }
    // }
    let helper_for_compute = helper.clone();
    let compute = program.add_method(
        Method::public_static(
            "Compute",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            let case0 = e.label();
            let case1 = e.label();
            let big = e.label();
            e.ldarg(0);
            e.switch(vec![case0, case1]);
            // default: if (n > 3) goto big; else return -n;
            e.ldarg(0).ldc_i4(3).branch(OpCode::Bgt, big);
            e.ldarg(0).op(OpCode::Neg).ret();
            e.mark(big);
            e.ldarg(0).ldarg(0).op(OpCode::Mul).ret();
            e.mark(case0);
            e.ldc_i4(10).call(helper_for_compute.clone()).ret();
            e.mark(case1);
            e.ldarg(0).ldc_i4(100).op(OpCode::Add).ret();
        })),
    );

    // static int Counter;  static int Tick(int n) { Counter = Counter + n; return Counter; }
    let counter = program.add_field(Field::public_static(
        "Counter",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let tick = program.add_method(
        Method::public_static(
            "Tick",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldsfld(counter.clone())
                .ldarg(0)
                .op(OpCode::Add)
                .stsfld(counter.clone());
            e.ldsfld(counter.clone()).ret();
        })),
    );

    // static void Main() { WriteLine(Add(3,4)); WriteLine(Compute(0|1|5)); WriteLine(Tick(10|5)); }
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(3)
                    .ldc_i4(4)
                    .call(add.clone())
                    .call(write_int.clone());
                for n in [0, 1, 5] {
                    e.ldc_i4(n).call(compute.clone()).call(write_int.clone());
                }
                for n in [10, 5] {
                    e.ldc_i4(n).call(tick.clone()).call(write_int.clone());
                }
                e.ret();
            }),
        ),
    );
    m.entry_point = Some(main);
    m
}

fn method_body(module: &Module, name: &str) -> MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == name)
        .unwrap_or_else(|| panic!("{name} exists"))
        .get()
        .body
        .clone()
        .unwrap_or_else(|| panic!("{name} has a body"))
}

fn opcodes(body: &MethodBody) -> Vec<OpCode> {
    body.instructions.iter().map(|i| i.opcode).collect()
}

fn virtualized() -> Module {
    let mut m = build_module();
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Vm::new())
        .obfuscate(&mut m)
        .unwrap();
    m
}

#[test]
fn devirtualizer_recovers_the_original_il() {
    // Original IL, captured before obfuscation.
    let original = build_module();
    let want_add = opcodes(&method_body(&original, "Add"));
    let want_helper = opcodes(&method_body(&original, "Helper"));
    let want_compute = opcodes(&method_body(&original, "Compute"));
    let want_tick = opcodes(&method_body(&original, "Tick"));
    // `Compute` really does carry a switch, branches and a call.
    assert!(want_compute.contains(&OpCode::Switch));
    assert!(want_compute.contains(&OpCode::Call));
    assert!(want_compute
        .iter()
        .any(|o| matches!(o, OpCode::Bgt | OpCode::Bgt_S)));
    // `Tick` really does read and write a static field.
    assert!(want_tick.contains(&OpCode::Ldsfld));
    assert!(want_tick.contains(&OpCode::Stsfld));

    let mut module = virtualized();
    // Obfuscated: the interpreter is present and `Compute` is now a stub calling
    // `HaoVm.Run` rather than its real body.
    assert!(
        module.find_type(("", "HaoVm")).is_some(),
        "VM should be injected"
    );
    let stub = method_body(&module, "Compute");
    assert!(
        stub.instructions
            .iter()
            .any(|i| i.callee().is_some_and(|t| t.name() == "Run")),
        "Compute should be a VM stub"
    );
    assert!(
        !opcodes(&stub).contains(&OpCode::Switch),
        "stub has no real IL"
    );

    // Devirtualize directly (before any generic cleanup), so the recovered IL is
    // exactly the lifter's output.
    let n = hao_deob::engine::vm::devirtualize(&mut module).unwrap();
    assert_eq!(n, 4, "Add, Helper, Compute and Tick were all virtualized");

    assert_eq!(opcodes(&method_body(&module, "Add")), want_add);
    assert_eq!(opcodes(&method_body(&module, "Helper")), want_helper);
    assert_eq!(opcodes(&method_body(&module, "Compute")), want_compute);
    assert_eq!(opcodes(&method_body(&module, "Tick")), want_tick);
}

#[test]
fn full_deobfuscation_removes_the_vm() {
    let module = virtualized();
    assert!(module.find_type(("", "HaoVm")).is_some());

    let recovered = hao_deob::deobfuscate(module).unwrap();
    assert!(
        recovered.find_type(("", "HaoVm")).is_none(),
        "the HaoVm interpreter must be gone after deobfuscation"
    );
    // The real IL is back (a devirtualized `Compute` has its switch again).
    assert!(opcodes(&method_body(&recovered, "Compute")).contains(&OpCode::Switch));
}

/// Recognition is **structural**, not name-based: strip every descriptive name
/// off the interpreter — the type, its `Run` method, its `Code`/`OpMap`/… fields —
/// as a rename pass would, and (with no protector marker present) only the
/// shape-based recognizer can still claim it. Proves the devirtualizer fires on a
/// renamed build, the way it would on a different obfuscator's equivalent VM.
#[test]
fn structural_recognition_survives_a_full_rename() {
    let module = virtualized();
    let haovm = module
        .find_type(("", "HaoVm"))
        .expect("interpreter present");
    {
        let mut td = haovm.get_mut();
        td.name = "ZZ".to_string();
    }
    for (i, meth) in haovm.get().methods.iter().enumerate() {
        // Leave the special `.cctor`/`.ctor` names alone, as a rename pass does.
        if meth.get().name.starts_with('.') {
            continue;
        }
        meth.get_mut().name = format!("mm{i}");
    }
    for (i, fld) in haovm.get().fields.iter().enumerate() {
        fld.get_mut().name = format!("ff{i}");
    }
    assert!(
        module.find_type(("", "HaoVm")).is_none() && module.find_type(("", "ZZ")).is_some(),
        "the interpreter is now renamed, with no HaoVm-shaped names left"
    );

    let recovered = hao_deob::deobfuscate(module).unwrap();
    // Structural recognition devirtualized every method despite the rename…
    assert!(opcodes(&method_body(&recovered, "Compute")).contains(&OpCode::Switch));
    // …and dropped the (renamed) interpreter.
    assert!(
        recovered.find_type(("", "ZZ")).is_none(),
        "the renamed interpreter must be gone after structural devirtualization"
    );
}

/// Builds a console module whose `I64Calc(int) -> int` does 64-bit arithmetic
/// (`ldc.i8`, long mul/add/rem/shr), a long comparison, and `conv.i8`/`conv.i4`,
/// with two `long` locals and one `int` local. Round-tripping it exercises the
/// devirtualizer's `i64` lifting and its per-local width inference.
fn build_i64_module() -> Module {
    let mut m = Module::new("VmI64App", ModuleKind::Console, TargetRuntime::NetCore(9));
    m.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let console = m
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_int = m
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let calc = program.add_method(
        Method::public_static(
            "I64Calc",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let a = e.declare_local(TypeSig::INT64);
            let b = e.declare_local(TypeSig::INT64);
            let r = e.declare_local(TypeSig::INT32);
            // a = (long)n * (long)n + 1000000000;
            e.ldarg(0).op(OpCode::Conv_I8).stloc(a);
            e.ldloc(a)
                .ldloc(a)
                .op(OpCode::Mul)
                .ldc_i8(1_000_000_000)
                .op(OpCode::Add)
                .stloc(a);
            // b = a % 1000;
            e.ldloc(a).ldc_i8(1000).op(OpCode::Rem).stloc(b);
            // r = (int)(a >> 10);
            e.ldloc(a)
                .ldc_i4(10)
                .op(OpCode::Shr)
                .op(OpCode::Conv_I4)
                .stloc(r);
            // if (a > 2000000000) r += (int)b; else r -= (int)b;
            let els = e.label();
            let end = e.label();
            e.ldloc(a).ldc_i8(2_000_000_000).op(OpCode::Cgt);
            e.branch(OpCode::Brfalse, els);
            e.ldloc(r)
                .ldloc(b)
                .op(OpCode::Conv_I4)
                .op(OpCode::Add)
                .stloc(r);
            e.branch(OpCode::Br, end);
            e.mark(els);
            e.ldloc(r)
                .ldloc(b)
                .op(OpCode::Conv_I4)
                .op(OpCode::Sub)
                .stloc(r);
            e.mark(end);
            e.ldloc(r).ret();
        })),
    );
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(move |e| {
                for n in [3, 50_000] {
                    e.ldc_i4(n).call(calc.clone()).call(write_int.clone());
                }
                e.ret();
            }),
        ),
    );
    m.entry_point = Some(main);
    m
}

fn virtualized_i64() -> Module {
    let mut m = build_i64_module();
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Vm::new())
        .obfuscate(&mut m)
        .unwrap();
    m
}

#[test]
fn devirtualizer_recovers_i64_il_and_local_widths() {
    let original = build_i64_module();
    let want = opcodes(&method_body(&original, "I64Calc"));
    assert!(want.contains(&OpCode::Ldc_I8));
    assert!(want.contains(&OpCode::Conv_I8));
    assert!(want.contains(&OpCode::Conv_I4));

    let mut module = virtualized_i64();
    assert!(module.find_type(("", "HaoVm")).is_some());
    let n = hao_deob::engine::vm::devirtualize(&mut module).unwrap();
    assert_eq!(n, 1, "I64Calc was virtualized");

    // The lifted IL matches the original opcode-for-opcode...
    assert_eq!(opcodes(&method_body(&module, "I64Calc")), want);
    // ...and the two `long` locals were re-typed as int64 (not int32).
    let locals = method_body(&module, "I64Calc").locals;
    assert_eq!(
        locals.iter().filter(|t| **t == TypeSig::INT64).count(),
        2,
        "both long locals recovered as int64: {locals:?}"
    );
    assert_eq!(
        locals.iter().filter(|t| **t == TypeSig::INT32).count(),
        1,
        "the int local stays int32: {locals:?}"
    );
}

#[test]
fn devirtualized_i64_assembly_runs_identically() {
    let Some(baseline) = run(&build_i64_module(), "vm_i64_original") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    let recovered = hao_deob::deobfuscate(virtualized_i64()).unwrap();
    assert!(
        recovered.find_type(("", "HaoVm")).is_none(),
        "HaoVm must be gone after deobfuscation"
    );
    let got = run(&recovered, "vm_i64_recovered").unwrap();
    assert_eq!(baseline.lines().count(), 2);
    assert_eq!(
        got, baseline,
        "devirtualized i64 program must match the original"
    );
}

/// Writes a module to a runnable net9.0 directory and returns its stdout, or
/// `None` if `dotnet` is unavailable.
fn run(module: &Module, sub: &str) -> Option<String> {
    let data = module.write().expect("write module");
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(sub);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("VmApp.dll"), &data).unwrap();
    std::fs::write(
        dir.join("VmApp.runtimeconfig.json"),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let output = Command::new("dotnet")
        .arg(dir.join("VmApp.dll"))
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn devirtualized_assembly_runs_identically() {
    let Some(baseline) = run(&build_module(), "vm_original") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    let recovered = hao_deob::deobfuscate(virtualized()).unwrap();
    let got = run(&recovered, "vm_recovered").unwrap();
    // Add(3,4)=7, Compute(0)=Helper(10)=20, Compute(1)=101, Compute(5)=25,
    // Tick(10)=10, Tick(5)=15 (Counter accumulates).
    assert_eq!(baseline, "7\n20\n101\n25\n10\n15\n");
    assert_eq!(
        got, baseline,
        "devirtualized program must match the original"
    );
}

/// [`virtualized`], with the last method's `Entries` offset pointing past the
/// bytecode blob, so that one method can't be decoded.
fn virtualized_with_bad_entry() -> Module {
    let module = virtualized();
    let haovm = module.find_type(("", "HaoVm")).unwrap();
    let cctor = haovm
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .unwrap()
        .clone();
    cctor.edit_body(|body| {
        let code = &mut body.instructions;
        let stsfld = code
            .iter()
            .position(|i| {
                i.opcode == OpCode::Stsfld
                    && matches!(&i.operand, Operand::Token(t) if t.name() == "Entries")
            })
            .unwrap();
        // The last element group's value is the `ldc` just before its stelem.
        let last_store = code[..stsfld]
            .iter()
            .rposition(|i| i.opcode == OpCode::Stelem_I4)
            .unwrap();
        code[last_store - 1] = Instruction::ldc_i4(0x7fff_0000);
    });
    module
}

/// One virtualized method whose bytecode can't be decoded is skipped and
/// reported; the others are still devirtualized, and the run doesn't fail.
#[test]
fn an_undecodable_method_is_skipped_not_fatal() {
    let mut module = virtualized_with_bad_entry();
    let report = hao_deob::engine::vm::devirtualize_reporting(&mut module);
    // The bad offset ends the previous method's range too, so two are left.
    assert_eq!(report.lifted, 2, "the other methods are lifted");
    assert_eq!(report.skipped.len(), 2, "{:?}", report.skipped);

    let mut events = Vec::new();
    let module = Module::from_bytes(&virtualized_with_bad_entry().write().unwrap()).unwrap();
    hao_deob::Pipeline::with_builtins()
        .run_with(module, &mut |event: &hao_deob::ProgressEvent| {
            events.push(format!("{event:?}"))
        })
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.contains(hao_deob::engine::vm::SKIPPED_METHOD_EVENT)),
        "{events:?}"
    );
}

/// `static int Measure(int n) { string s = "abc"; string t = null; if (n > 0)
/// t = s; return t == null ? -1 : t.Length + n; }` with a console `Main`
/// printing `Measure(0)` and `Measure(2)`: two reference locals.
fn build_reference_local_module() -> Module {
    let mut m = Module::new("VmRefApp", ModuleKind::Console, TargetRuntime::NetCore(9));
    m.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let console = m
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_int = m
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let length = m
        .import_well_known_method(hao::prelude::well_known::StringMethod::GetLength)
        .unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let measure = program.add_method(
        Method::public_static(
            "Measure",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            let s = e.declare_local(TypeSig::STRING);
            let t = e.declare_local(TypeSig::STRING);
            let (skip, none) = (e.label(), e.label());
            e.ldstr("abc").stloc(s);
            e.ldnull().stloc(t);
            e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, skip);
            e.ldloc(s).stloc(t);
            e.mark(skip);
            e.ldloc(t).branch(OpCode::Brfalse, none);
            e.ldloc(t).callvirt(&length).ldarg(0).op(OpCode::Add).ret();
            e.mark(none);
            e.ldc_i4(-1).ret();
        })),
    );
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(move |e| {
                for n in [0, 2] {
                    e.ldc_i4(n).call(measure.clone()).call(&write_int);
                }
                e.ret();
            }),
        ),
    );
    m.entry_point = Some(main);
    m
}

#[test]
fn devirtualized_reference_locals_keep_their_types() {
    let mut module = build_reference_local_module();
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Vm::new())
        .obfuscate(&mut module)
        .unwrap();
    let n = hao_deob::engine::vm::devirtualize(&mut module).unwrap();
    assert_eq!(n, 1, "Measure was virtualized");
    let locals = method_body(&module, "Measure").locals;
    assert!(
        locals.iter().all(|t| *t == TypeSig::STRING),
        "string locals recovered as string: {locals:?}"
    );
    let Some(baseline) = run(&build_reference_local_module(), "vm_ref_original") else {
        eprintln!("skipping run: dotnet not installed");
        return;
    };
    assert_eq!(baseline, "-1\n5\n");
    let recovered = Module::from_bytes(&module.write().unwrap()).unwrap();
    assert_eq!(run(&recovered, "vm_ref_recovered").unwrap(), baseline);
}
