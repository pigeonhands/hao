//! `Interlocked`, `Volatile`, `Monitor` and `Thread` in a single-threaded run:
//! atomics read and write through their `ref` argument (a local, or a static
//! field's address), locks are always free, barriers do nothing.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::{InterlockedMethod, MonitorMethod, ThreadMethod};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmOptions};

fn module() -> Module {
    Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

#[test]
fn interlocked_on_a_local() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Increment = InterlockedMethod::Increment;
            Add = InterlockedMethod::Add;
            CompareExchange = InterlockedMethod::CompareExchange;
            Exchange = InterlockedMethod::Exchange;
        }
        result: i32,
        body {
            let n: i32 = 5;
            let ten: i32 = 10;
            let hundred: i32 = 100;
            let sixteen: i32 = 16;
            let one: i32 = 1;
            let a: i32 = Increment(ref n);                          // 6
            let b: i32 = Add(ref n, ten);                           // 16
            let hit: i32 = CompareExchange(ref n, hundred, sixteen); // 16; n = 100
            let miss: i32 = CompareExchange(ref n, one, sixteen);    // 100; n stays
            let old: i32 = Exchange(ref n, one);                    // 100; n = 1
            let x: i32 = a + b;
            let x: i32 = x + hit;
            let x: i32 = x + miss;
            let x: i32 = x + old;
            let x: i32 = x + n;
            return x;
        },
    }
    .unwrap();
    assert_eq!(
        hao_vm::interp::eval(&body, &[]),
        Some(Value::I32(6 + 16 + 16 + 100 + 100 + 1))
    );
}

#[test]
fn locks_and_barriers_run_through() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            Enter = MonitorMethod::EnterTaken;
            Exit = MonitorMethod::Exit;
            Barrier = ThreadMethod::MemoryBarrier;
            Sleep = ThreadMethod::Sleep;
        }
        params(gate: object),
        result: bool,
        body {
            let taken: bool = 0;
            Enter(gate, ref taken);
            Barrier();
            Sleep(const 10);
            Exit(gate);
            return taken;
        },
    }
    .unwrap();
    let gate = Value::Str("lock".into());
    assert_eq!(hao_vm::interp::eval(&body, &[gate]), Some(Value::I32(1)));
    // `lock (null)` throws ArgumentNullException.
    assert_eq!(hao_vm::interp::eval(&body, &[Value::Null]), None);
}

#[test]
fn interlocked_on_static_fields() {
    let mut module = module();
    let increment = module
        .import_well_known_method(InterlockedMethod::Increment)
        .unwrap();
    let swap = module
        .import_well_known_method(InterlockedMethod::CompareExchangeObject)
        .unwrap();
    let holder = module.add_static_class("T", "Counter").unwrap();
    let count = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let instance = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Instance",
        FieldSig {
            ty: TypeSig::OBJECT,
        },
    ));
    // static void Bump(ref int x) { x = x + 1; }
    let bump = holder.add_method(
        Method::public_static(
            "Bump",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::ByRef(Box::new(TypeSig::INT32))],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0)
                .ldarg(0)
                .op(OpCode::Ldind_I4)
                .ldc_i4(1)
                .op(OpCode::Add);
            e.op(OpCode::Stind_I4).ret();
        })),
    );
    let addr = |field: &Entry<Field>| {
        Instruction::new(OpCode::Ldsflda, Operand::Token(field.clone().into()))
    };
    let (count_addr, instance_addr) = (addr(&count), addr(&instance));
    // Interlocked.Increment(ref Count); Bump(ref Count);
    // CompareExchange(ref Instance, "a", null); CompareExchange(ref Instance, "b", null);
    // return Interlocked.Increment(ref Count);
    let run = holder.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.emit(count_addr.clone())
                    .call(increment.clone())
                    .op(OpCode::Pop);
                e.emit(count_addr.clone()).call(bump);
                for text in ["a", "b"] {
                    e.emit(instance_addr.clone()).ldstr(text).ldnull();
                    e.call(swap.clone()).op(OpCode::Pop);
                }
                e.emit(count_addr).call(increment).ret();
            }),
        ),
    );

    let mut statics = StaticStore::new();
    statics.set(&count, Value::I32(0));
    statics.set(&instance, Value::Null);
    let result = Run::method(&run)
        .statics(&mut statics)
        .options(VmOptions::default())
        .explained();
    assert_eq!(result.ok(), Some(Value::I32(3)));
    assert_eq!(statics.get(&count), Value::I32(3));
    // The first swap saw null and stored "a"; the second didn't match.
    assert_eq!(statics.get(&instance), Value::Str("a".into()));
}
