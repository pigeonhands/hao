//! Round-trips hao-obf's arithmetic protection -> hao-deob: mutate an integer
//! literal into an `xor` expression, then deobfuscate and confirm the constant
//! folds back to a single load.

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::arithmetic::Arithmetic;
use hao_obf::Obfuscator;

const VALUE: i32 = 1337;

/// `static int Get() => 1337;`
fn module_with_constant() -> Module {
    let mut module = Module::new("Arith", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Arith", "Holder").unwrap();
    holder.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(VALUE);
                e.ret();
            }),
        ),
    );
    module
}

fn get_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Get")
        .expect("Get exists")
        .get()
        .body
        .clone()
        .expect("Get has a body")
}

fn holds_i4(body: &hao::dotnet::il::MethodBody, value: i32) -> bool {
    body.instructions
        .iter()
        .any(|i| i.const_value() == Some(Const::I4(value)))
}

fn has_opcode(body: &hao::dotnet::il::MethodBody, opcode: OpCode) -> bool {
    body.instructions.iter().any(|i| i.opcode == opcode)
}

#[test]
fn deobfuscates_arithmetic_mutation() {
    let mut module = module_with_constant();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(Arithmetic::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: the literal is gone, replaced by a value-preserving chain of
    // add/sub/xor steps (randomized per site — no fixed shape to assert).
    let obf = get_body(&module);
    assert!(
        !holds_i4(&obf, VALUE),
        "hao-obf should have mutated the literal"
    );
    assert!(
        has_opcode(&obf, OpCode::Add)
            || has_opcode(&obf, OpCode::Sub)
            || has_opcode(&obf, OpCode::Xor),
        "mutation emits an arithmetic chain"
    );

    // Deobfuscate (best-effort): the IL-interpreter constant fold collapses the
    // all-constant chain back to the original load. The obf does not shape its
    // output for the deob; this asserts the deob's folder is strong enough to
    // win here, not that the obf cooperated.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(holds_i4(&deob, VALUE), "the constant should be recovered");
    assert!(
        !has_opcode(&deob, OpCode::Add)
            && !has_opcode(&deob, OpCode::Sub)
            && !has_opcode(&deob, OpCode::Xor),
        "the arithmetic chain should be folded away"
    );
}
