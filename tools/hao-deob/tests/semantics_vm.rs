//! Devirtualization must only replace what it has fully understood. Each test
//! virtualizes a console program, then changes the result into something the
//! devirtualizer has to refuse or handle exactly, and checks it prints the
//! same after deobfuscation.

mod support;

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;
use hao_obf::protections::vm::Vm;
use hao_obf::Obfuscator;
use support::program::{deobfuscate_and_compare, print_each, Program};

fn virtualize(module: &mut Module) {
    Obfuscator::new()
        .with_seed(11)
        .add_protection(Vm::new())
        .obfuscate(module)
        .unwrap();
}

/// The interpreter's `(int32, object[]) -> object` entry, and its type.
fn interpreter_entry(module: &Module) -> (Entry<TypeDef>, Entry<Method>) {
    module
        .all_methods()
        .into_iter()
        .find_map(|method| {
            let found = {
                let md = method.get();
                let sig = &md.signature;
                md.flags.contains(MethodFlags::Public)
                    && md.is_static()
                    && sig.params.len() == 2
                    && sig.params[0] == TypeSig::INT32
                    && matches!(&sig.params[1], TypeSig::SzArray(_))
                    && sig.ret == TypeSig::OBJECT
            };
            let owner = method.get().declaring_type.upgrade()?;
            found.then_some((owner, method))
        })
        .expect("the virtualized module has an interpreter")
}

fn int_to_int() -> MethodSig {
    MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32])
}

/// ```text
/// static int Double(int x) => x * 2;                  // virtualized
/// static int Triple(int x) => x * 3;                  // virtualized
/// static int Run(int which) { _ = 0; return (int)Interpreter.Run(which, new object[] { 20 }); }
/// Main: print(Run(0)); print(Run(1));
/// ```
///
/// `Run` starts with a constant and calls the interpreter, but picks the
/// method to run from its argument.
fn method_that_calls_the_interpreter_itself() -> Module {
    let mut program = Program::new("OwnDispatch");
    for (name, factor) in [("Double", 2), ("Triple", 3)] {
        program.add_static(
            name,
            int_to_int(),
            Emitter::build(|e| {
                e.ldarg(0).ldc_i4(factor).op(OpCode::Mul).ret();
            }),
        );
    }
    virtualize(&mut program.module);
    let (_, entry) = interpreter_entry(&program.module);
    let object = program.module.corlib_type(SystemType::Object).unwrap();
    let int32 = program.module.corlib_type(SystemType::Int32).unwrap();
    let run = program.add_static(
        "Run",
        int_to_int(),
        Emitter::build(|e| {
            e.ldc_i4(0).pop();
            e.ldarg(0);
            e.ldc_i4(1).newarr(object.clone());
            e.dup().ldc_i4(0).ldc_i4(20);
            e.emit(Instruction::new(
                OpCode::Box,
                Operand::Token(int32.clone().into()),
            ));
            e.op(OpCode::Stelem_Ref);
            e.call(entry.clone());
            e.emit(Instruction::new(
                OpCode::Unbox_Any,
                Operand::Token(int32.clone().into()),
            ));
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        for which in 0..2 {
            e.ldc_i4(which).call(run.clone()).call(&write_line);
        }
        e.ret();
    }))
}

#[test]
fn a_method_that_calls_the_interpreter_itself_is_not_replaced() {
    deobfuscate_and_compare("OwnDispatch", method_that_calls_the_interpreter_itself);
}

/// ```text
/// static int Length() => "alpha".Length;              // virtualized: 5
/// ```
///
/// with a second `string[]` on the interpreter, holding `"omega!!"`: which of
/// the two is the string table can't be told from their shape.
fn interpreter_with_two_string_tables() -> Module {
    let mut program = Program::new("TwoTables");
    let length = program
        .module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let check = program.add_static(
        "Length",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldstr("alpha").callvirt(length.clone()).ret();
        }),
    );
    virtualize(&mut program.module);
    let (interpreter, _) = interpreter_entry(&program.module);
    let string = program.module.corlib_type(SystemType::String).unwrap();
    let decoy = interpreter.add_field(Field::new(
        FieldFlags::Assembly | FieldFlags::Static,
        "decoy",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::STRING),
        },
    ));
    let initializer = interpreter
        .get()
        .methods
        .iter()
        .find(|method| method.get().is_cctor())
        .cloned()
        .unwrap();
    let fill = Emitter::build(|e| {
        e.ldc_i4(1).newarr(string.clone());
        e.dup().ldc_i4(0).ldstr("omega!!").op(OpCode::Stelem_Ref);
        e.stsfld(decoy.clone());
    })
    .instructions;
    // Just before the final `ret`, which every earlier branch still reaches.
    initializer.edit_body(|body| {
        let end = body.instructions.len() - 1;
        assert_eq!(body.instructions[end].opcode, OpCode::Ret);
        body.instructions.splice(end..end, fill);
    });
    print_each(program, &[check])
}

#[test]
fn an_interpreter_with_two_candidate_tables_is_left_alone() {
    deobfuscate_and_compare("TwoTables", interpreter_with_two_string_tables);
}
