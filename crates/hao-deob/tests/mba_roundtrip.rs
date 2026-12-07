//! Round-trips hao-obf's MBA substitution -> hao-deob: rewrite `a + b` over two
//! arguments into `(a^b) + 2*(a&b)`, then deobfuscate and confirm the reverse-
//! codebook peephole restores the primitive `add`.

use hao::dotnet::il::OpCode;
use hao::prelude::*;
use hao_obf::protections::mba::Mba;
use hao_obf::Obfuscator;

/// `static int Add(int a, int b) => a + b;`
fn module_with_add() -> Module {
    let mut module = Module::new("Mba", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Mba", "Holder").unwrap();
    holder.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ret();
        })),
    );
    module
}

fn add_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Add")
        .expect("Add exists")
        .get()
        .body
        .clone()
        .expect("Add has a body")
}

fn has_opcode(body: &hao::dotnet::il::MethodBody, opcode: OpCode) -> bool {
    body.instructions.iter().any(|i| i.opcode == opcode)
}

fn count_opcode(body: &hao::dotnet::il::MethodBody, opcode: OpCode) -> usize {
    body.instructions
        .iter()
        .filter(|i| i.opcode == opcode)
        .count()
}

#[test]
fn deobfuscates_mba_substitution() {
    let mut module = module_with_add();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(Mba::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: `a + b` became `(a^b) + 2*(a&b)`.
    let obf = add_body(&module);
    assert!(
        has_opcode(&obf, OpCode::Xor),
        "hao-obf should emit the MBA form"
    );
    assert!(has_opcode(&obf, OpCode::Mul));

    // Deobfuscate: the MBA folds back to a single `add`.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = add_body(&module);
    assert!(
        !has_opcode(&deob, OpCode::Xor),
        "the MBA should be reversed"
    );
    assert!(!has_opcode(&deob, OpCode::Mul));
    assert!(!has_opcode(&deob, OpCode::And));
    assert_eq!(
        count_opcode(&deob, OpCode::Add),
        1,
        "one primitive add remains"
    );
}
