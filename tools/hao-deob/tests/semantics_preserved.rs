//! The generic cleanup runs on every module, protected or not, so it must never
//! change what a clean program does. Each test hand-builds a small console
//! program whose IL tempts one of the cleanup passes into an unsound rewrite,
//! deobfuscates it, and checks the rewrite did not happen — and, when `dotnet`
//! is installed, that the program prints the same before and after.

use std::process::Command;

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::{
    EnvironmentMethod, MemoryStreamMethod, StreamMethod, SystemType, WellKnownMethod,
};
use hao::prelude::*;

/// A console module with `Console.WriteLine(int)` imported.
struct Program {
    module: Module,
    write_line: MemberToken,
    class: Entry<TypeDef>,
}

impl Program {
    fn new(name: &str) -> Self {
        let mut module = Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9));
        module.add_assembly_ref((
            WellKnownModule::SystemConsole,
            Version {
                major: 9,
                ..Default::default()
            },
        ));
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
        let class = module.add_static_class(name, "Program").unwrap();
        Self {
            module,
            write_line,
            class,
        }
    }

    fn add_static(&self, name: &str, sig: MethodSig, body: MethodBody) -> Entry<Method> {
        self.class
            .add_method(Method::public_static(name, sig).with_body(body))
    }

    fn finish(mut self, main: MethodBody) -> Module {
        let main = self.add_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]), main);
        self.module.entry_point = Some(main);
        self.module
    }
}

/// Runs `bytes` under `dotnet` as `<name>.dll`; `None` when dotnet is missing.
fn run(name: &str, bytes: &[u8]) -> Option<String> {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("semantics")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.runtimeconfig.json")),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let dll = dir.join(format!("{name}.dll"));
    std::fs::write(&dll, bytes).unwrap();
    match Command::new("dotnet").arg(&dll).output() {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => panic!("dotnet failed: {}", String::from_utf8_lossy(&o.stderr)),
        Err(_) => None,
    }
}

