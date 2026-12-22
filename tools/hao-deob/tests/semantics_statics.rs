//! A static read may be replaced by the value the `.cctor`s left only when
//! every execution of the read sees that value. Each test builds a console
//! program where one doesn't, folds its statics, and checks it prints the same.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use support::program::{deobfuscate_and_compare, loads_of, transform_and_compare, Program};

/// Static-field folding, run on its own.
fn fold_statics(module: &mut Module) {
    hao_deob::engine::constants::decrypt(module);
}

fn static_field(
    class: &Entry<TypeDef>,
    name: &str,
    ty: TypeSig,
    access: FieldFlags,
) -> Entry<Field> {
    class.add_field(Field::new(
        access | FieldFlags::Static,
        name,
        FieldSig { ty },
    ))
}

/// ```text
/// class Program { static int Mode; }
/// class Other { internal static int X; static Other() { Program.Mode = 7; X = 5; } }
/// Main: print(Mode); print(Other.X); print(Mode);        // 0, 5, 7
/// ```
///
/// `Mode` is assigned by another type's `.cctor`, which runs whenever that
/// type is first used.
fn static_written_by_another_types_initializer() -> Module {
    let mut program = Program::new("CrossInit");
    let mode = static_field(&program.class, "Mode", TypeSig::INT32, FieldFlags::Assembly);
    let other = program
        .module
        .add_static_class("CrossInit", "Other")
        .unwrap();
    let x = static_field(&other, "X", TypeSig::INT32, FieldFlags::Assembly);
    other.add_method(Method::new_cctor().with_body(Emitter::build({
        let (mode, x) = (mode.clone(), x.clone());
        move |e| {
            e.ldc_i4(7).stsfld(mode.clone());
            e.ldc_i4(5).stsfld(x.clone());
            e.ret();
        }
    })));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldsfld(mode.clone()).call(&write_line);
        e.ldsfld(x.clone()).call(&write_line);
        e.ldsfld(mode.clone()).call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_static_another_types_initializer_writes_is_not_folded() {
    let clean = transform_and_compare(
        "CrossInit",
        static_written_by_another_types_initializer,
        fold_statics,
    );
    assert_eq!(loads_of(&clean, "CrossInit.Program", "Main", "Mode"), 2);
    deobfuscate_and_compare("CrossInit", static_written_by_another_types_initializer);
}

/// ```text
/// static int A; public static int B, C;
/// static int ReadA() => A;
/// static Program() { B = A + 1; C = ReadA() + 1; A = 5; }
/// Main: print(A); print(B); print(C);                    // 5, 1, 1
/// ```
///
/// The `.cctor`, and what it calls, read `A` before it holds its final value.
fn static_read_during_its_own_initialization() -> Module {
    let program = Program::new("EarlyRead");
    let a = static_field(&program.class, "A", TypeSig::INT32, FieldFlags::Private);
    let b = static_field(&program.class, "B", TypeSig::INT32, FieldFlags::Public);
    let c = static_field(&program.class, "C", TypeSig::INT32, FieldFlags::Public);
    let read_a = program.add_static(
        "ReadA",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldsfld(a.clone()).ret();
        }),
    );
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let (a, b, c) = (a.clone(), b.clone(), c.clone());
            move |e| {
                e.ldsfld(a.clone()).ldc_i4(1).op(OpCode::Add);
                e.stsfld(b.clone());
                e.call(read_a.clone()).ldc_i4(1).op(OpCode::Add);
                e.stsfld(c.clone());
                e.ldc_i4(5).stsfld(a.clone());
                e.ret();
            }
        })));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for field in [&a, &b, &c] {
            e.ldsfld(field.clone()).call(&write_line);
        }
        e.ret();
    }))
}

#[test]
fn a_read_during_initialization_is_not_folded_to_the_final_value() {
    let clean = transform_and_compare(
        "EarlyRead",
        static_read_during_its_own_initialization,
        fold_statics,
    );
    assert_eq!(loads_of(&clean, "EarlyRead.Program", ".cctor", "A"), 1);
    assert_eq!(loads_of(&clean, "EarlyRead.Program", "ReadA", "A"), 1);
    assert_eq!(
        loads_of(&clean, "EarlyRead.Program", "Main", "A"),
        0,
        "after initialization the value is final"
    );
    deobfuscate_and_compare("EarlyRead", static_read_during_its_own_initialization);
}

/// ```text
/// static int[] A, B;                 // .cctor: A = new int[1]; B = A;
/// static void Bump() { B[0] = B[0] + 1; }
/// Main: Bump(); print(A[0]);                             // 1
/// ```
///
/// `A` is never written through, but `B` holds the same array.
fn static_arrays_sharing_storage() -> Module {
    let mut program = Program::new("Alias");
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let ints = || TypeSig::sz_array(TypeSig::INT32);
    let a = static_field(&program.class, "A", ints(), FieldFlags::Private);
    let b = static_field(&program.class, "B", ints(), FieldFlags::Private);
    program
        .class
        .add_method(Method::new_cctor().with_body(Emitter::build({
            let (a, b) = (a.clone(), b.clone());
            move |e| {
                e.ldc_i4(1).newarr(int32.clone()).stsfld(a.clone());
                e.ldsfld(a.clone()).stsfld(b.clone());
                e.ret();
            }
        })));
    let bump = program.add_static(
        "Bump",
        MethodSig::new_static(TypeSig::VOID, vec![]),
        Emitter::build(|e| {
            e.ldsfld(b.clone()).ldc_i4(0);
            e.ldsfld(b.clone()).ldc_i4(0).op(OpCode::Ldelem_I4);
            e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.call(bump.clone());
        e.ldsfld(a.clone()).ldc_i4(0).op(OpCode::Ldelem_I4);
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn an_array_another_static_also_holds_is_not_folded() {
    let clean = transform_and_compare("Alias", static_arrays_sharing_storage, fold_statics);
    assert_eq!(loads_of(&clean, "Alias.Program", "Main", "A"), 1);
    deobfuscate_and_compare("Alias", static_arrays_sharing_storage);
}
