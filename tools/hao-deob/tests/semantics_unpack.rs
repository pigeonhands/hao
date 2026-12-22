//! A module that only looks packed must come through deobfuscation as it
//! went in.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{AssemblyMethod, DeflateStreamMethod, MethodBaseMethod};
use hao::prelude::*;
use support::program::{deobfuscate_and_compare, Program};

/// ```text
/// Main: int key = 0x1234; _ = key & 0xff;
///       if (Never() != 0) {
///           var packed = new DeflateStream(
///               Assembly.GetExecutingAssembly().GetManifestResourceStream("payload"),
///               CompressionMode.Decompress);
///           Assembly.Load((byte[])null).EntryPoint.Invoke(null, null);
///       }
///       print(7);
/// ```
///
/// with a `payload` resource that is no compressed module: the calls of a
/// loader stub, in a program that is not one.
fn program_shaped_like_a_loader() -> Module {
    let mut program = Program::new("NotPacked");
    let mut import =
        |method: WellKnownMethod| program.module.import_well_known_method(method).unwrap();
    let executing = import(AssemblyMethod::GetExecutingAssembly.into());
    let resource_stream = import(AssemblyMethod::GetManifestResourceStream.into());
    let load = import(AssemblyMethod::LoadBytes.into());
    let entry_point = import(AssemblyMethod::GetEntryPoint.into());
    let invoke = import(MethodBaseMethod::Invoke.into());
    let deflate = import(DeflateStreamMethod::New.into());
    program.module.add_embedded_resource(
        "payload",
        ManifestResourceFlags::Private,
        b"neither encrypted nor compressed".to_vec(),
    );
    let never = program.add_static(
        "Never",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldc_i4(0).ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        let key = e.declare_local(TypeSig::INT32);
        let skip = e.label();
        e.ldc_i4(0x1234).stloc(key);
        e.ldloc(key).ldc_i4(0xff).op(OpCode::And).pop();
        e.call(never.clone()).branch(OpCode::Brfalse, skip);
        e.call(executing.clone()).ldstr("payload");
        e.callvirt(resource_stream.clone());
        e.ldc_i4(0).newobj(deflate.clone()).pop();
        e.ldnull().call(load.clone());
        e.callvirt(entry_point.clone());
        e.ldnull().ldnull().callvirt(invoke.clone()).pop();
        e.mark(skip);
        e.ldc_i4(7).call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_program_shaped_like_a_loader_is_not_unpacked() {
    assert!(hao_deob::engine::compressor::is_loader_stub(
        &program_shaped_like_a_loader()
    ));
    deobfuscate_and_compare("NotPacked", program_shaped_like_a_loader);
}
