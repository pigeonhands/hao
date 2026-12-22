//! Removing what nothing uses must keep everything that is still named. Each
//! test builds a console program that names something in an unusual place,
//! removes its unreachable types, and checks it still loads and prints the
//! same.

mod support;

use hao::dotnet::il::Emitter;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use support::program::{transform_and_compare, Program};

/// ```text
/// class Marker {}                                   // internal
/// static int Seven(object o) => 7;
/// Main: print(((delegate*<Marker, int>)&Seven)(null));          // 7
/// ```
///
/// `Marker` is named only by the signature of the indirect call.
fn type_named_only_by_an_indirect_call() -> Module {
    let mut program = Program::new("CalliOnly");
    let object = program.module.corlib_type(SystemType::Object).unwrap();
    let marker = program.module.add_type(TypeDef::new(
        TypeAttributes::NotPublic,
        "CalliOnly",
        "Marker",
        Some(object),
    ));
    let seven = program.add_static(
        "Seven",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
        Emitter::build(|e| {
            e.ldc_i4(7).ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldnull().ldftn(seven.clone());
        e.calli(MethodSig::new_static(
            TypeSig::INT32,
            vec![TypeSig::Class(TypeDefOrRef::TypeDef(marker.clone()))],
        ));
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_type_named_only_by_an_indirect_call_signature_is_kept() {
    let clean = transform_and_compare("CalliOnly", type_named_only_by_an_indirect_call, |module| {
        hao_deob::remove_unreachable_types(module);
    });
    assert!(
        clean.all_types().iter().any(|ty| ty.get().name == "Marker"),
        "the indirect call's signature still names Marker"
    );
}
