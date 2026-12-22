//! Replacing a call by the value it returns must not drop anything else the
//! call does. Each test builds a console program whose call tempts the inliner
//! or the decrypter resolver, transforms it, and checks it prints the same.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use support::program::{callees, deobfuscate_and_compare, transform_and_compare, Program};

fn int_returning() -> MethodSig {
    MethodSig::new_static(TypeSig::INT32, vec![])
}

fn private_static(program: &Program, name: &str, ty: TypeSig) -> Entry<Field> {
    program.class.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        name,
        FieldSig { ty },
    ))
}

/// Main prints `next()` three times.
fn print_three_times(program: Program, next: Entry<Method>) -> Module {
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for _ in 0..3 {
            e.call(next.clone());
            e.call(&write_line);
        }
        e.ret();
    }))
}

/// The decrypter resolver, run on its own.
fn fold_statics(module: &mut Module) {
    hao_deob::engine::constants::decrypt(module);
}

/// ```text
/// static int Fill(byte[] b) { b[0] = 7; return 1; }
/// static void Check() { var b = new byte[1]; int r = Fill(b); print(b[0] * 10 + r); }
/// ```
///
/// `Fill`'s result is the same for every array, but it writes the one it is
/// given.
fn callee_filling_its_argument() -> Module {
    let mut program = Program::new("FillArg");
    let byte = program.module.corlib_type(SystemType::Byte).unwrap();
    let fill = program.add_static(
        "Fill",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::sz_array(TypeSig::BYTE)]),
        Emitter::build(|e| {
            e.ldarg(0).ldc_i4(0).ldc_i4(7).op(OpCode::Stelem_I1);
            e.ldc_i4(1).ret();
        }),
    );
    let write_line = program.write_line.clone();
    let check = program.add_static(
        "Check",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        Emitter::build(|e| {
            let b = e.declare_local(TypeSig::sz_array(TypeSig::BYTE));
            let r = e.declare_local(TypeSig::INT32);
            e.ldc_i4(1).newarr(byte.clone()).stloc(b);
            e.ldloc(b).call(fill.clone()).stloc(r);
            e.ldloc(b).ldc_i4(0).op(OpCode::Ldelem_U1);
            e.ldc_i4(10).op(OpCode::Mul).ldloc(r).op(OpCode::Add);
            e.call(&write_line);
            e.ret();
        }),
    );
    program.finish(Emitter::build(move |e| {
        e.call(check.clone()).ret();
    }))
}

#[test]
fn a_call_that_writes_its_array_argument_is_kept() {
    let clean = deobfuscate_and_compare("FillArg", callee_filling_its_argument);
    assert_eq!(
        callees(&clean, "FillArg.Program", "Check"),
        ["Fill", "WriteLine"]
    );
}

/// ```text
/// static int counter;
/// static int Bump() { counter = counter + 1; return counter; }
/// static int NextId() => Bump();
/// ```
///
/// `NextId` writes no static itself; the method it calls does.
fn counter_behind_a_call() -> Module {
    let program = Program::new("Counter");
    let counter = private_static(&program, "counter", TypeSig::INT32);
    let bump = program.add_static(
        "Bump",
        int_returning(),
        Emitter::build(|e| {
            e.ldsfld(counter.clone()).ldc_i4(1).op(OpCode::Add);
            e.stsfld(counter.clone());
            e.ldsfld(counter.clone()).ret();
        }),
    );
    let next = program.add_static(
        "NextId",
        int_returning(),
        Emitter::build(|e| {
            e.call(bump.clone()).ret();
        }),
    );
    print_three_times(program, next)
}

#[test]
fn a_call_reaching_a_static_write_is_kept() {
    let clean = transform_and_compare("Counter", counter_behind_a_call, fold_statics);
    assert_eq!(callees(&clean, "Counter.Program", "Main").len(), 6);
    let clean = deobfuscate_and_compare("Counter", counter_behind_a_call);
    assert_eq!(callees(&clean, "Counter.Program", "Main").len(), 6);
}

