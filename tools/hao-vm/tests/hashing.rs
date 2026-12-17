//! `System.Security.Cryptography` hashing folds: IL that hashes a known buffer
//! must collapse to the concrete digest, whether through the static `HashData`
//! shortcut or the `Create()` + `ComputeHash` instance pair.
#![cfg(feature = "hashing")]

use hao::dotnet::il::Emitter;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::{HashAlgorithmMethod, Sha1Method, Sha256Method, WellKnownMethod};
use hao::prelude::*;
use hao_vm::{eval, Value};

const INPUT: &[u8] = b"hao-vm hashing intrinsic";

const SHA256: &[u8] = &[
    109, 176, 248, 179, 241, 84, 150, 131, 44, 118, 169, 12, 110, 179, 205, 251, 26, 50, 171, 176,
    168, 216, 181, 117, 156, 81, 143, 162, 93, 163, 192, 251,
];

const SHA1: &[u8] = &[
    222, 40, 179, 96, 134, 134, 80, 157, 192, 140, 240, 233, 131, 82, 47, 254, 161, 82, 87, 177,
];

fn byte_array(bytes: &[u8]) -> Value {
    Value::byte_array(bytes)
}

fn result_bytes(v: Option<Value>) -> Vec<u8> {
    match v {
        Some(Value::Array(a)) => a
            .borrow()
            .iter()
            .map(|x| x.as_i32().unwrap() as u8)
            .collect(),
        other => panic!("expected a byte[] digest, got {other:?}"),
    }
}

#[test]
fn sha256_hashdata_folds_to_the_known_digest() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let hash_data = module
        .import_well_known_method(WellKnownMethod::Sha256(Sha256Method::HashData))
        .unwrap();
    // `return SHA256.HashData(arg0);`
    let body = Emitter::build(move |e| {
        e.ldarg(0);
        e.call(hash_data.clone());
        e.ret();
    });
    assert_eq!(result_bytes(eval(&body, &[byte_array(INPUT)])), SHA256);
}

#[test]
fn sha1_hashdata_folds_to_the_known_digest() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let hash_data = module
        .import_well_known_method(WellKnownMethod::Sha1(Sha1Method::HashData))
        .unwrap();
    let body = Emitter::build(move |e| {
        e.ldarg(0);
        e.call(hash_data.clone());
        e.ret();
    });
    assert_eq!(result_bytes(eval(&body, &[byte_array(INPUT)])), SHA1);
}

#[test]
fn create_then_computehash_folds_to_the_known_digest() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let create = module
        .import_well_known_method(WellKnownMethod::Sha256(Sha256Method::Create))
        .unwrap();
    let compute = module
        .import_well_known_method(WellKnownMethod::HashAlgorithm(
            HashAlgorithmMethod::ComputeHash,
        ))
        .unwrap();
    // `return SHA256.Create().ComputeHash(arg0);`
    let body = Emitter::build(move |e| {
        e.call(create.clone());
        e.ldarg(0);
        e.callvirt(compute.clone());
        e.ret();
    });
    assert_eq!(result_bytes(eval(&body, &[byte_array(INPUT)])), SHA256);
}

#[test]
fn a_buffer_with_an_unknown_byte_has_no_digest() {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let hash_data = module
        .import_well_known_method(WellKnownMethod::Sha256(Sha256Method::HashData))
        .unwrap();
    let body = Emitter::build(move |e| {
        e.ldarg(0);
        e.call(hash_data.clone());
        e.ret();
    });
    let input = Value::array(
        Some(TypeSig::Primitive(PrimitiveType::U1)),
        vec![Value::I32(1), Value::Unknown],
    );
    let result = eval(&body, &[input]);
    assert!(!matches!(result, Some(Value::Array(_))), "{result:?}");
}
