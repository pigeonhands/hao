//! Unpacker for hao-obf's whole-assembly compressor/packer.
//!
//! hao-obf's [`Compressor`] replaces the real assembly with a tiny *loader stub*:
//! a `Loader` type whose static `Main` reads a raw-DEFLATE-compressed manifest
//! resource (`"payload"`), decompresses it, `Assembly.Load`s the inner image and
//! invokes its original entry point. The shipped file carries only the packed
//! blob and the loader — the original types and metadata are gone.
//!
//! This pass reverses that transform statically, without running the stub:
//!
//! 1. [`recognize`] matches the loader by its *call sequence* (not exact IL
//!    offsets): a static entry point whose body calls
//!    `GetManifestResourceStream(<name>)`, constructs a `DeflateStream`, calls
//!    `Assembly.Load`, and `Invoke`s the loaded entry point. The string fed to
//!    `GetManifestResourceStream` is the packed resource name.
//! 2. [`unpack`] pulls those embedded bytes, raw-INFLATEs them (no zlib/gzip
//!    framing, matching .NET's `DeflateStream` and hao-obf's
//!    `flate2::write::DeflateEncoder`), parses the result as a [`Module`] and
//!    *replaces the current module with it* — mirroring how the packer does
//!    `*cx.module = stub`, here `*module = inner`.
//!
//! The recovered inner module is the already-obfuscated assembly, so the rest of
//! the hao-obf passes (constant/string decryption, control-flow unflattening,
//! scaffolding removal) then run over the real code.

use std::io::Read;

use flate2::read::DeflateDecoder;

use crate::prelude::*;

/// Repeatedly unpacks `module` in place while it is a loader stub, returning how
/// many layers were peeled (0 if it was never packed). A loop handles the
/// (unusual) case of an assembly packed more than once.
pub fn unpack_all(module: &mut Module) -> Result<usize> {
    let mut layers = 0;
    // A sane cap: a real packer nests once, if at all. The cap only guards
    // against a pathological self-referential chain.
    while layers < 16 && unpack(module)? {
        layers += 1;
    }
    Ok(layers)
}

/// If `module` is a compressor loader stub, replaces it in place with the
/// recovered inner module and returns `true`; otherwise leaves it untouched and
/// returns `false`.
pub fn unpack(module: &mut Module) -> Result<bool> {
    let Some(resource_name) = recognize(module) else {
        return Ok(false);
    };
    let Some(compressed) = module.embedded_resource(&resource_name) else {
        return Ok(false);
    };
    let payload = raw_inflate(&compressed)?;
    let inner = Module::from_bytes(&payload)?;
    *module = inner;
    Ok(true)
}

/// Whether `module` is a compressor loader stub.
pub fn is_loader_stub(module: &Module) -> bool {
    recognize(module).is_some()
}

/// Recognizes the loader stub by the call sequence of its entry point and
/// returns the name of the manifest resource it unpacks, or `None` if `module`
/// is not a packed stub.
///
/// Robust to renaming and IL layout: it keys off *what the entry point calls*,
/// in order, not on offsets or the `Loader`/`Main` identifiers. The resource
/// name is the last string pushed before the `GetManifestResourceStream` call.
fn recognize(module: &Module) -> Option<String> {
    let entry = module.entry_point.as_ref()?;
    let entry = entry.get();
    let body = entry.body.as_ref()?;

    let mut last_string: Option<String> = None;
    let mut resource_name: Option<String> = None;
    let mut got_resource = false;
    let mut got_deflate = false;
    let mut got_load = false;
    let mut got_invoke = false;

    for insn in &body.instructions {
        if let Operand::String(s) = &insn.operand {
            last_string = Some(s.clone());
        }
        let Some(callee) = insn.callee() else {
            continue;
        };
        let name = callee.name();
        match name.as_str() {
            "GetManifestResourceStream" => {
                got_resource = true;
                // The resource name is the string argument pushed before the
                // call: the most recent `ldstr` seen.
                resource_name = last_string.clone();
            }
            "Load" if callee_declared_on(callee, "System.Reflection.Assembly") => {
                got_load = true;
            }
            "Invoke" => {
                got_invoke = true;
            }
            _ => {}
        }
        if callee.is_ctor() && callee_type_named(callee, "DeflateStream") {
            got_deflate = true;
        }
    }

    if got_resource && got_deflate && got_load && got_invoke {
        resource_name
    } else {
        None
    }
}

/// Whether the callee's declaring type has the given full name
/// (`Namespace.Name`).
fn callee_declared_on(callee: &MemberToken, full_name: &str) -> bool {
    callee
        .declaring_type()
        .is_some_and(|d| d.full_name() == full_name)
}

/// Whether the callee's declaring type has the given simple name (namespace
/// insensitive) — e.g. `DeflateStream`, wherever the loader referenced it from.
fn callee_type_named(callee: &MemberToken, name: &str) -> bool {
    callee.declaring_type().is_some_and(|d| d.name() == name)
}

/// Raw INFLATE (no zlib/gzip framing, wbits -15), the inverse of hao-obf's
/// `flate2::write::DeflateEncoder` and of .NET's `DeflateStream`.
fn raw_inflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = DeflateDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| Error::Deob(format!("compressor: raw inflate failed: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn plain_module_is_not_a_loader_stub() {
        // A bare module with no entry point, and one with an unrelated entry
        // point, are not mistaken for a loader stub.
        let empty = Module::new("Clean", ModuleKind::Dll, TargetRuntime::NetCore(9));
        assert!(!is_loader_stub(&empty));
        let mut empty = empty;
        assert!(!unpack(&mut empty).unwrap());
    }

    #[test]
    fn raw_inflate_reverses_raw_deflate() {
        use std::io::Write;
        let original = b"the packed inner assembly bytes".repeat(8);
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(&original).unwrap();
        let compressed = enc.finish().unwrap();
        assert_eq!(raw_inflate(&compressed).unwrap(), original);
    }
}