/// ```text
/// static int[] box = new int[1];
/// static int Next() { box[0] = box[0] + 1; return box[0]; }
/// ```
///
/// No static is assigned after the `.cctor`, but the array one holds is.
fn counter_in_a_static_array() -> Module {
    let mut program = Program::new("BoxCounter");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let cell = private_static(&program, "box", TypeSig::sz_array(TypeSig::INT32));
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let cell = cell.clone();
            move |e| {
                e.ldc_i4(1).newarr(int32.clone()).stsfld(cell.clone()).ret();
            }
        })));
    let next = program.add_static(
        "Next",
        int_returning(),
        Emitter::build(|e| {
            e.ldsfld(cell.clone()).ldc_i4(0);
            e.ldsfld(cell.clone()).ldc_i4(0).op(OpCode::Ldelem_I4);
            e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4);
            e.ldsfld(cell.clone()).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
        }),
    );
    print_three_times(program, next)
}

#[test]
fn a_call_writing_an_array_a_static_holds_is_kept() {
    let clean = transform_and_compare("BoxCounter", counter_in_a_static_array, fold_statics);
    assert_eq!(callees(&clean, "BoxCounter.Program", "Main").len(), 6);
    deobfuscate_and_compare("BoxCounter", counter_in_a_static_array);
}

/// ```text
/// static readonly int[] table = new int[1];
/// static int Read() => table[0];
/// static void Poke() { table[0] = table[0] + 1; }
/// ```
///
/// `Read` writes nothing and the static it reads is never assigned again, but
/// what the array holds differs from call to call.
fn readonly_array_written_between_reads() -> Module {
    let mut program = Program::new("ReadonlyTable");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let table = program.class.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static | FieldFlags::InitOnly,
        "table",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::INT32),
        },
    ));
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let table = table.clone();
            move |e| {
                e.ldc_i4(1)
                    .newarr(int32.clone())
                    .stsfld(table.clone())
                    .ret();
            }
        })));
    let read = program.add_static(
        "Read",
        int_returning(),
        Emitter::build(|e| {
            e.ldsfld(table.clone())
                .ldc_i4(0)
                .op(OpCode::Ldelem_I4)
                .ret();
        }),
    );
    let poke = program.add_static(
        "Poke",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        Emitter::build(|e| {
            e.ldsfld(table.clone()).ldc_i4(0);
            e.ldsfld(table.clone()).ldc_i4(0).op(OpCode::Ldelem_I4);
            e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4).ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for _ in 0..3 {
            e.call(read.clone());
            e.call(&write_line);
            e.call(poke.clone());
        }
        e.ret();
    }))
}

#[test]
fn a_call_reading_a_readonly_array_written_elsewhere_is_kept() {
    let clean = transform_and_compare(
        "ReadonlyTable",
        readonly_array_written_between_reads,
        fold_statics,
    );
    assert_eq!(callees(&clean, "ReadonlyTable.Program", "Main").len(), 9);
    deobfuscate_and_compare("ReadonlyTable", readonly_array_written_between_reads);
}

/// ```text
/// static int key = 5;      // assigned by the .cctor only
/// static int count;        // assigned by Bump
/// static int Pick(int which) => which == 0 ? key : count;
/// static void Bump() { count = count + 1; }
/// ```
///
/// `Pick(0)` is the same at every call; `Pick(1)` is not, though it is the
/// same method.
fn value_depending_on_the_path_taken() -> Module {
    let program = Program::new("PathTaken");
    let key = private_static(&program, "key", TypeSig::INT32);
    let count = private_static(&program, "count", TypeSig::INT32);
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let key = key.clone();
            move |e| {
                e.ldc_i4(5).stsfld(key.clone()).ret();
            }
        })));
    let pick = program.add_static(
        "Pick",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let counted = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brtrue, counted);
            e.ldsfld(key.clone()).ret();
            e.mark(counted);
            e.ldsfld(count.clone()).ret();
        }),
    );
    let bump = program.add_static(
        "Bump",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        Emitter::build(|e| {
            e.ldsfld(count.clone()).ldc_i4(1).op(OpCode::Add);
            e.stsfld(count.clone()).ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for _ in 0..2 {
            e.ldc_i4(0).call(pick.clone()).call(&write_line);
            e.ldc_i4(1).call(pick.clone()).call(&write_line);
            e.call(bump.clone());
        }
        e.ret();
    }))
}

