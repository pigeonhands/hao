//! `System.IO.Compression` decompression folding: IL that inflates a
//! `DeflateStream`/`GZipStream` over a known buffer must fold to the concrete
//! decompressed bytes, so an obfuscator's compressed-constant decoder resolves
//! statically.
#![cfg(feature = "compression")]

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::Emitter;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    DeflateStreamMethod, GZipStreamMethod, MemoryStreamMethod, StreamMethod, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{eval, Value};

/// The plaintext our fixtures decompress back to.
const PLAIN: &[u8] =
    b"hello, hao-vm decompression! hello, hao-vm decompression! hello, hao-vm decompression! ";

/// Raw DEFLATE (RFC 1951) of [`PLAIN`], as `DeflateStream` consumes.
const DEFLATE: &[u8] = &[
    203, 72, 205, 201, 201, 215, 81, 200, 72, 204, 215, 45, 203, 85, 72, 73, 77, 206, 207, 45, 40,
    74, 45, 46, 206, 204, 207, 83, 84, 200, 32, 91, 18, 0,
];

/// gzip (RFC 1952) of [`PLAIN`], as `GZipStream` consumes.
const GZIP: &[u8] = &[
    31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 72, 205, 201, 201, 215, 81, 200, 72, 204, 215, 45, 203,
    85, 72, 73, 77, 206, 207, 45, 40, 74, 45, 46, 206, 204, 207, 83, 84, 200, 32, 91, 18, 0, 86,
    25, 37, 69, 87, 0, 0, 0,
];

/// A `byte[]` [`Value`] seeded as the method argument.
fn byte_array(bytes: &[u8]) -> Value {
    Value::Array(Rc::new(RefCell::new(
        bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
    )))
}

/// The bytes behind a folded `byte[]` result.
fn result_bytes(v: Option<Value>) -> Vec<u8> {
    match v {
        Some(Value::Array(a)) => a
            .borrow()
            .iter()
            .map(|x| x.as_i32().unwrap() as u8)
            .collect(),
        other => panic!("expected a byte[] result, got {other:?}"),
    }
}

/// Builds and evaluates:
/// `byte[] Inflate(byte[] c) {`
/// `  var o = new MemoryStream();`
/// `  new <Codec>Stream(new MemoryStream(c), Decompress).CopyTo(o);`
/// `  return o.ToArray(); }`
/// where `ctor` is the decompressing-stream constructor to use.
fn inflate_via(ctor: WellKnownMethod, compressed: &[u8]) -> Vec<u8> {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let ms_bytes = module
        .import_well_known_method(WellKnownMethod::MemoryStream(MemoryStreamMethod::NewBytes))
        .unwrap();
    let ms_empty = module
        .import_well_known_method(WellKnownMethod::MemoryStream(MemoryStreamMethod::New))
        .unwrap();
    let decompressor = module.import_well_known_method(ctor).unwrap();
    let copy_to = module
        .import_well_known_method(WellKnownMethod::Stream(StreamMethod::CopyTo))
        .unwrap();
    let to_array = module
        .import_well_known_method(WellKnownMethod::MemoryStream(MemoryStreamMethod::ToArray))
        .unwrap();

    let body = Emitter::build(move |e| {
        let out = e.declare_local(TypeSig::OBJECT);
        e.newobj(ms_empty.clone());
        e.stloc(out);
        e.ldarg(0);
        e.newobj(ms_bytes.clone());
        e.ldc_i4(0); // CompressionMode.Decompress
        e.newobj(decompressor.clone());
        e.ldloc(out);
        e.callvirt(copy_to.clone());
        e.ldloc(out);
        e.callvirt(to_array.clone());
        e.ret();
    });

    result_bytes(eval(&body, &[byte_array(compressed)]))
}

#[test]
fn deflate_stream_inflates_to_the_known_bytes() {
    assert_eq!(
        inflate_via(
            WellKnownMethod::DeflateStream(DeflateStreamMethod::New),
            DEFLATE,
        ),
        PLAIN
    );
}

#[test]
fn gzip_stream_inflates_to_the_known_bytes() {
    assert_eq!(
        inflate_via(WellKnownMethod::GZipStream(GZipStreamMethod::New), GZIP),
        PLAIN
    );
}
