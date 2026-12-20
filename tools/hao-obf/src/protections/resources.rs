//! The resources protection: embedded-resource encryption.
//!
//! Each embedded manifest resource's bytes are xored with a position-dependent
//! key, and every `GetManifestResourceStream(string)` call is wrapped so the
//! returned stream is decrypted on the way out. The plaintext no longer sits in
//! the manifest.
//!
//! Opt-in (not in [`all`](crate::Obfuscator::all)): it only covers resources
//! read through a `GetManifestResourceStream` call *in this module*. Resources
//! read via `ResourceManager`/satellite assemblies (whose read happens in the
//! framework) are not wrapped, so enabling this blindly could break such apps.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::{MemoryStreamMethod, StreamMethod, SystemIoType};
use hao::prelude::*;

const READ_METHOD: &str = "GetManifestResourceStream";

/// The resource-encryption protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Resources {}

impl Resources {
    /// A resources protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for Resources {
    fn name(&self) -> &str {
        "resources"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let key = rng.next_u32() as u8;

        // Decide both preconditions BEFORE mutating anything: encrypting a
        // resource is only safe if a decryptor runs over it, and a decryptor is
        // only injected when there is a `GetManifestResourceStream` call in this
        // module to wrap. If either is missing, leave the module untouched —
        // encrypting without a wrapped read would corrupt the resource, and
        // wrapping a read with nothing encrypted would corrupt a plaintext read.
        let methods = cx.module.all_methods();
        let has_call = methods.iter().any(|m| {
            m.get()
                .body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(is_resource_read))
        });
        let has_embedded =
            cx.module.resources.iter().any(
                |r| matches!(&r.get().data, ResourceData::Embedded(bytes) if !bytes.is_empty()),
            );
        if !has_call || !has_embedded {
            return Ok(());
        }

        // Both hold: inject the decryptor, encrypt every embedded resource in
        // place (any of them is reachable by name through a wrapped read), then
        // wrap each read so the returned stream is decrypted.
        let decrypt = inject_decrypt(cx.module, key)?;

        for resource in &cx.module.resources {
            let mut r = resource.get_mut();
            if let ResourceData::Embedded(bytes) = &mut r.data {
                for (i, b) in bytes.iter_mut().enumerate() {
                    *b ^= key.wrapping_add(i as u8);
                }
            }
        }

        for method in &methods {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            let targets: Vec<usize> = (0..body.instructions.len())
                .rev()
                .filter(|&i| is_resource_read(&body.instructions[i]))
                .collect();
            for i in targets {
                body.insert(i + 1, [Instruction::call(decrypt.clone())]);
            }
        }
        Ok(())
    }
}

/// Whether an instruction calls `GetManifestResourceStream(string)`.
fn is_resource_read(instr: &Instruction) -> bool {
    if !matches!(instr.opcode, OpCode::Call | OpCode::Callvirt) {
        return false;
    }
    let Operand::Token(token) = &instr.operand else {
        return false;
    };
    let name = match token {
        MemberToken::MemberRef(m) => m.get().name.clone(),
        MemberToken::Method(m) => m.get().name.clone(),
        _ => return false,
    };
    name == READ_METHOD
        && token
            .method_sig()
            .is_some_and(|s| s.params.len() == 1 && s.params[0] == TypeSig::STRING)
}

/// Injects `HaoResources.Decrypt(Stream) -> Stream`.
fn inject_decrypt(module: &mut Module, key: u8) -> Result<Entry<Method>> {
    let bytes = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let stream_ty = module.import_well_known_type(SystemIoType::Stream)?;
    let stream = TypeSig::class(stream_ty);
    let mem_ty = module.import_well_known_type(SystemIoType::MemoryStream)?;
    let ms_ctor = module.import_well_known_method(MemoryStreamMethod::New)?;
    let ms_ctor_bytes = module.import_well_known_method(MemoryStreamMethod::NewBytes)?;
    let copy_to = module.import_well_known_method(StreamMethod::CopyTo)?;
    let to_array = module.import_well_known_method(MemoryStreamMethod::ToArray)?;

    // `XorBuf(buf)` xors the buffer in place with the baked key and returns it;
    // the loop is hand-emitted, so `Decrypt` reads as straight-line calls.
    let xor_body = Emitter::build(move |e| {
        let k = e.declare_local(TypeSig::INT32);
        let top = e.label();
        let done = e.label();
        e.ldc_i4(0).stloc(k);
        e.mark(top);
        e.ldloc(k)
            .ldarg(0)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .branch(OpCode::Bge, done);
        e.ldarg(0).ldloc(k);
        e.ldarg(0).ldloc(k).op(OpCode::Ldelem_U1);
        e.ldc_i4(key as i32)
            .ldloc(k)
            .op(OpCode::Add)
            .op(OpCode::Xor)
            .op(OpCode::Conv_U1);
        e.op(OpCode::Stelem_I1);
        e.ldloc(k).ldc_i4(1).op(OpCode::Add).stloc(k);
        e.branch(OpCode::Br, top);
        e.mark(done);
        e.ldarg(0).ret();
    });

    // Decrypt(stream): copy to a byte[], xor it, hand back a new stream. A null
    // argument returns null (the result local's zero value).
    let class = hao::dotnet_class! { &mut *module =>
        static class "".HaoResources {
            fn XorBuf(buf: { bytes.clone() }) -> { bytes.clone() } = xor_body;
            fn Decrypt(s: { stream.clone() }) -> { stream.clone() } = managed {
                types {
                    Mem: class(mem_ty),
                },
                methods {
                    new_ms: ctor ms_ctor,
                    new_ms_bytes: ctor ms_ctor_bytes,
                    copy_to: virtual copy_to,
                    to_array: virtual to_array,
                    xor: static XorBuf,
                },
                body {
                    if s {
                        let ms: Mem = new_ms();
                        s.copy_to(ms);
                        let buf: bytes = ms.to_array();
                        let dec: bytes = xor(buf);
                        result = new_ms_bytes(dec);
                    }
                },
            };
        }
    }?;

    let decrypt = class
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "Decrypt")
        .expect("Decrypt method")
        .clone();
    Ok(decrypt)
}