#[test]
fn a_call_is_replaced_when_the_path_it_takes_reads_only_what_never_changes() {
    let clean = transform_and_compare("PathTaken", value_depending_on_the_path_taken, fold_statics);
    let calls = callees(&clean, "PathTaken.Program", "Main");
    assert_eq!(calls.iter().filter(|name| *name == "Pick").count(), 2);
    deobfuscate_and_compare("PathTaken", value_depending_on_the_path_taken);
}

/// ```text
/// static int[] box = new int[1];
/// static int Write(int[] a) { a[0] = a[0] + 1; return a[0]; }
/// static int Next() => Write(box);
/// ```
///
/// The array is written by a method that never names the static.
fn counter_in_an_array_passed_on() -> Module {
    let mut program = Program::new("PassedBox");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let cell = private_static(&program, "box", TypeSig::sz_array(TypeSig::INT32));
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let cell = cell.clone();
            move |e| {
                e.ldc_i4(1).newarr(int32.clone()).stsfld(cell.clone()).ret();
            }
        })));
    let write = program.add_static(
        "Write",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::sz_array(TypeSig::INT32)]),
        Emitter::build(|e| {
            e.ldarg(0).ldc_i4(0);
            e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4);
            e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4);
            e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
        }),
    );
    let next = program.add_static(
        "Next",
        int_returning(),
        Emitter::build(|e| {
            e.ldsfld(cell.clone()).call(write.clone()).ret();
        }),
    );
    print_three_times(program, next)
}

#[test]
fn a_call_passing_on_an_array_a_static_holds_is_kept() {
    let clean = transform_and_compare("PassedBox", counter_in_an_array_passed_on, fold_statics);
    assert_eq!(callees(&clean, "PassedBox.Program", "Main").len(), 6);
    deobfuscate_and_compare("PassedBox", counter_in_an_array_passed_on);
}

/// ```text
/// static int Add(int a, int b) => a + b;
/// static int Tail() { print(5); return tail Add(1, 2); }
/// ```
///
/// A prefix belongs to the call after it and has no meaning before anything
/// else.
fn prefixed_call() -> Module {
    let program = Program::new("TailCall");
    let add = program.add_static(
        "Add",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        }),
    );
    let write_line = program.write_line.clone();
    let tail = program.add_static(
        "Tail",
        int_returning(),
        Emitter::build(|e| {
            e.ldc_i4(5).call(&write_line);
            e.ldc_i4(1)
                .ldc_i4(2)
                .op(OpCode::Tail)
                .call(add.clone())
                .ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.call(tail.clone()).call(&write_line).ret();
    }))
}

#[test]
fn a_prefixed_call_keeps_its_prefix_and_call_together() {
    let clean = deobfuscate_and_compare("TailCall", prefixed_call);
    let tail = clean.find_method("TailCall.Program", "Tail").unwrap();
    let tail = tail.get();
    let code = &tail.body.as_ref().unwrap().instructions;
    for (index, instruction) in code.iter().enumerate() {
        if instruction.opcode == OpCode::Tail {
            assert_eq!(code[index + 1].opcode, OpCode::Call, "{code:?}");
        }
    }
}

/// ```text
/// class Helper { static Helper() { print(1); } static int Add(int a, int b) => a + b; }
/// Main: print(2); print(Helper.Add(1, 2));               // 2, 1, 3
/// ```
///
/// Calling `Add` is also what runs `Helper`'s `.cctor`.
fn call_that_initializes_its_type() -> Module {
    let mut program = Program::new("InitCall");
    let helper = program
        .module
        .add_static_class("InitCall", "Helper")
        .unwrap();
    let write_line = program.write_line.clone();
    helper.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(1).call(&write_line).ret();
    })));
    let add = helper.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(2).call(&write_line);
        e.ldc_i4(1).ldc_i4(2).call(add.clone()).call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_call_that_runs_a_type_initializer_is_kept() {
    let clean = deobfuscate_and_compare("InitCall", call_that_initializes_its_type);
    assert_eq!(
        callees(&clean, "InitCall.Program", "Main"),
        ["WriteLine", "Add", "WriteLine"]
    );
    let clean = transform_and_compare("InitCall", call_that_initializes_its_type, fold_statics);
    assert_eq!(callees(&clean, "InitCall.Program", "Main").len(), 3);
}