/// Deobfuscates `build()`, asserts the output still behaves like the input
/// under `dotnet` (when installed), and returns the reloaded result for
/// structural checks.
fn deobfuscate_and_compare(name: &str, build: impl Fn() -> Module) -> Module {
    let before = build().write().unwrap();
    let after = hao_deob::deobfuscate(build()).unwrap().write().unwrap();
    match run(name, &before) {
        Some(expected) => {
            let actual = run(name, &after).unwrap();
            assert_eq!(expected, actual, "deobfuscation changed what {name} prints");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
    Module::from_bytes(&after).unwrap()
}

/// Like [`deobfuscate_and_compare`], for one engine pass run on its own
/// (passes a module's detected protector would run, but the protector-agnostic
/// cleanup doesn't).
fn transform_and_compare(
    name: &str,
    build: impl Fn() -> Module,
    pass: impl Fn(&mut Module),
) -> Module {
    let before = build().write().unwrap();
    let mut module = build();
    pass(&mut module);
    let after = module.write().unwrap();
    match run(name, &before) {
        Some(expected) => {
            let actual = run(name, &after).unwrap();
            assert_eq!(expected, actual, "{name}: the pass changed what it prints");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
    Module::from_bytes(&after).unwrap()
}

/// Proxy inlining, run on its own.
fn inline_proxies(module: &mut Module) {
    hao_deob::engine::proxies::inline_forwarders(module);
}

/// The names of the methods `method` calls, in order.
fn callees(module: &Module, class: &str, method: &str) -> Vec<String> {
    let method = module.find_method(class, method).unwrap();
    let method = method.get();
    method
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt))
        .filter_map(|i| match &i.operand {
            Operand::Token(t) => Some(t.name()),
            _ => None,
        })
        .collect()
}

/// `static int F() { Console.WriteLine(99); return 7; }` returns a constant,
/// but replacing `F()` with `7` would drop the line it prints.
fn effectful_call() -> Module {
    let program = Program::new("Effect");
    let write_line = program.write_line.clone();
    let f = program.add_static(
        "F",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldc_i4(99);
            e.call(&write_line);
            e.ldc_i4(7);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(|e| {
        e.call(f.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn keeps_a_call_with_an_effect() {
    let clean = deobfuscate_and_compare("Effect", effectful_call);
    assert_eq!(
        callees(&clean, "Effect.Program", "Main"),
        ["F", "WriteLine"],
        "F() prints, so it must not be replaced by its result"
    );
}

/// `static int Cpus() => Environment.ProcessorCount;` depends on the machine
/// it runs on: folding it would freeze one machine's answer into the output.
fn environment_reader() -> Module {
    let mut program = Program::new("Env");
    let cpus = program
        .module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let reader = program.add_static(
        "Cpus",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.call(&cpus);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(|e| {
        e.call(reader.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn keeps_an_environment_reader() {
    let clean = deobfuscate_and_compare("Env", environment_reader);
    assert_eq!(
        callees(&clean, "Env.Program", "Main"),
        ["Cpus", "WriteLine"],
        "Environment.ProcessorCount must not be folded to the host default"
    );
}

#[test]
fn string_decryption_keeps_effects_and_environment_readers() {
    // The decrypter resolver runs any static call with known arguments against
    // the initialized statics; it must refuse the same calls the inliner does.
    for (build, class) in [
        (effectful_call as fn() -> Module, "Effect.Program"),
        (environment_reader, "Env.Program"),
    ] {
        let module = build();
        assert_eq!(hao_deob::engine::constants::decrypt(&module), 0);
        assert_eq!(callees(&module, class, "Main").len(), 2, "{class}");
    }
}

/// Main prints each of `checks()` in turn.
fn print_each(program: Program, checks: &[Entry<Method>]) -> Module {
    let write_line = program.write_line.clone();
    let checks = checks.to_vec();
    program.finish(Emitter::build(move |e| {
        for check in &checks {
            e.call(check.clone());
            e.call(&write_line);
        }
        e.ret();
    }))
}

/// `static int Check(int flag) { var b = new byte[1]; if (flag != 0) b[0] = 1;
/// return b[0] == 1 ? 1 : 0; }`, printed for flag 0 and 5: the store happens
/// on one path only, so `b[0]` is not known after the join.
fn array_written_on_one_path() -> Module {
    let mut program = Program::new("ArrayJoin");
    let byte = program.module.corlib_type(SystemType::Byte).unwrap();
    let check = program.add_static(
        "Check",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let b = e.declare_local(TypeSig::sz_array(TypeSig::BYTE));
            let join = e.label();
            let one = e.label();
            e.ldc_i4(1);
            e.newarr(byte.clone());
            e.stloc(b);
            e.ldarg(0);
            e.branch(OpCode::Brfalse, join);
            e.ldloc(b);
            e.ldc_i4(0);
            e.ldc_i4(1);
            e.op(OpCode::Stelem_I1);
            e.mark(join);
            e.ldloc(b);
            e.ldc_i4(0);
            e.op(OpCode::Ldelem_U1);
            e.ldc_i4(1);
            e.branch(OpCode::Beq, one);
            e.ldc_i4(0);
            e.ret();
            e.mark(one);
            e.ldc_i4(1);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for flag in [0, 5] {
            e.ldc_i4(flag);
            e.call(check.clone());
            e.call(&write_line);
        }
        e.ret();
    }))
}

#[test]
fn array_store_on_one_path_is_not_seen_on_the_other() {
    deobfuscate_and_compare("ArrayJoin", array_written_on_one_path);
}

/// `var b = new byte[4]; new MemoryStream(src).Read(b, 0, 4); return b[0] != 0
/// ? 1 : 0;` with `src[0] = 9`, the check either in the reading block or, after
/// a `br`, in the next one: the call fills `b`, so its zero is stale.
fn array_filled_by_a_call() -> Module {
    let mut program = Program::new("ArrayRead");
    let byte = program.module.corlib_type(SystemType::Byte).unwrap();
    let new_stream = program
        .module
        .import_well_known_method(MemoryStreamMethod::NewBytes)
        .unwrap();
    let read = program
        .module
        .import_well_known_method(StreamMethod::Read)
        .unwrap();
    let build = |split_block: bool| {
        let (byte, new_stream, read) = (byte.clone(), new_stream.clone(), read.clone());
        Emitter::build(move |e| {
            let src = e.declare_local(TypeSig::sz_array(TypeSig::BYTE));
            let b = e.declare_local(TypeSig::sz_array(TypeSig::BYTE));
            let nonzero = e.label();
            e.ldc_i4(4);
            e.newarr(byte.clone());
            e.stloc(src);
            e.ldloc(src);
            e.ldc_i4(0);
            e.ldc_i4(9);
            e.op(OpCode::Stelem_I1);
            e.ldc_i4(4);
            e.newarr(byte.clone());
            e.stloc(b);
            e.ldloc(src);
            e.newobj(new_stream.clone());
            e.ldloc(b);
            e.ldc_i4(0);
            e.ldc_i4(4);
            e.callvirt(read.clone());
            e.op(OpCode::Pop);
            if split_block {
                let next = e.label();
                e.branch(OpCode::Br, next);
                e.mark(next);
            }
            e.ldloc(b);
            e.ldc_i4(0);
            e.op(OpCode::Ldelem_U1);
            e.branch(OpCode::Brtrue, nonzero);
            e.ldc_i4(0);
            e.ret();
            e.mark(nonzero);
            e.ldc_i4(1);
            e.ret();
        })
    };
    let sig = || MethodSig::new_static(TypeSig::INT32, vec![]);
    let same = program.add_static("SameBlock", sig(), build(false));
    let next = program.add_static("NextBlock", sig(), build(true));
    print_each(program, &[same, next])
}

#[test]
fn array_filled_by_a_call_is_not_folded() {
    deobfuscate_and_compare("ArrayRead", array_filled_by_a_call);
}

/// Locals a `catch` or `finally` sees or changes:
///
/// ```text
/// static int Caught() { int[] a = new int[1]; int x = 0;
///     try { x = 1; a[5] = 0; x = 2; } catch (Exception) { }
///     return x == 2 ? 2 : x; }          // 1: the store throws
/// static int Finally() { int x = 0;
///     try { x = 1; } finally { x = 2; }
///     return x == 1 ? 10 : 20; }        // 20: finally runs last
/// ```
fn locals_across_handlers() -> Module {
    let mut program = Program::new("Handlers");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let exception = program.module.corlib_type(SystemType::Exception).unwrap();
    let caught = program.add_static(
        "Caught",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            let a = e.declare_local(TypeSig::sz_array(TypeSig::INT32));
            let x = e.declare_local(TypeSig::INT32);
            let not_two = e.label();
            e.ldc_i4(1);
            e.newarr(int32.clone());
            e.stloc(a);
            e.ldc_i4(0);
            e.stloc(x);
            e.try_catch(
                exception.clone(),
                |e| {
                    e.ldc_i4(1);
                    e.stloc(x);
                    e.ldloc(a);
                    e.ldc_i4(5);
                    e.ldc_i4(0);
                    e.op(OpCode::Stelem_I4);
                    e.ldc_i4(2);
                    e.stloc(x);
                },
                |e| {
                    e.op(OpCode::Pop);
                },
            );
            e.ldloc(x);
            e.ldc_i4(2);
            e.branch(OpCode::Bne_Un, not_two);
            e.ldc_i4(2);
            e.ret();
            e.mark(not_two);
            e.ldloc(x);
            e.ret();
        }),
    );
    let finally = program.add_static(
        "Finally",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            let (try_start, handler_start, end, twenty) =
                (e.label(), e.label(), e.label(), e.label());
            e.ldc_i4(0);
            e.stloc(x);
            e.mark(try_start);
            e.ldc_i4(1);
            e.stloc(x);
            e.branch(OpCode::Leave, end);
            e.mark(handler_start);
            e.ldc_i4(2);
            e.stloc(x);
            e.op(OpCode::Endfinally);
            e.mark(end);
            e.exception_handler(None, try_start, handler_start, handler_start, end);
            e.ldloc(x);
            e.ldc_i4(1);
            e.branch(OpCode::Bne_Un, twenty);
            e.ldc_i4(10);
            e.ret();
            e.mark(twenty);
            e.ldc_i4(20);
            e.ret();
        }),
    );
    print_each(program, &[caught, finally])
}

#[test]
fn handlers_are_part_of_the_dataflow() {
    deobfuscate_and_compare("Handlers", locals_across_handlers);
}

/// Arithmetic over non-`int32` operands is not `int32` arithmetic:
///
/// ```text
/// static int Float(double a, double b) => (int)((a + b) - a);  // 0 for (1e16, 1)
/// static int Long(long a) => (int)(a + a);                     // 2 for 0x1_0000_0001
/// ```
///
/// Normalizing `(a + b) - a` to `b` reorders a float sum, and `a + a` to
/// `a * 2` multiplies a `long` by an `int32` (invalid IL). The arguments come
/// from statics so the calls aren't folded whole.
fn wide_arithmetic() -> Module {
    let program = Program::new("Wide");
    let double_field = program.class.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "D",
        FieldSig {
            ty: TypeSig::FLOAT64,
        },
    ));
    let long_field = program.class.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "L",
        FieldSig { ty: TypeSig::INT64 },
    ));
    let float = program.add_static(
        "Float",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::FLOAT64, TypeSig::FLOAT64]),
        Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ldarg(0);
            e.op(OpCode::Sub);
            e.op(OpCode::Conv_I4);
            e.ret();
        }),
    );
    let long = program.add_static(
        "Long",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT64]),
        Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(0);
            e.op(OpCode::Add);
            e.op(OpCode::Conv_I4);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1e16)));
        e.stsfld(double_field.clone());
        e.ldc_i8(0x1_0000_0001);
        e.stsfld(long_field.clone());
        e.ldsfld(double_field.clone());
        e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.0)));
        e.call(float.clone());
        e.call(&write_line);
        e.ldsfld(long_field.clone());
        e.call(long.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn arithmetic_on_wide_operands_is_left_alone() {
    let clean = deobfuscate_and_compare("Wide", wide_arithmetic);
    for name in ["Float", "Long"] {
        let method = clean.find_method("Wide.Program", name).unwrap();
        let loads_arg0 = method
            .get()
            .body
            .as_ref()
            .unwrap()
            .instructions
            .iter()
            .filter(|i| matches!(i.opcode, OpCode::Ldarg_0))
            .count();
        assert_eq!(loads_arg0, 2, "{name} must keep both reads of its argument");
    }
}

/// A keyed dispatcher (`state ^= 1` before the switch) entered once with a
/// constant state and once with an argument:
///
/// ```text
/// static int Keyed(int flag, int seed) {
///     int state = flag != 0 ? 0 : seed;
///     state ^= 1;
///     switch (state) { case 0: return 100; case 1: return 101; case 2: return 102; }
///     return -1;
/// }
/// ```
///
/// `Keyed(1, 0)` is 101 and `Keyed(0, 1)` is 100: the block doing `state ^= 1`
/// has no single entry state, so it must not be rewired to case 1.
fn keyed_dispatch_with_unknown_entry() -> Module {
    let program = Program::new("KeyedUnknown");
    let keyed = program.add_static(
        "Keyed",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        Emitter::build(|e| {
            let state = e.declare_local(TypeSig::INT32);
            let (from_seed, update, dispatch) = (e.label(), e.label(), e.label());
            let cases = [e.label(), e.label(), e.label()];
            e.ldarg(0);
            e.branch(OpCode::Brfalse, from_seed);
            e.ldc_i4(0);
            e.stloc(state);
            e.branch(OpCode::Br, update);
            e.mark(from_seed);
            e.ldarg(1);
            e.stloc(state);
            e.branch(OpCode::Br, update);
            e.mark(update);
            e.ldloc(state);
            e.ldc_i4(1);
            e.op(OpCode::Xor);
            e.stloc(state);
            e.branch(OpCode::Br, dispatch);
            e.mark(dispatch);
            e.ldloc(state);
            e.switch(cases.to_vec());
            e.ldc_i4(-1);
            e.ret();
            for (k, case) in cases.into_iter().enumerate() {
                e.mark(case);
                e.ldc_i4(100 + k as i32);
                e.ret();
            }
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for (flag, seed) in [(1, 0), (0, 1)] {
            e.ldc_i4(flag);
            e.ldc_i4(seed);
            e.call(keyed.clone());
            e.call(&write_line);
        }
        e.ret();
    }))
}

#[test]
fn keyed_dispatch_entered_with_an_unknown_state_is_kept() {
    deobfuscate_and_compare("KeyedUnknown", keyed_dispatch_with_unknown_entry);
}

/// A dispatcher whose prefix does work besides computing the index:
///
/// ```text
/// static int Counted() { int calls = 0; int state = 1;
///   dispatch: calls++; switch (state) { case 0: return -1; case 1: return calls; } }
/// ```
///
/// Rewiring the entry straight to case 1 would skip `calls++` (1, not 0).
fn dispatcher_with_a_store() -> Module {
    let program = Program::new("DispatchStore");
    let counted = program.add_static(
        "Counted",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            let calls = e.declare_local(TypeSig::INT32);
            let state = e.declare_local(TypeSig::INT32);
            let (dispatch, case0, case1) = (e.label(), e.label(), e.label());
            e.ldc_i4(0);
            e.stloc(calls);
            e.ldc_i4(1);
            e.stloc(state);
            e.branch(OpCode::Br, dispatch);
            e.mark(dispatch);
            e.ldloc(calls);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(calls);
            e.ldloc(state);
            e.switch(vec![case0, case1]);
            e.ldc_i4(-2);
            e.ret();
            e.mark(case0);
            e.ldc_i4(-1);
            e.ret();
            e.mark(case1);
            e.ldloc(calls);
            e.ret();
        }),
    );
    print_each(program, &[counted])
}

