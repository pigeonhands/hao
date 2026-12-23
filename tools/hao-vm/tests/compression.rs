//! `System.IO.Compression` decompression folding: IL that inflates a
//! `DeflateStream`/`GZipStream` over a known buffer must fold to the concrete
//! decompressed bytes, so an obfuscator's compressed-constant decoder resolves
//! statically.
#![cfg(feature = "compression")]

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
    Value::byte_array(bytes)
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
/// `  var o = new MemoryStream(); var s = new MemoryStream(c);`
/// `  s.ReadByte(); // header_length times`
/// `  new <Codec>Stream(s, Decompress).CopyTo(o);`
/// `  return o.ToArray(); }`
/// where `ctor` is the decompressing-stream constructor to use.
fn inflate_after_header(
    ctor: WellKnownMethod,
    header_length: usize,
    source: Value,
) -> Option<Value> {
    let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let ms_bytes = module
        .import_well_known_method(WellKnownMethod::MemoryStream(MemoryStreamMethod::NewBytes))
        .unwrap();
    let ms_empty = module
        .import_well_known_method(WellKnownMethod::MemoryStream(MemoryStreamMethod::New))
        .unwrap();
    let decompressor = module.import_well_known_method(ctor).unwrap();
    let read_byte = module
        .import_well_known_method(WellKnownMethod::Stream(StreamMethod::ReadByte))
        .unwrap();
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
        for _ in 0..header_length {
            e.dup();
            e.callvirt(read_byte.clone());
            e.pop();
        }
        e.ldc_i4(0); // CompressionMode.Decompress
        e.newobj(decompressor.clone());
        e.ldloc(out);
        e.callvirt(copy_to.clone());
        e.ldloc(out);
        e.callvirt(to_array.clone());
        e.ret();
    });

    eval(&body, &[source])
}

/// The bytes `ctor` inflates `compressed` to.
fn inflate_via(ctor: WellKnownMethod, compressed: &[u8]) -> Vec<u8> {
    result_bytes(inflate_after_header(ctor, 0, byte_array(compressed)))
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

#[test]
fn inflating_starts_at_the_streams_position() {
    let with_header = |compressed: &[u8]| byte_array(&[&[1, 2, 3], compressed].concat());
    let deflate = WellKnownMethod::DeflateStream(DeflateStreamMethod::New);
    assert_eq!(
        result_bytes(inflate_after_header(deflate, 3, with_header(DEFLATE))),
        PLAIN
    );
    let gzip = WellKnownMethod::GZipStream(GZipStreamMethod::New);
    assert_eq!(
        result_bytes(inflate_after_header(gzip, 3, with_header(GZIP))),
        PLAIN
    );
}

#[test]
fn a_compressed_byte_the_run_doesnt_know_isnt_read_as_zero() {
    // The first byte of a stored block's text: as zero it inflates to
    // another text, not to an error.
    let stored = [1, 2, 0, 0xFD, 0xFF, b'h', b'i'];
    let source = byte_array(&stored);
    let Value::Array(items) = &source else {
        unreachable!()
    };
    items.borrow_mut()[5] = Value::Unknown;
    let deflate = WellKnownMethod::DeflateStream(DeflateStreamMethod::New);
    let inflated = inflate_after_header(deflate, 0, source);
    assert!(!matches!(&inflated, Some(Value::Array(_))), "{inflated:?}");
    assert_eq!(inflate_via(deflate, &stored), b"hi");
}
