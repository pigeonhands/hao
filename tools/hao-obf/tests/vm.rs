//! VM virtualization: a method's body is replaced by a bytecode-interpreter
//! stub, yet the program prints the same result when run under `dotnet`.

use hao::dotnet::il::OpCode;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::vm::Vm;
use hao_obf::{Obfuscator, Scope};

/// A console app whose `Compute(int, int) -> int` exercises arithmetic, a local
/// and a conditional branch; `Main` prints `Compute(7,9)` then `Compute(3,5)`.
///
/// `Compute(a, b)`: `c = a + b; if (c > 10) c = c * 2; return c - a;`
///   - 7,9 → c=16 → >10 → 32 → 32-7 = 25
///   - 3,5 → c=8  → !>10 → 8  → 8-3  = 5
fn compute_module() -> Module {
    let mut module = Module::new("Vm", ModuleKind::Console, TargetRuntime::NetCore(9));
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

    let compute = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Compute",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let c = e.declare_local(TypeSig::INT32);
            let skip = e.label();
            e.ldarg(0).ldarg(1).op(OpCode::Add).stloc(c); // c = a + b
            e.ldloc(c).ldc_i4(10).op(OpCode::Cgt); // c > 10 ?
            e.branch(OpCode::Brfalse, skip);
            e.ldloc(c).ldc_i4(2).op(OpCode::Mul).stloc(c); // c = c * 2
            e.mark(skip);
            e.ldloc(c).ldarg(0).op(OpCode::Sub).ret(); // return c - a
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7)
                .ldc_i4(9)
                .emit(Instruction::call(compute.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(3)
                .ldc_i4(5)
                .emit(Instruction::call(compute.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A console app whose `Sum(int n) -> int` loops (a backward branch): it returns
/// `1 + 2 + ... + n`. `Main` prints `Sum(5)` → 15.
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
    // int Sum(int n): s=0; i=1; while (i <= n) { s += i; i++; } return s;
    let sum = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Sum",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let s = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let cond = e.label();
            e.ldc_i4(0).stloc(s); // s = 0
            e.ldc_i4(1).stloc(i); // i = 1
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.ldloc(s).ldloc(i).op(OpCode::Add).stloc(s); // s += i
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i); // i += 1
            e.mark(cond);
            e.ldloc(i).ldarg(0); // push i, push n (arg 0)
            e.branch(OpCode::Ble, body); // if i <= n, loop
            e.ldloc(s).ret(); // return s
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
                .emit(Instruction::call(sum.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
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

/// `Compute` keeps its name/signature but its body becomes a call into `HaoVm`.
fn calls_haovm(module: &Module) -> bool {
    module.all_types().iter().any(|t| t.get().name == "HaoVm")
}

#[test]
fn virtualizes_only_the_scoped_method() {
    let mut module = compute_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Compute"))
        .obfuscate(&mut module)
        .unwrap();

    assert!(calls_haovm(&module), "the HaoVm interpreter was injected");

    // Compute's body is now a stub that calls HaoVm.Run (no bare `add` left).
    let compute = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Compute")
        .unwrap();
    let body = compute.get().body.clone().unwrap();
    assert!(
        body.instructions
            .iter()
            .any(|i| matches!(&i.operand, Operand::Token(t) if t.name() == "Run")),
        "Compute now calls HaoVm.Run"
    );
    assert!(
        !body.instructions.iter().any(|i| i.opcode == OpCode::Add),
        "Compute's original arithmetic is gone from its body"
    );
}

#[test]
fn virtualized_method_runs_the_same_under_dotnet() {
    let reference = compute_module();
    let mut module = compute_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Compute"))
        .obfuscate(&mut module)
        .unwrap();

    // The protected program prints exactly what the original would.
    let expected = run_named(&reference, "Vm");
    match (run_named(&module, "Vm"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "25\n5\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

#[test]
fn virtualized_loop_runs_the_same_under_dotnet() {
    let reference = sum_module();
    let mut module = sum_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Sum"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    // A backward branch (the loop) survives virtualization.
    let expected = run_named(&reference, "Sum");
    match (run_named(&module, "Sum"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "15\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A module exercising the call slice: `Box` (an `int` field `V`, a ctor and an
/// instance `Get()`), a static `Make(int)` that does `newobj`, `callvirt`,
/// `ldfld` and `ldstr`+`String.Length`, and mutually recursive `Ping`/`Pong`
/// (both virtualized, so the shared VM stack must be re-entrant).
///
/// `Make(5)` → 5 + 5 + "hi".Length(2) = 12; `Ping(5)` → 5. Main prints "12\n5\n".
fn calls_module() -> Module {
    let mut module = Module::new("Calls", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let string_t = module.corlib_type(SystemType::String).unwrap();
    let string_len = module
        .import_method_on(
            &string_t,
            "get_Length",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .unwrap();

    // class Box { public int V; Box(int v){V=v;} public int Get(){return V;} }
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let boxt = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Box",
        Some(object.clone()),
    ));
    let v_field = boxt.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let box_ctor = boxt.add_method(Method::new_ctor(vec![TypeSig::INT32]).with_body(
        Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor.clone())); // base()
            e.ldarg(0).ldarg(1).stfld(v_field.clone()); // this.V = v
            e.ret();
        }),
    ));
    let box_get = boxt.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldfld(v_field.clone()).ret();
        })),
    );

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // static int Make(int x) { var b = new Box(x); return b.Get() + b.V + "hi".Length; }
    let make = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Make",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let b = e.declare_local(TypeSig::class(TypeDefOrRef::TypeDef(boxt.clone())));
            e.ldarg(0).newobj(box_ctor.clone()).stloc(b);
            e.ldloc(b).callvirt(box_get.clone());
            e.ldloc(b).ldfld(v_field.clone()).op(OpCode::Add);
            e.ldstr("hi").callvirt(string_len.clone()).op(OpCode::Add);
            e.ret();
        })),
    );
    // Mutually recursive Ping/Pong (both virtualized) → re-entrant VM stack.
    let ping = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Ping",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    ));
    let pong = program.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Pong",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    ));
    // int Ping(int n){ if (n<=0) return 0; return 1 + Pong(n-1); }  (and mirror)
    let recur = |other: Entry<Method>| {
        Emitter::build(move |e| {
            let done = e.label();
            e.ldarg(0).ldc_i4(0).branch(OpCode::Bgt, done);
            e.ldc_i4(0).ret();
            e.mark(done);
            e.ldc_i4(1)
                .ldarg(0)
                .ldc_i4(1)
                .op(OpCode::Sub)
                .emit(Instruction::call(other.clone()))
                .op(OpCode::Add)
                .ret();
        })
    };
    ping.get_mut().body = Some(recur(pong.clone()));
    pong.get_mut().body = Some(recur(ping.clone()));

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5)
                .emit(Instruction::call(make.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(5)
                .emit(Instruction::call(ping.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn virtualized_calls_run_the_same_under_dotnet() {
    let reference = calls_module();
    let mut module = calls_module();
    // All eligible (static int(int…)) methods: Make, Ping, Pong. Get/.ctor/Main
    // are left alone (instance or non-int).
    Obfuscator::new()
        .add_protection(Vm::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));
    // Make is virtualized: its newobj/call are gone from its own body.
    let make = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Make")
        .unwrap();
    let body = make.get().body.clone().unwrap();
    assert!(
        body.instructions
            .iter()
            .any(|i| matches!(&i.operand, Operand::Token(t) if t.name() == "Run")),
        "Make now calls HaoVm.Run"
    );
    assert!(
        !body.instructions.iter().any(|i| i.opcode == OpCode::Newobj),
        "Make's newobj moved into the VM"
    );

    let expected = run_named(&reference, "Calls");
    match (run_named(&module, "Calls"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "12\n5\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app exercising static-field access: a `static int Counter`, and a
/// `Bump(int n) -> int` that does `Counter = Counter + n; return Counter;`
/// (`ldsfld`, `stsfld`). `Main` prints `Bump(5)` then `Bump(3)` → 5, 8.
fn static_field_module() -> Module {
    let mut module = Module::new("VmSf", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let counter = program.add_field(Field::public_static(
        "Counter",
        FieldSig { ty: TypeSig::INT32 },
    ));
    // int Bump(int n) { Counter = Counter + n; return Counter; }
    let bump = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Bump",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldsfld(counter.clone())
                .ldarg(0)
                .op(OpCode::Add)
                .stsfld(counter.clone());
            e.ldsfld(counter.clone()).ret();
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
                .emit(Instruction::call(bump.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(3)
                .emit(Instruction::call(bump.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// `Bump` reads and writes a static field through the VM (`ldsfld`/`stsfld`) and
/// still produces identical output under dotnet.
#[test]
fn virtualized_static_field_runs_the_same_under_dotnet() {
    let reference = static_field_module();
    let mut module = static_field_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Bump"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Bump was virtualized");

    // Bump's static-field access moved into the VM: no ldsfld/stsfld left in it.
    let bump = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Bump")
        .unwrap();
    let body = bump.get().body.clone().unwrap();
    assert!(
        !body
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Ldsfld | OpCode::Stsfld)),
        "Bump's static-field access moved into the VM"
    );

    let expected = run_named(&reference, "VmSf");
    match (run_named(&module, "VmSf"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "5\n8\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app exercising the i64 value model: `Mix(int x) -> int` does 64-bit
/// arithmetic (`ldc.i8`, long mul/add/rem/and/xor/shr), a long comparison, and
/// the conversions (`conv.i8`/`conv.i4`/`conv.u1`/`conv.u2`/`conv.u4`/`conv.u8`),
/// narrowing back to `int`. `Main` prints `Mix` for several inputs. The exact
/// values don't matter — the test asserts the virtualized output equals the
/// unobfuscated reference, so the real CLR is the oracle for the VM's long math.
fn i64_module() -> Module {
    let mut module = Module::new("VmI64", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let mix = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Mix",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let a = e.declare_local(TypeSig::INT64);
            let b = e.declare_local(TypeSig::INT64);
            let c = e.declare_local(TypeSig::INT64);
            let d = e.declare_local(TypeSig::INT64);
            let ua = e.declare_local(TypeSig::INT32);
            let ub = e.declare_local(TypeSig::INT64);
            // a = (long)x * 1000003 + 7;
            e.ldarg(0)
                .op(OpCode::Conv_I8)
                .ldc_i8(1_000_003)
                .op(OpCode::Mul)
                .ldc_i8(7)
                .op(OpCode::Add)
                .stloc(a);
            // b = a % 97;
            e.ldloc(a).ldc_i8(97).op(OpCode::Rem).stloc(b);
            // c = a & 0xFFFF;
            e.ldloc(a).ldc_i8(0xFFFF).op(OpCode::And).stloc(c);
            // d = (a >> 3) ^ c;   (long value, int shift count)
            e.ldloc(a)
                .ldc_i4(3)
                .op(OpCode::Shr)
                .ldloc(c)
                .op(OpCode::Xor)
                .stloc(d);
            // if (a > 500000) d = d + b; else d = d - b;
            let els = e.label();
            let end = e.label();
            e.ldloc(a).ldc_i8(500_000).op(OpCode::Cgt);
            e.branch(OpCode::Brfalse, els);
            e.ldloc(d).ldloc(b).op(OpCode::Add).stloc(d);
            e.branch(OpCode::Br, end);
            e.mark(els);
            e.ldloc(d).ldloc(b).op(OpCode::Sub).stloc(d);
            e.mark(end);
            // ua = (uint)a;        (conv.u4: long -> int32)
            e.ldloc(a).op(OpCode::Conv_U4).stloc(ua);
            // ub = (ulong)x;       (conv.u8: int -> int64, zero-extended)
            e.ldarg(0).op(OpCode::Conv_U8).stloc(ub);
            // return (int)d + (byte)a + (ushort)b + (ua & 0xFF) + (int)(ub % 13);
            e.ldloc(d).op(OpCode::Conv_I4); // (int)d
            e.ldloc(a).op(OpCode::Conv_U1).op(OpCode::Add); // + (byte)a
            e.ldloc(b).op(OpCode::Conv_U2).op(OpCode::Add); // + (ushort)b
            e.ldloc(ua).ldc_i4(0xFF).op(OpCode::And).op(OpCode::Add); // + (ua & 0xFF)
            e.ldloc(ub)
                .ldc_i8(13)
                .op(OpCode::Rem)
                .op(OpCode::Conv_I4)
                .op(OpCode::Add);
            e.ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            for x in [1, 7, 1000, 123456, -5] {
                e.ldc_i4(x)
                    .emit(Instruction::call(mix.clone()))
                    .emit(Instruction::call(write_line_int.clone()));
            }
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// `Mix` does its 64-bit math and conversions through the VM and produces output
/// identical to the unobfuscated program under dotnet.
#[test]
fn virtualized_i64_runs_the_same_under_dotnet() {
    let reference = i64_module();
    let mut module = i64_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Mix"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Mix was virtualized");

    let expected = run_named(&reference, "VmI64");
    match (run_named(&module, "VmI64"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "virtualized i64 output matches the reference");
            assert_eq!(got.lines().count(), 5, "five result lines");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// How many worker threads hammer the virtualized method, and how many times
/// each recomputes it. Enough overlap that a *shared* (non-thread-local) VM
/// operand stack would be corrupted by concurrent push/pop.
const THREADS: i32 = 8;
const ITERATIONS: i32 = 400;
/// Fixed input so every call must return the identical result.
const SEED: i32 = 1234567;

/// A console app that stresses the VM stack from many threads at once.
///
/// `Busy(int) -> int` runs a 64-iteration arithmetic loop (lots of VM
/// push/pop). `Main` computes `Expected = Busy(SEED)` single-threaded, then
/// starts [`THREADS`] tasks each of which recomputes `Busy(SEED)`
/// [`ITERATIONS`] times and throws if any result differs from `Expected`. A
/// thrown exception propagates out of `Task.Wait`, so a corrupted shared stack
/// makes the process exit non-zero (and the test fail). On success it prints
/// `Expected` once — matched against the unobfuscated reference.
fn concurrency_module() -> Module {
    let mut module = Module::new("VmMt", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    module.add_assembly_ref((
        WellKnownModule::SystemThreadingTasks,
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

    // System.Action (delegate) and System.Threading.Tasks.Task.
    let action_ty = module.corlib_type(("System", "Action")).unwrap();
    let action_sig = TypeSig::class(action_ty.clone());
    let action_ctor = module
        .import_method_on(
            &action_ty,
            ".ctor",
            MethodSig::new_instance(
                TypeSig::VOID,
                vec![TypeSig::OBJECT, TypeSig::Primitive(PrimitiveType::I)],
            ),
        )
        .unwrap();
    let task_ty = module
        .import_type_from("System.Threading.Tasks", ("System.Threading.Tasks", "Task"))
        .unwrap();
    let task_sig = TypeSig::class(task_ty.clone());
    let task_run = module
        .import_method_on(
            &task_ty,
            "Run",
            MethodSig::new_static(task_sig.clone(), vec![action_sig.clone()]),
        )
        .unwrap();
    let task_wait = module
        .import_method_on(
            &task_ty,
            "Wait",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let exception_ty = module.corlib_type(SystemType::Exception).unwrap();
    let exception_ctor = module
        .import_method_on(
            &exception_ty,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object.clone()),
    ));
    let expected_field = program.add_field(Field::public_static(
        "Expected",
        FieldSig { ty: TypeSig::INT32 },
    ));

    // int Busy(int seed): acc = seed; for (i=0;i<64;i++){ acc=acc*31+i; acc^=acc>>3; } return acc;
    let busy = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Busy",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let acc = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let cond = e.label();
            e.ldarg(0).stloc(acc);
            e.ldc_i4(0).stloc(i);
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.ldloc(acc)
                .ldc_i4(31)
                .op(OpCode::Mul)
                .ldloc(i)
                .op(OpCode::Add)
                .stloc(acc); // acc = acc*31 + i
            e.ldloc(acc)
                .ldloc(acc)
                .ldc_i4(3)
                .op(OpCode::Shr)
                .op(OpCode::Xor)
                .stloc(acc); // acc ^= acc >> 3
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i); // i++
            e.mark(cond);
            e.ldloc(i).ldc_i4(64).branch(OpCode::Blt, body);
            e.ldloc(acc).ret();
        })),
    );

    // void Worker(): for (r=0;r<ITERATIONS;r++) if (Busy(SEED) != Expected) throw new Exception();
    let worker = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Worker",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let r = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let cond = e.label();
            let ok = e.label();
            e.ldc_i4(0).stloc(r);
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.ldc_i4(SEED)
                .emit(Instruction::call(busy.clone()))
                .ldsfld(expected_field.clone())
                .branch(OpCode::Beq, ok);
            e.newobj(exception_ctor.clone()).op(OpCode::Throw);
            e.mark(ok);
            e.ldloc(r).ldc_i4(1).op(OpCode::Add).stloc(r);
            e.mark(cond);
            e.ldloc(r).ldc_i4(ITERATIONS).branch(OpCode::Blt, body);
            e.ret();
        })),
    );

    // Main: Expected = Busy(SEED); spawn THREADS Task.Run(Worker); Wait all; print Expected.
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let tasks = e.declare_local(TypeSig::sz_array(task_sig.clone()));
            let i = e.declare_local(TypeSig::INT32);
            // Expected = Busy(SEED);
            e.ldc_i4(SEED)
                .emit(Instruction::call(busy.clone()))
                .stsfld(expected_field.clone());
            // tasks = new Task[THREADS];
            e.ldc_i4(THREADS).newarr(task_ty.clone()).stloc(tasks);
            // for (i=0;i<THREADS;i++) tasks[i] = Task.Run(new Action(Worker));
            let spawn = e.label();
            let spawn_done = e.label();
            e.ldc_i4(0).stloc(i);
            e.branch(OpCode::Br, spawn_done);
            e.mark(spawn);
            e.ldloc(tasks).ldloc(i);
            e.ldnull()
                .ldftn(worker.clone())
                .newobj(action_ctor.clone())
                .emit(Instruction::call(task_run.clone()));
            e.stelem_ref();
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.mark(spawn_done);
            e.ldloc(i).ldc_i4(THREADS).branch(OpCode::Blt, spawn);
            // for (i=0;i<THREADS;i++) tasks[i].Wait();
            let join = e.label();
            let join_done = e.label();
            e.ldc_i4(0).stloc(i);
            e.branch(OpCode::Br, join_done);
            e.mark(join);
            e.ldloc(tasks)
                .ldloc(i)
                .op(OpCode::Ldelem_Ref)
                .callvirt(task_wait.clone());
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.mark(join_done);
            e.ldloc(i).ldc_i4(THREADS).branch(OpCode::Blt, join);
            // Console.WriteLine(Expected);
            e.ldsfld(expected_field.clone())
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// `Busy` virtualized and hammered from many threads returns the same result on
/// every call: the per-thread (`[ThreadStatic]`) VM stack is not corrupted by
/// concurrent `Run` calls. (A shared static stack made the workers throw.)
#[test]
fn virtualized_method_is_thread_safe_under_dotnet() {
    let reference = concurrency_module();
    let mut module = concurrency_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Busy"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Busy was virtualized");

    // No thrown exception escaped a worker (the process exited 0) and the single
    // printed value matches the unobfuscated reference.
    let expected = run_named(&reference, "VmMt");
    match (run_named(&module, "VmMt"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "virtualized output matches the reference");
            assert_eq!(got.lines().count(), 1, "exactly one result line");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app whose virtualized static `Mutate(int)` writes an instance field
/// (`stfld`) on an object it constructs, then reads it back. Exercises the VM's
/// `stfld` handler end to end.
///
/// `Mutate(a)`: `Box b = new Box(0); b.V = a + 7; return b.V;` → `a + 7`.
/// `Main` prints `Mutate(5)` then `Mutate(10)` → "12\n17\n".
fn stfld_module() -> Module {
    let mut module = Module::new("Stfld", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    // class Box { public int V; Box(int v){ base(); V = v; } }
    let boxt = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Box",
        Some(object.clone()),
    ));
    let v_field = boxt.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let box_ctor = boxt.add_method(Method::new_ctor(vec![TypeSig::INT32]).with_body(
        Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor.clone()));
            e.ldarg(0).ldarg(1).stfld(v_field.clone());
            e.ret();
        }),
    ));

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // static int Mutate(int a){ Box b = new Box(0); b.V = a + 7; return b.V; }
    let mutate = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Mutate",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let b = e.declare_local(TypeSig::class(TypeDefOrRef::TypeDef(boxt.clone())));
            e.ldc_i4(0).newobj(box_ctor.clone()).stloc(b);
            e.ldloc(b)
                .ldarg(0)
                .ldc_i4(7)
                .op(OpCode::Add)
                .stfld(v_field.clone());
            e.ldloc(b).ldfld(v_field.clone()).ret();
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
                .emit(Instruction::call(mutate.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldc_i4(10)
                .emit(Instruction::call(mutate.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn virtualized_stfld_runs_the_same_under_dotnet() {
    let reference = stfld_module();
    let mut module = stfld_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Mutate"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    // The virtualized method writes and reads an instance field via the VM.
    let expected = run_named(&reference, "Stfld");
    match (run_named(&module, "Stfld"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "12\n17\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app exercising the widened VM signature gate in one build:
/// - `static long LMul(long a, long b)` → `a*b - 1` (64-bit params + return),
/// - instance `Counter.AddTo(int x)` → `this.Base + x` (reference `this`, read
///   via `ldfld`), and
/// - `static string Pick(string a, string b, int which)` → `which==0 ? a : b`
///   (reference params *and* a reference return needing a `castclass`).
///
/// All three are virtualized. `Main` prints LMul(7,6), LMul(-3,10),
/// `new Counter(10).AddTo(5)`, `new Counter(100).AddTo(7)`, Pick("x","y",0),
/// Pick("x","y",1) → "41\n-31\n15\n107\nx\ny\n".
fn abi_module() -> Module {
    let mut module = Module::new("Abi", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let wl_long = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT64]),
        )
        .unwrap();
    let wl_str = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    // class Counter { public int Base; Counter(int b){ base(); Base = b; }
    //                 public int AddTo(int x) => Base + x; }
    let counter = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Counter",
        Some(object.clone()),
    ));
    let base_field = counter.add_field(Field::new(
        FieldFlags::Public,
        "Base",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let counter_ctor = counter.add_method(Method::new_ctor(vec![TypeSig::INT32]).with_body(
        Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor.clone()));
            e.ldarg(0).ldarg(1).stfld(base_field.clone());
            e.ret();
        }),
    ));
    let add_to = counter.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "AddTo",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldfld(base_field.clone());
            e.ldarg(1).op(OpCode::Add).ret();
        })),
    );

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // static long LMul(long a, long b) => a * b - 1;
    let lmul = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "LMul",
            MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64, TypeSig::INT64]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Mul);
            e.ldc_i8(1).op(OpCode::Sub).ret();
        })),
    );
    // static string Pick(string a, string b, int which) => which == 0 ? a : b;
    let pick = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Pick",
            MethodSig::new_static(
                TypeSig::STRING,
                vec![TypeSig::STRING, TypeSig::STRING, TypeSig::INT32],
            ),
        )
        .with_body(Emitter::build(|e| {
            let elseb = e.label();
            e.ldarg(2).branch(OpCode::Brtrue, elseb); // which != 0 → b
            e.ldarg(0).ret();
            e.mark(elseb);
            e.ldarg(1).ret();
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i8(7)
                .ldc_i8(6)
                .emit(Instruction::call(lmul.clone()))
                .emit(Instruction::call(wl_long.clone()));
            e.ldc_i8(-3)
                .ldc_i8(10)
                .emit(Instruction::call(lmul.clone()))
                .emit(Instruction::call(wl_long.clone()));
            e.ldc_i4(10)
                .newobj(counter_ctor.clone())
                .ldc_i4(5)
                .callvirt(add_to.clone())
                .emit(Instruction::call(wl_int.clone()));
            e.ldc_i4(100)
                .newobj(counter_ctor.clone())
                .ldc_i4(7)
                .callvirt(add_to.clone())
                .emit(Instruction::call(wl_int.clone()));
            e.ldstr("x")
                .ldstr("y")
                .ldc_i4(0)
                .emit(Instruction::call(pick.clone()))
                .emit(Instruction::call(wl_str.clone()));
            e.ldstr("x")
                .ldstr("y")
                .ldc_i4(1)
                .emit(Instruction::call(pick.clone()))
                .emit(Instruction::call(wl_str.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn virtualized_wide_signatures_run_the_same_under_dotnet() {
    let reference = abi_module();
    let mut module = abi_module();
    Obfuscator::new()
        .add_protection_for(
            Vm::new(),
            Scope::matching(|m| matches!(m.get().name.as_str(), "LMul" | "AddTo" | "Pick")),
        )
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    let expected = run_named(&reference, "Abi");
    match (run_named(&module, "Abi"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "41\n-31\n15\n107\nx\ny\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app exercising floating point end to end: `double` and `float`
/// arithmetic, `int`↔float conversions, float literals, and an **ordered**
/// `bge` (whose NaN case distinguishes ordered from unordered). All six methods
/// are virtualized; the output must match the reference bit-for-bit.
///
/// - `Davg(a,b) = (a+b)/2.0` (double add/div + ldc.r8)
/// - `Fcombine(a,b) = a*b - a` (float mul/sub, Single boxing)
/// - `Trunc(x) = (int)x` (conv.i4 from double)
/// - `Widen(n) = (double)n / 4.0` (conv.r8 from int)
/// - `Ge(a,b) = a>=b ? 7 : 3` (ordered bge on doubles)
/// - `GeNaN() = (0.0/0.0)>=1.0 ? 7 : 3` → 3 (ordered: NaN compares false)
fn float_module() -> Module {
    fn r8(v: f64) -> Instruction {
        Instruction::new(OpCode::Ldc_R8, Operand::Float64(v))
    }
    fn r4(v: f32) -> Instruction {
        Instruction::new(OpCode::Ldc_R4, Operand::Float32(v))
    }

    let mut module = Module::new("Float", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let wl_double = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::FLOAT64]),
        )
        .unwrap();
    let wl_float = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::FLOAT32]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let m = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        program.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
                name,
                MethodSig::new_static(ret, params),
            )
            .with_body(body),
        )
    };

    let davg = m(
        "Davg",
        TypeSig::FLOAT64,
        vec![TypeSig::FLOAT64, TypeSig::FLOAT64],
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add);
            e.emit(r8(2.0)).op(OpCode::Div).ret();
        }),
    );
    let fcombine = m(
        "Fcombine",
        TypeSig::FLOAT32,
        vec![TypeSig::FLOAT32, TypeSig::FLOAT32],
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Mul);
            e.ldarg(0).op(OpCode::Sub).ret();
        }),
    );
    let trunc = m(
        "Trunc",
        TypeSig::INT32,
        vec![TypeSig::FLOAT64],
        Emitter::build(|e| {
            e.ldarg(0).op(OpCode::Conv_I4).ret();
        }),
    );
    let widen = m(
        "Widen",
        TypeSig::FLOAT64,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(0).op(OpCode::Conv_R8);
            e.emit(r8(4.0)).op(OpCode::Div).ret();
        }),
    );
    let ge = m(
        "Ge",
        TypeSig::INT32,
        vec![TypeSig::FLOAT64, TypeSig::FLOAT64],
        Emitter::build(|e| {
            let yes = e.label();
            e.ldarg(0).ldarg(1).branch(OpCode::Bge, yes);
            e.ldc_i4(3).ret();
            e.mark(yes);
            e.ldc_i4(7).ret();
        }),
    );
    let ge_nan = m(
        "GeNaN",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            let yes = e.label();
            e.emit(r8(0.0)).emit(r8(0.0)).op(OpCode::Div); // NaN
            e.emit(r8(1.0)).branch(OpCode::Bge, yes);
            e.ldc_i4(3).ret();
            e.mark(yes);
            e.ldc_i4(7).ret();
        }),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let call_d = |e: &mut Emitter, a: f64, b: f64| {
                e.emit(r8(a))
                    .emit(r8(b))
                    .emit(Instruction::call(davg.clone()))
                    .emit(Instruction::call(wl_double.clone()));
            };
            call_d(e, 3.0, 4.0);
            call_d(e, -1.0, 2.0);
            e.emit(r4(2.5))
                .emit(r4(4.0))
                .emit(Instruction::call(fcombine.clone()))
                .emit(Instruction::call(wl_float.clone()));
            e.emit(r8(9.7))
                .emit(Instruction::call(trunc.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.emit(r8(-2.3))
                .emit(Instruction::call(trunc.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.ldc_i4(10)
                .emit(Instruction::call(widen.clone()))
                .emit(Instruction::call(wl_double.clone()));
            let call_ge = |e: &mut Emitter, a: f64, b: f64| {
                e.emit(r8(a))
                    .emit(r8(b))
                    .emit(Instruction::call(ge.clone()))
                    .emit(Instruction::call(wl_int.clone()));
            };
            call_ge(e, 3.0, 2.0);
            call_ge(e, 2.0, 3.0);
            e.emit(Instruction::call(ge_nan.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn virtualized_floats_run_the_same_under_dotnet() {
    let reference = float_module();
    let mut module = float_module();
    Obfuscator::new()
        .add_protection_for(
            Vm::new(),
            Scope::matching(|m| {
                matches!(
                    m.get().name.as_str(),
                    "Davg" | "Fcombine" | "Trunc" | "Widen" | "Ge" | "GeNaN"
                )
            }),
        )
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    let expected = run_named(&reference, "Float");
    match (run_named(&module, "Float"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "virtualized float output matches the reference");
            assert_eq!(got.lines().count(), 9, "nine result lines");
            // The ordered `bge` NaN case must be 3 (unordered would give 7).
            assert_eq!(got.lines().last(), Some("3"), "GeNaN ordered bge");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app exercising reference operands in branches and comparisons —
/// the `x == null` / `x != null` / reference-identity idioms that compile to
/// `ceq`/`cgt.un`/`bne.un` and `brtrue`/`brfalse` applied to object references,
/// not integers. Unboxing a reference as `int` throws, so these must take the
/// VM's reference path.
///
/// All methods are `static int(string…)`, so all are virtualized. Each returns
/// 0/1; `Main` prints the twelve results.
fn ref_ops_module() -> Module {
    let mut module = Module::new("VmRef", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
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
    let m = |name: &str, params: Vec<TypeSig>, body: MethodBody| {
        program.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
                name,
                MethodSig::new_static(TypeSig::INT32, params),
            )
            .with_body(body),
        )
    };

    // int IsNull(string s) => (s == null) ? 1 : 0;   (ldarg; ldnull; ceq)
    let is_null = m(
        "IsNull",
        vec![TypeSig::STRING],
        Emitter::build(|e| {
            e.ldarg(0).ldnull().op(OpCode::Ceq).ret();
        }),
    );
    // int NotNull(string s) => (s != null) ? 1 : 0;  (ldarg; ldnull; cgt.un)
    let not_null = m(
        "NotNull",
        vec![TypeSig::STRING],
        Emitter::build(|e| {
            e.ldarg(0).ldnull().op(OpCode::Cgt_Un).ret();
        }),
    );
    // int BrFalseNull(string s) { if (s) return 1; return 0; }  (brfalse on a ref)
    let brfalse_null = m(
        "BrFalseNull",
        vec![TypeSig::STRING],
        Emitter::build(|e| {
            let falsy = e.label();
            e.ldarg(0).branch(OpCode::Brfalse, falsy);
            e.ldc_i4(1).ret();
            e.mark(falsy);
            e.ldc_i4(0).ret();
        }),
    );
    // int BrTrueNull(string s) { if (s) return 1; return 0; }  (brtrue on a ref)
    let brtrue_null = m(
        "BrTrueNull",
        vec![TypeSig::STRING],
        Emitter::build(|e| {
            let truthy = e.label();
            e.ldarg(0).branch(OpCode::Brtrue, truthy);
            e.ldc_i4(0).ret();
            e.mark(truthy);
            e.ldc_i4(1).ret();
        }),
    );
    // int SameRef(string a, string b) => ReferenceEquals(a, b) ? 1 : 0; (ceq)
    let same_ref = m(
        "SameRef",
        vec![TypeSig::STRING, TypeSig::STRING],
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Ceq).ret();
        }),
    );
    // int NeRef(string a, string b) { if (a != b) return 1; return 0; } (bne.un)
    let ne_ref = m(
        "NeRef",
        vec![TypeSig::STRING, TypeSig::STRING],
        Emitter::build(|e| {
            let ne = e.label();
            e.ldarg(0).ldarg(1).branch(OpCode::Bne_Un, ne);
            e.ldc_i4(0).ret();
            e.mark(ne);
            e.ldc_i4(1).ret();
        }),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let call1 = |e: &mut Emitter, f: &Entry<Method>, null: bool| {
                if null {
                    e.ldnull();
                } else {
                    e.ldstr("x");
                }
                e.emit(Instruction::call(f.clone()))
                    .emit(Instruction::call(wl_int.clone()));
            };
            for f in [&is_null, &not_null, &brfalse_null, &brtrue_null] {
                call1(e, f, true);
                call1(e, f, false);
            }
            // SameRef / NeRef with identical (interned) and distinct literals.
            let call2 = |e: &mut Emitter, f: &Entry<Method>, a: &str, b: &str| {
                e.ldstr(a)
                    .ldstr(b)
                    .emit(Instruction::call(f.clone()))
                    .emit(Instruction::call(wl_int.clone()));
            };
            call2(e, &same_ref, "x", "x");
            call2(e, &same_ref, "x", "y");
            call2(e, &ne_ref, "x", "x");
            call2(e, &ne_ref, "x", "y");
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Reference operands (`== null`, `!= null`, reference identity) through the VM
/// produce output identical to the unobfuscated program, rather than crashing
/// when the interpreter tries to unbox a reference as `int`.
#[test]
fn virtualized_reference_operands_run_the_same_under_dotnet() {
    let reference = ref_ops_module();
    let mut module = ref_ops_module();
    Obfuscator::new()
        .add_protection_for(
            Vm::new(),
            Scope::matching(|m| {
                matches!(
                    m.get().name.as_str(),
                    "IsNull" | "NotNull" | "BrFalseNull" | "BrTrueNull" | "SameRef" | "NeRef"
                )
            }),
        )
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    let expected = run_named(&reference, "VmRef");
    match (run_named(&module, "VmRef"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "virtualized reference-operand output matches");
            // IsNull(null)=1, IsNull(x)=0, NotNull(null)=0, NotNull(x)=1,
            // BrFalse(null)=0, BrFalse(x)=1, BrTrue(null)=0, BrTrue(x)=1,
            // Same(x,x)=1, Same(x,y)=0, Ne(x,x)=0, Ne(x,y)=1.
            assert_eq!(got, "1\n0\n0\n1\n0\n1\n0\n1\n1\n0\n0\n1\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A module with an eligible-looking method inside a *generic* type alongside a
/// normal eligible method. The generic-type method's member tokens name the open
/// generic type, which the VM's `.cctor` cannot `ldtoken`/resolve — virtualizing
/// it would break the shared interpreter and so every virtualized method,
/// including the normal one.
fn generic_type_module() -> Module {
    let mut module = Module::new("VmGen", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();

    // class Holder<T> { public int N; public int Read() => this.N; }
    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Holder",
        Some(object.clone()),
    ));
    holder.add_generic_param(GenericParam::new(0, "T"));
    let n_field = holder.add_field(Field::new(
        FieldFlags::Public,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    holder.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Read",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldfld(n_field.clone()).ret();
        })),
    );

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // static int Normal(int x) => x + 100;
    let normal = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Normal",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(100).op(OpCode::Add).ret();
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
                .emit(Instruction::call(normal.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Methods in a generic type are left unvirtualized (their tokens name the open
/// type, which the interpreter cannot resolve), while a normal method is still
/// virtualized and the program runs correctly.
#[test]
fn generic_type_methods_are_not_virtualized() {
    let reference = generic_type_module();
    let mut module = generic_type_module();
    Obfuscator::new()
        .add_protection(Vm::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Normal was virtualized");

    // Holder<T>.Read keeps its original body (still has the ldfld).
    let read = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Read")
        .unwrap();
    assert!(
        read.get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ldfld),
        "Read in a generic type is left unvirtualized"
    );

    let expected = run_named(&reference, "VmGen");
    match (run_named(&module, "VmGen"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "105\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app with a virtual method overridden in a derived class that calls
/// `base.M()`. The base call is a non-virtual `call` to a virtual method, which
/// the interpreter's virtual `MethodBase.Invoke` cannot reproduce — it would
/// re-enter the override and recurse forever.
///
/// `Base.Who() => 1`; `Derived.Who() => base.Who() + 10` → 11.
fn base_call_module() -> Module {
    let mut module = Module::new("VmBase", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    // class Base { public Base(){base();} public virtual int Who() => 1; }
    let base_t = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Base",
        Some(object.clone()),
    ));
    let base_ctor = base_t.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0)
                .emit(Instruction::call(object_ctor.clone()))
                .ret();
        })),
    );
    let base_who = base_t.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::Virtual
                | MethodFlags::NewSlot,
            "Who",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1).ret();
        })),
    );

    // class Derived : Base { public Derived(){base();} public override int Who() => base.Who() + 10; }
    let derived_t = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Derived",
        Some(TypeDefOrRef::TypeDef(base_t.clone())),
    ));
    let derived_ctor = derived_t.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(base_ctor.clone())).ret();
        })),
    );
    let derived_who = derived_t.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::Virtual,
            "Who",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            // base.Who() + 10  — a non-virtual `call` to the virtual Base.Who.
            e.ldarg(0)
                .emit(Instruction::call(base_who.clone()))
                .ldc_i4(10)
                .op(OpCode::Add)
                .ret();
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
            e.newobj(derived_ctor.clone())
                .callvirt(derived_who.clone())
                .emit(Instruction::call(wl_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A `base.M()` call (non-virtual `call` to a virtual method) is left
/// unvirtualized rather than turned into a virtual call that recurses forever;
/// the program still prints the right answer.
#[test]
fn base_call_is_not_virtualized() {
    let reference = base_call_module();
    let mut module = base_call_module();
    Obfuscator::new()
        .add_protection(Vm::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "some method was virtualized");

    // Derived.Who keeps its body (the base call is still there).
    let who = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "Derived")
        .unwrap()
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "Who")
        .unwrap()
        .clone();
    assert!(
        who.get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Call),
        "Derived.Who with a base call is left unvirtualized"
    );

    let expected = run_named(&reference, "VmBase");
    match (run_named(&module, "VmBase"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "11\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A module whose eligible method reads a `byte` static field. Reflection
/// returns the field value boxed as `Byte`, but the VM only unboxes `Int32`, so
/// virtualizing it would throw. The method must be left unvirtualized while a
/// normal method is still virtualized and the program runs.
///
/// `Read() => Flag + 1` with `Flag = 7` → 8.
fn narrow_field_module() -> Module {
    let mut module = Module::new("VmNarrow", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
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
    let flag = program.add_field(Field::public_static("Flag", FieldSig { ty: TypeSig::BYTE }));
    // int Read() => Flag + 1;  (ldsfld of a byte field)
    let read = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Read",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldsfld(flag.clone()).ldc_i4(1).op(OpCode::Add).ret();
        })),
    );
    // int Normal(int x) => x * 3;  (a plain method that should virtualize)
    let normal = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Normal",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(3).op(OpCode::Mul).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(7).stsfld(flag.clone());
            e.emit(Instruction::call(read.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.ldc_i4(4)
                .emit(Instruction::call(normal.clone()))
                .emit(Instruction::call(wl_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A method touching a narrow (`byte`) field is left unvirtualized (reflection
/// would hand back a boxed `Byte` the VM can't unbox as `Int32`), while a normal
/// method is virtualized and the program prints the correct results.
#[test]
fn narrow_field_access_is_not_virtualized() {
    let reference = narrow_field_module();
    let mut module = narrow_field_module();
    Obfuscator::new()
        .add_protection(Vm::new())
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Normal was virtualized");

    let read = module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Read")
        .unwrap();
    assert!(
        read.get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ldsfld),
        "Read keeps its byte-field access (not virtualized)"
    );

    let expected = run_named(&reference, "VmNarrow");
    match (run_named(&module, "VmNarrow"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "8\n12\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app where a virtualized method calls a (native) method that throws,
/// and `Main` catches the *specific* exception type in a long loop. This tests
/// two coupled fixes:
///  * the exception must reach `Main` as its own type, not wrapped in a
///    `TargetInvocationException` (reflection's default) — else the typed
///    `catch` misses it and the process dies;
///  * `Sp` must be restored on the exceptional path — else each caught throw
///    leaks the virtualized frame's operands and the shared stack eventually
///    overflows.
///
/// `Main` loops 2000 times; each iteration calls `Caller()` (which throws via
/// `Boom`) inside `try/catch (InvalidOperationException)` and counts the catch.
/// It prints the count (2000) at the end.
fn throwing_call_module() -> Module {
    let mut module = Module::new("VmThrow", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let ioe = module
        .corlib_type(("System", "InvalidOperationException"))
        .unwrap();
    let ioe_ctor = module
        .import_method_on(
            &ioe,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    // int Boom() => throw new InvalidOperationException();  (has `throw`, so it
    // is not virtualized and stays native).
    let boom = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Boom",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.newobj(ioe_ctor.clone()).op(OpCode::Throw);
        })),
    );
    // int Caller() => 1 + Boom();  (virtualized; the throw propagates out of the
    // VM through a live operand on the stack).
    let caller = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Caller",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1)
                .emit(Instruction::call(boom.clone()))
                .op(OpCode::Add)
                .ret();
        })),
    );

    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            let count = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let cond = e.label();
            e.ldc_i4(0).stloc(count);
            e.ldc_i4(0).stloc(i);
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.try_catch(
                ioe.clone(),
                |e| {
                    e.emit(Instruction::call(caller.clone())).op(OpCode::Pop);
                },
                |e| {
                    // exception is on the stack at handler entry.
                    e.op(OpCode::Pop);
                    e.ldloc(count).ldc_i4(1).op(OpCode::Add).stloc(count);
                },
            );
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.mark(cond);
            e.ldloc(i).ldc_i4(2000).branch(OpCode::Blt, body);
            e.ldloc(count).emit(Instruction::call(wl_int.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A throw crossing the VM reaches the caller as its own type (not
/// `TargetInvocationException`) and `Sp` is restored each time, so 2000 caught
/// throws neither miss the typed catch nor overflow the shared stack.
#[test]
fn exception_through_vm_is_unwrapped_and_restores_sp() {
    let reference = throwing_call_module();
    let mut module = throwing_call_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Caller"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Caller was virtualized");

    let expected = run_named(&reference, "VmThrow");
    match (run_named(&module, "VmThrow"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "2000\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app whose virtualized method reads a `.locals init` local before
/// assigning it (legal IL; the slot is guaranteed zero). It also branches, so
/// the zero-init prologue must shift branch targets correctly.
///
/// `Uninit(x)`: `int acc; if (x > 100) acc = acc + 1; return acc + x;`
///   - 5   → acc 0            → 5
///   - 200 → acc 0+1 = 1      → 201
fn uninit_local_module() -> Module {
    let mut module = Module::new("VmInit", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let wl_int = module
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
    let uninit = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Uninit",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let acc = e.declare_local(TypeSig::INT32); // never explicitly set to 0
            let skip = e.label();
            e.ldarg(0).ldc_i4(100).op(OpCode::Cgt);
            e.branch(OpCode::Brfalse, skip);
            e.ldloc(acc).ldc_i4(1).op(OpCode::Add).stloc(acc);
            e.mark(skip);
            e.ldloc(acc).ldarg(0).op(OpCode::Add).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            for x in [5, 200] {
                e.ldc_i4(x)
                    .emit(Instruction::call(uninit.clone()))
                    .emit(Instruction::call(wl_int.clone()));
            }
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// A virtualized method reading an uninitialized (`.locals init`) local gets a
/// typed zero, not a null the VM can't unbox, and its branch targets stay
/// correct after the zero-init prologue is prepended.
#[test]
fn uninitialized_local_is_typed_zero() {
    let reference = uninit_local_module();
    let mut module = uninit_local_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Uninit"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Uninit was virtualized");

    let expected = run_named(&reference, "VmInit");
    match (run_named(&module, "VmInit"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want);
            assert_eq!(got, "5\n201\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}

/// A console app whose `Down(int n) -> int` recurses once per value of `n`,
/// keeping `n` on the evaluation stack across the call; `Main` prints
/// `Down(1500)` → 1125750.
fn deep_recursion_module() -> Module {
    let mut module = Module::new("Deep", ModuleKind::Console, TargetRuntime::NetCore(9));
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
    let down = program.add_method(Method::public_static(
        "Down",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    ));
    down.get_mut().body = Some(Emitter::build(|e| {
        let recurse = e.label();
        e.ldarg(0).branch(OpCode::Brtrue, recurse);
        e.ldc_i4(0).ret();
        e.mark(recurse);
        e.ldarg(0); // n stays on the stack across the call
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).call(down.clone());
        e.op(OpCode::Add).ret();
    }));
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1500)
                    .call(down.clone())
                    .call(write_line_int.clone())
                    .ret();
            }),
        ),
    );
    module.entry_point = Some(main);
    module
}

#[test]
fn deep_recursion_does_not_exhaust_the_operand_stack() {
    let mut module = deep_recursion_module();
    Obfuscator::new()
        .add_protection_for(Vm::new(), Scope::named("Down"))
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module));

    let Some(out) = run_named(&module, "Deep") else {
        eprintln!("skipping: dotnet not available");
        return;
    };
    assert_eq!(out.trim(), "1125750");
}

/// A method that calls an external BCL method taking a narrow type (`char`)
/// through the VM's reflection call path. Narrow/unsigned integers, enums and
/// structs cross the reflection boundary boxed as themselves, but the VM only
/// ever boxes an int-family stack value as `Int32`; reflection does not coerce
/// `Int32` to `Char`, so such a call must be left unvirtualized rather than
/// throw `ArgumentException` at run time. A companion `Compute` is a normal
/// virtualizable method, so the shared interpreter is still emitted.
fn narrow_call_module() -> Module {
    let mut module = Module::new(
        "VmNarrowCall",
        ModuleKind::Console,
        TargetRuntime::NetCore(9),
    );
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
    let write_char = module
        .import_method_on(
            &console,
            "Write",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::Primitive(PrimitiveType::Char)]),
        )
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

    // static void Emit() => Console.Write('A');   (a narrow `char` argument)
    let emit = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Emit",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4('A' as i32)
                .emit(Instruction::call(write_char.clone()))
                .ret();
        })),
    );
    // static int Compute(int a, int b) => a + b;   (plainly virtualizable)
    let compute = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Compute",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    // static void Main(string[]) { Emit(); Console.WriteLine(Compute(2, 3)); }
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(Emitter::build(move |e| {
            e.emit(Instruction::call(emit.clone()));
            e.ldc_i4(2)
                .ldc_i4(3)
                .emit(Instruction::call(compute.clone()))
                .emit(Instruction::call(write_line_int.clone()))
                .ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// The opcodes of a named method's body, for a before/after comparison.
fn method_opcodes(module: &Module, name: &str) -> Vec<OpCode> {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == name)
        .and_then(|m| {
            m.get()
                .body
                .as_ref()
                .map(|b| b.instructions.iter().map(|i| i.opcode).collect())
        })
        .unwrap_or_default()
}

/// Verifies the narrow-type reflection call path: a method calling a BCL method
/// with a narrow (`char`) parameter is left unvirtualized while `Compute` is
/// virtualized, and the protected program runs identically under dotnet.
#[test]
fn narrow_type_reflection_call_runs_the_same_under_dotnet() {
    let reference = narrow_call_module();
    let mut module = narrow_call_module();
    Obfuscator::new()
        .add_protection_for(
            Vm::new(),
            Scope::matching(|m| matches!(m.get().name.as_str(), "Emit" | "Compute")),
        )
        .obfuscate(&mut module)
        .unwrap();
    assert!(calls_haovm(&module), "Compute was virtualized");

    // Compute is virtualized (its body changed); Emit, with the narrow `char`
    // call, is left exactly as it was.
    assert_ne!(
        method_opcodes(&module, "Compute"),
        method_opcodes(&reference, "Compute"),
        "Compute is virtualized"
    );
    assert_eq!(
        method_opcodes(&module, "Emit"),
        method_opcodes(&reference, "Emit"),
        "the narrow-type call keeps Emit unvirtualized"
    );

    let expected = run_named(&reference, "VmNarrowCall");
    match (run_named(&module, "VmNarrowCall"), expected) {
        (Some(got), Some(want)) => {
            assert_eq!(got, want, "virtualized output matches the original");
            assert_eq!(got, "A5\n");
        }
        _ => eprintln!("skipping run: dotnet not installed"),
    }
}