#[test]
fn dispatcher_prefix_with_a_store_is_not_skipped() {
    deobfuscate_and_compare("DispatchStore", dispatcher_with_a_store);
}

/// `static int Fwd(int a) => Secret(a);` forwards to a `private` method of its
/// own type: a caller in another type can't call `Secret` directly
/// (`MethodAccessException`).
fn forwarder_to_a_private_method() -> Module {
    let mut program = Program::new("PrivateTarget");
    let holder = program
        .module
        .add_static_class("PrivateTarget", "Holder")
        .unwrap();
    let secret = holder.add_method(
        Method::new(
            MethodFlags::Private | MethodFlags::Static | MethodFlags::HideBySig,
            "Secret",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        })),
    );
    let forwarder = holder.add_method(
        Method::public_static(
            "Fwd",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.call(secret.clone());
            e.ret();
        })),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(41);
        e.call(forwarder.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn forwarder_to_an_inaccessible_target_is_kept() {
    let clean = transform_and_compare(
        "PrivateTarget",
        forwarder_to_a_private_method,
        inline_proxies,
    );
    assert_eq!(
        callees(&clean, "PrivateTarget.Program", "Main"),
        ["Fwd", "WriteLine"]
    );
}

/// `callvirt` of an instance forwarder `int Get() => Impl();` on `null` throws;
/// a direct `call Impl` (which never reads `this`) would return 5.
///
/// ```text
/// try { Console.WriteLine(((C)null).Get()); } catch (Exception) { Console.WriteLine(-1); }
/// ```
fn forwarder_called_on_null() -> Module {
    let mut program = Program::new("NullForwarder");
    let object = program.module.corlib_type(SystemType::Object).unwrap();
    let exception = program.module.corlib_type(SystemType::Exception).unwrap();
    let class = program.module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NullForwarder",
        "C",
        Some(object),
    ));
    let instance = |name: &str, body: MethodBody| {
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            name,
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(body)
    };
    let implementation = class.add_method(instance(
        "Impl",
        Emitter::build(|e| {
            e.ldc_i4(5);
            e.ret();
        }),
    ));
    let get = class.add_method(instance(
        "Get",
        Emitter::build(move |e| {
            e.ldarg(0);
            e.call(implementation.clone());
            e.ret();
        }),
    ));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.try_catch(
            exception.clone(),
            |e| {
                e.ldnull();
                e.callvirt(get.clone());
                e.call(&write_line);
            },
            |e| {
                e.op(OpCode::Pop);
                e.ldc_i4(-1);
                e.call(&write_line);
            },
        );
        e.ret();
    }))
}

