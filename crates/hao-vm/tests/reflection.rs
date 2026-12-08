//! The reflection handle intrinsics: `ldtoken <member>; call
//! Get{Method,Field}FromHandle` must resolve to a modeled member value, not an
//! unmodeled call that yields `Unknown` (which would leave the whole method
//! unfoldable and report `unimplemented intrinsic(s)`).

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{FieldInfoMethod, MethodBaseMethod, WellKnownMethod};
use hao::prelude::*;
use hao_vm::Value;

#[test]
fn get_method_from_handle_resolves_to_a_member() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("T", "H").unwrap();
    let m = holder.add_method(
        Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );
    let gmfh = module
        .import_well_known_method(WellKnownMethod::MethodBase(
            MethodBaseMethod::GetMethodFromHandle,
        ))
        .unwrap();

    // `ldtoken M; call GetMethodFromHandle; ret` — returns the MethodBase.
    let body = Emitter::build(move |e| {
        e.emit(Instruction::new(
            OpCode::Ldtoken,
            Operand::Token(MemberToken::Method(m.clone())),
        ));
        e.emit(Instruction::call(gmfh.clone()));
        e.ret();
    });

    // Modeled → a known member-ref value, rather than `Unknown` (eval → None).
    assert!(
        matches!(hao_vm::eval(&body, &[]), Some(Value::Native(_))),
        "GetMethodFromHandle should resolve to a member ref"
    );
}

#[test]
fn get_field_from_handle_resolves_to_a_member() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("T", "H").unwrap();
    let f = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "F",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let gffh = module
        .import_well_known_method(WellKnownMethod::FieldInfo(
            FieldInfoMethod::GetFieldFromHandle,
        ))
        .unwrap();

    let body = Emitter::build(move |e| {
        e.emit(Instruction::new(
            OpCode::Ldtoken,
            Operand::Token(MemberToken::Field(f.clone())),
        ));
        e.emit(Instruction::call(gffh.clone()));
        e.ret();
    });

    assert!(
        matches!(hao_vm::eval(&body, &[]), Some(Value::Native(_))),
        "GetFieldFromHandle should resolve to a member ref"
    );
}
