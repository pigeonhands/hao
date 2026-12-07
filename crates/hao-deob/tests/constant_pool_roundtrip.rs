//! Round-trips hao-obf's constant-pool protection -> hao-deob: move an integer
//! literal into a static array and read it back via `ldsfld; ldc; ldelem`, then
//! deobfuscate and confirm the read folds back to the original literal.

use hao::dotnet::il::{Const, OpCode};
use hao::prelude::*;
use hao_obf::protections::constant_pool::ConstantPool;
use hao_obf::Obfuscator;

const VALUE: i32 = 9999;

/// `static int Get() => 9999;`
fn module_with_constant() -> Module {
    let mut module = Module::new("Pool", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Pool", "Holder").unwrap();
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

fn has_opcode(body: &hao::dotnet::il::MethodBody, opcode: OpCode) -> bool {
    body.instructions.iter().any(|i| i.opcode == opcode)
}

fn holds_i4(body: &hao::dotnet::il::MethodBody, value: i32) -> bool {
    body.instructions
        .iter()
        .any(|i| i.const_value() == Some(Const::I4(value)))
}

#[test]
fn deobfuscates_constant_pool() {
    let mut module = module_with_constant();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(ConstantPool::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: the literal is gone from Get, read from the pool instead.
    let obf = get_body(&module);
    assert!(!holds_i4(&obf, VALUE), "the literal should be pooled away");
    assert!(
        has_opcode(&obf, OpCode::Ldelem_I4),
        "the use site should read the pool"
    );

    // Deobfuscate: HaoObf auto-detects; the constant pass runs the pool's .cctor
    // into a static store and folds the array read back to the literal.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = get_body(&module);
    assert!(holds_i4(&deob, VALUE), "the constant should be recovered");
    assert!(
        !has_opcode(&deob, OpCode::Ldelem_I4),
        "the pool read should be folded away"
    );
}
