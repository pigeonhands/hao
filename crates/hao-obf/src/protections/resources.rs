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
    let stream = module.corlib_type(("System.IO", "Stream"))?;
    let stream_sig = TypeSig::class(stream.clone());
    let mem_stream = module.corlib_type(("System.IO", "MemoryStream"))?;
    let mem_sig = TypeSig::class(mem_stream.clone());
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));

    let ms_ctor = module.import_method_on(
        &mem_stream,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![]),
    )?;
    let ms_ctor_bytes = module.import_method_on(
        &mem_stream,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![byte_array.clone()]),
    )?;
    let copy_to = module.import_method_on(
        &stream,
        "CopyTo",
        MethodSig::new_instance(TypeSig::VOID, vec![stream_sig.clone()]),
    )?;
    let to_array = module.import_method_on(
        &mem_stream,
        "ToArray",
        MethodSig::new_instance(byte_array.clone(), vec![]),
    )?;

    let class = module.add_static_class("", DECODER_TYPE)?;
    let byte_array2 = byte_array.clone();
    let body = Emitter::build(move |e| {
        let ms = e.declare_local(mem_sig);
        let buf = e.declare_local(byte_array2);
        let k = e.declare_local(TypeSig::INT32);

        // if (arg0 == null) return null;
        let not_null = e.label();
        e.ldarg(0).branch(OpCode::Brtrue, not_null);
        e.op(OpCode::Ldnull).ret();
        e.mark(not_null);

        // ms = new MemoryStream(); arg0.CopyTo(ms);
        e.emit(Instruction::newobj(ms_ctor)).stloc(ms);
        e.ldarg(0).ldloc(ms).emit(Instruction::callvirt(copy_to));
        // buf = ms.ToArray();
        e.ldloc(ms).emit(Instruction::callvirt(to_array)).stloc(buf);

        // for (k = 0; k < buf.Length; k++) buf[k] ^= (byte)(key + k);
        e.ldc_i4(0).stloc(k);
        let top = e.label();
        let done = e.label();
        e.mark(top);
        e.ldloc(k)
            .ldloc(buf)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .branch(OpCode::Bge, done);
        e.ldloc(buf).ldloc(k);
        e.ldloc(buf).ldloc(k).op(OpCode::Ldelem_U1);
        e.ldc_i4(key as i32)
            .ldloc(k)
            .op(OpCode::Add)
            .op(OpCode::Xor)
            .op(OpCode::Conv_U1);
        e.op(OpCode::Stelem_I1);
        e.ldloc(k).ldc_i4(1).op(OpCode::Add).stloc(k);
        e.branch(OpCode::Br, top);
        e.mark(done);

        // return new MemoryStream(buf);
        e.ldloc(buf).emit(Instruction::newobj(ms_ctor_bytes)).ret();
    });

    Ok(class.add_method(
        Method::public_static(
            "Decrypt",
            MethodSig::new_static(stream_sig.clone(), vec![stream_sig]),
        )
        .with_body(body),
    ))
}
