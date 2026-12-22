use super::*;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::vm::Vm;
use hao_obf::Obfuscator;

/// A minimal module with one virtualizable static `int(int,int)`, run through
/// hao-obf's VM protection. The emitted interpreter carries the full 62-handler
/// dispatch regardless of how little the program uses, so one method suffices.
fn obfuscated() -> Module {
    let mut m = Module::new("VmModelApp", ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    program.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Vm::new())
        .obfuscate(&mut m)
        .unwrap();
    m
}

/// The ISA hao-obf's interpreter implements, in canonical dispatch order. This
/// is the shadow oracle: the recovered model must reproduce it exactly, proving
/// the semantics are recovered by analysis rather than assumed.
fn expected() -> Vec<Semantic> {
    use Semantic::*;
    vec![
        Nop, Pop, Dup, LdNull, LdcI4, Ldarg, Starg, Ldloc, Stloc, // 0..8
        Add, Sub, Mul, Div, DivUn, Rem, RemUn, And, Or, Xor, Shl, Shr, ShrUn, // 9..21
        Neg, Not, // 22..23
        Ceq, Cgt, CgtUn, Clt, CltUn, // 24..28
        Br, Brtrue, Brfalse, // 29..31
        Beq, BneUn, Bge, BgeUn, Bgt, BgtUn, Ble, BleUn, Blt, BltUn, // 32..41
        Switch, Ret, Call, Ldfld, Ldstr, Ldsfld, Stsfld, LdcI8, // 42..49
        ConvI4, ConvI8, ConvU4, ConvU8, ConvU1, ConvU2, // 50..55
        Stfld, LdcR4, LdcR8, ConvR4, ConvR8, ConvRUn, // 56..61
    ]
}

#[test]
fn recovered_semantics_match_the_expected_isa() {
    let m = obfuscated();
    let interpreter = crate::engine::vm::find_interpreter(&m)
        .expect("interpreter present")
        .ty;
    let model = recover_model(&interpreter).expect("dispatch recovered");
    assert_eq!(
        model.semantics,
        expected(),
        "recovered ISA must match hao-obf's dispatch exactly"
    );
    assert_eq!(model.header_len, 4, "two u16 array sizes");
}