#[test]
fn forwarder_keeps_the_null_check_of_callvirt() {
    transform_and_compare("NullForwarder", forwarder_called_on_null, inline_proxies);
}

/// A delegate field bound once in the `.cctor` but replaced through its
/// address: `F = A` there, then `ref F = G` (G bound to B), then `F()` is 2.
fn delegate_field_written_through_its_address() -> Module {
    let mut program = Program::new("DelegateAddress");
    let delegate = program
        .module
        .add_delegate(
            "DelegateAddress",
            "D",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .unwrap();
    let (ctor, invoke) = {
        let d = delegate.get();
        let find = |name: &str| {
            d.methods
                .iter()
                .find(|m| m.get().name == name)
                .unwrap()
                .clone()
        };
        (find(".ctor"), find("Invoke"))
    };
    let holder = program
        .module
        .add_static_class("DelegateAddress", "Holder")
        .unwrap();
    let constant = |name: &str, value: i32| {
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(move |e| {
                    e.ldc_i4(value);
                    e.ret();
                }),
            ),
        )
    };
    let (a, b) = (constant("A", 1), constant("B", 2));
    let field = |name: &str| {
        holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig {
                ty: TypeSig::Class(TypeDefOrRef::TypeDef(delegate.clone())),
            },
        ))
    };
    let (f, g) = (field("F"), field("G"));
    holder.add_method(Method::new_cctor().with_body(Emitter::build({
        let (f, g, ctor) = (f.clone(), g.clone(), ctor.clone());
        move |e| {
            for (field, target) in [(&f, &a), (&g, &b)] {
                e.ldnull();
                e.emit(Instruction::new(
                    OpCode::Ldftn,
                    Operand::Token(target.clone().into()),
                ));
                e.newobj(ctor.clone());
                e.stsfld(field.clone());
            }
            e.ret();
        }
    })));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.emit(Instruction::new(
            OpCode::Ldsflda,
            Operand::Token(f.clone().into()),
        ));
        e.ldsfld(g.clone());
        e.op(OpCode::Stind_Ref);
        e.ldsfld(f.clone());
        e.callvirt(invoke.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn delegate_field_with_its_address_taken_is_not_folded() {
    transform_and_compare(
        "DelegateAddress",
        delegate_field_written_through_its_address,
        inline_proxies,
    );
}

/// Static-field folding, run on its own (the string-decryption pass folds
/// reads of statics its `.cctor`s initialized).
fn fold_statics(module: &mut Module) {
    hao_deob::engine::constants::decrypt(module);
}

/// Loads of the static `field` left in `class::method`.
fn loads_of(module: &Module, class: &str, method: &str, field: &str) -> usize {
    let method = module.find_method(class, method).unwrap();
    let method = method.get();
    method
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter(|i| i.opcode == OpCode::Ldsfld)
        .filter(|i| matches!(&i.operand, Operand::Token(t) if t.name() == field))
        .count()
}

/// Statics whose `.cctor`-time value is not what every read sees:
///
/// ```text
/// static int Counter, Value;          // .cctor: Counter += 1; Value = Counter * 10;
/// static readonly int Cpus;           // .cctor: Cpus = Environment.ProcessorCount;
/// static int[] Table;                 // .cctor: Table = new int[2] { 1, .. };
/// static void Mutate(int[] a) => a[0] = 9;
/// Main: print(Value); print(Cpus); Mutate(Table); print(Table[0]);   // 10, cpus, 9
/// ```
///
/// Running the `.cctor` more than once makes `Value` 20 or 30; `Cpus` depends
/// on the machine; `Table` escapes into a call that writes it.
fn statics_with_unstable_values() -> Module {
    let mut program = Program::new("Statics");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let cpus_reader = program
        .module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let field = |name: &str, ty: TypeSig, extra: FieldFlags| {
        program.class.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static | extra,
            name,
            FieldSig { ty },
        ))
    };
    let counter = field("Counter", TypeSig::INT32, FieldFlags::empty());
    let value = field("Value", TypeSig::INT32, FieldFlags::empty());
    let cpus = field("Cpus", TypeSig::INT32, FieldFlags::InitOnly);
    let table = field(
        "Table",
        TypeSig::sz_array(TypeSig::INT32),
        FieldFlags::empty(),
    );
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let (counter, value, cpus, table) =
                (counter.clone(), value.clone(), cpus.clone(), table.clone());
            move |e| {
                e.ldsfld(counter.clone());
                e.ldc_i4(1);
                e.op(OpCode::Add);
                e.stsfld(counter.clone());
                e.ldsfld(counter.clone());
                e.ldc_i4(10);
                e.op(OpCode::Mul);
                e.stsfld(value.clone());
                e.call(&cpus_reader);
                e.stsfld(cpus.clone());
                e.ldc_i4(2);
                e.newarr(int32.clone());
                e.op(OpCode::Dup);
                e.ldc_i4(0);
                e.ldc_i4(1);
                e.op(OpCode::Stelem_I4);
                e.stsfld(table.clone());
                e.ret();
            }
        })));
    let mutate = program.add_static(
        "Mutate",
        MethodSig::new_static(TypeSig::VOID, vec![TypeSig::sz_array(TypeSig::INT32)]),
        Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(0);
            e.ldc_i4(9);
            e.op(OpCode::Stelem_I4);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldsfld(value.clone());
        e.call(&write_line);
        e.ldsfld(cpus.clone());
        e.call(&write_line);
        e.ldsfld(table.clone());
        e.call(mutate.clone());
        e.ldsfld(table.clone());
        e.ldc_i4(0);
        e.op(OpCode::Ldelem_I4);
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn statics_are_folded_only_when_stable() {
    let clean = transform_and_compare("Statics", statics_with_unstable_values, fold_statics);
    for field in ["Cpus", "Table"] {
        assert!(
            loads_of(&clean, "Statics.Program", "Main", field) > 0,
            "{field} folded"
        );
    }
}

/// `public static int Limit;` on a public type, set to 3 in the `.cctor`:
/// another assembly may assign it, so its reads are not constants.
fn public_mutable_static() -> Module {
    let program = Program::new("PublicStatic");
    let limit = program.class.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Limit",
        FieldSig { ty: TypeSig::INT32 },
    ));
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let limit = limit.clone();
            move |e| {
                e.ldc_i4(3);
                e.stsfld(limit.clone());
                e.ret();
            }
        })));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldsfld(limit.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn public_mutable_static_is_not_folded() {
    let clean = transform_and_compare("PublicStatic", public_mutable_static, fold_statics);
    assert_eq!(loads_of(&clean, "PublicStatic.Program", "Main", "Limit"), 1);
}
