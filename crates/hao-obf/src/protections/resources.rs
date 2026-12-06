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

const DECODER_TYPE: &str = "HaoResources";
const READ_METHOD: &str = "GetManifestResourceStream";

/// The resource-encryption protection.
#[derive(Debug, Clone, Default)]
pub struct Resources {
    _private: (),
}

impl Resources {
    /// A resources protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Protection for Resources {
    fn name(&self) -> &str {
        "resources"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let key = rng.next_u32() as u8;

        // Encrypt every embedded resource in place.
        let mut encrypted = 0usize;
        for resource in &cx.module.resources {
            let mut r = resource.get_mut();
            if let ResourceData::Embedded(bytes) = &mut r.data {
                if !bytes.is_empty() {
                    for (i, b) in bytes.iter_mut().enumerate() {
                        *b ^= key.wrapping_add(i as u8);
                    }
                    encrypted += 1;
                }
            }
        }
        if encrypted == 0 {
            return Ok(());
        }

        // Find GetManifestResourceStream(string) call sites.
        let methods = cx.module.all_methods();
        let has_call = methods.iter().any(|m| {
            m.get()
                .body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(is_resource_read))
        });
        if !has_call {
            return Ok(());
        }

        let decrypt = inject_decrypt(cx.module, key)?;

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
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let stream_ty = module.import_well_known_type(SystemIoType::Stream)?;
    let stream_sig = TypeSig::class(stream_ty);
    let mem_ty = module.import_well_known_type(SystemIoType::MemoryStream)?;

    let ms_ctor = module.import_well_known_method(MemoryStreamMethod::New)?;
    let ms_ctor_bytes = module.import_well_known_method(MemoryStreamMethod::NewBytes)?;
    let copy_to = module.import_well_known_method(StreamMethod::CopyTo)?;
    let to_array = module.import_well_known_method(MemoryStreamMethod::ToArray)?;

    let class = module.add_static_class("", DECODER_TYPE)?;

    // `XorBuf(buf)` xors the buffer in place with the position-dependent key
    // and returns it. The loop is hand-emitted so `Decrypt` stays straight-line.
    let xor = {
        let ba = byte_array.clone();
        class.add_method(
            Method::public_static("XorBuf", MethodSig::new_static(ba.clone(), vec![ba])).with_body(
                Emitter::build(move |e| {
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
                }),
            ),
        )
    };

    // Decrypt(stream): copy to a byte[], xor it, hand back a new stream.
    // A null argument returns null (the result local's zero value).
    let bytes = byte_array;
    let stream = stream_sig.clone();
    let body = hao::managed_body! {
        types {
            Mem: class(mem_ty),
        },
        methods {
            new_ms: ctor ms_ctor,
            new_ms_bytes: ctor ms_ctor_bytes,
            copy_to: virtual copy_to,
            to_array: virtual to_array,
            xor: static MemberToken::Method(xor.clone()),
        },
        params(s: stream),
        result: stream,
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

    Ok(class.add_method(
        Method::public_static(
            "Decrypt",
            MethodSig::new_static(stream_sig.clone(), vec![stream_sig]),
        )
        .with_body(body),
    ))
}
