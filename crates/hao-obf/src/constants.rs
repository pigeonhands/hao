//! The constants protection: string encryption.
//!
//! Each `ldstr "s"` is replaced with `ldstr "<encoded>"; call Decode(string)`,
//! where `Decode` is a single injected method. The plaintext no longer appears
//! as a literal; the encoded literal is the UTF-8 bytes of the string, each xored
//! with a position-dependent key and stored one byte per `char`.
//!
//! This is the default own-format: a light, dependency-free transform whose main
//! effect is pulling every literal through a decoder. A stronger keystream and a
//! compressed/encrypted blob (for byte-level parity with other tools) are
//! feature-gated follow-ups.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// The name of the injected string-decoder type.
const DECODER_TYPE: &str = "HaoStrings";
/// The name of the injected decoder method.
const DECODER_METHOD: &str = "Decode";

/// The string-encryption protection.
#[derive(Debug, Clone, Default)]
pub struct Constants {
    _private: (),
}

impl Constants {
    /// A constants protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Protection for Constants {
    fn name(&self) -> &str {
        "constants"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let key = rng.next_u32() as u8;

        // Snapshot the methods to process before injecting the decoder, so the
        // decoder itself is never processed.
        let methods = cx.module.all_methods();

        // Only inject (and rewrite) if there is at least one non-empty literal.
        let has_literals = methods.iter().any(|m| {
            m.get().body.as_ref().is_some_and(|b| {
                b.instructions
                    .iter()
                    .any(|i| matches!(&i.operand, Operand::String(s) if !s.is_empty()))
            })
        });
        if !has_literals {
            return Ok(());
        }

        let decode = inject_decoder(cx.module, key)?;

        for method in &methods {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            // Indices of non-empty string literals, descending so insertions
            // don't shift the indices still to process.
            let targets: Vec<usize> = body
                .instructions
                .iter()
                .enumerate()
                .rev()
                .filter_map(|(i, instr)| match &instr.operand {
                    Operand::String(s) if !s.is_empty() => Some(i),
                    _ => None,
                })
                .collect();
            for i in targets {
                let Operand::String(s) = &body.instructions[i].operand else {
                    continue;
                };
                let encoded = encode(s, key);
                body.instructions[i].operand = Operand::String(encoded);
                body.insert(i + 1, [Instruction::call(decode.clone())]);
            }
        }
        Ok(())
    }
}

/// Encodes `s` as the literal the decoder reverses: UTF-8 bytes, each xored with
/// `key + position` (mod 256), one byte per `char`.
fn encode(s: &str, key: u8) -> String {
    s.as_bytes()
        .iter()
        .enumerate()
        .map(|(i, &b)| (b ^ key.wrapping_add(i as u8)) as char)
        .collect()
}

/// Injects the decoder type and method, returning the method. Idempotent.
fn inject_decoder(module: &mut Module, key: u8) -> Result<Entry<Method>> {
    if let Some(existing) = module
        .all_types()
        .iter()
        .find(|t| t.get().name == DECODER_TYPE)
        .and_then(|t| t.get().find_method(DECODER_METHOD))
    {
        return Ok(existing);
    }

    let string_ty = module.corlib_type(SystemType::String)?;
    let get_length = module.import_method_on(
        &string_ty,
        "get_Length",
        MethodSig::new_instance(TypeSig::INT32, vec![]),
    )?;
    let get_chars = module.import_method_on(
        &string_ty,
        "get_Chars",
        MethodSig::new_instance(TypeSig::CHAR, vec![TypeSig::INT32]),
    )?;
    let byte_ty = module.corlib_type(("System", "Byte"))?;
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let encoding_ty = module.corlib_type(("System.Text", "Encoding"))?;
    let get_utf8 = module.import_method_on(
        &encoding_ty,
        "get_UTF8",
        MethodSig::new_static(TypeSig::class(encoding_ty.clone()), vec![]),
    )?;
    let get_string = module.import_method_on(
        &encoding_ty,
        "GetString",
        MethodSig::new_instance(TypeSig::STRING, vec![byte_array.clone()]),
    )?;

    let class = module.add_static_class("", DECODER_TYPE)?;

    let body = Emitter::build(|e| {
        let buf = e.declare_local(byte_array.clone());
        let k = e.declare_local(TypeSig::INT32);

        // buf = new byte[arg0.Length];
        e.ldarg(0).emit(Instruction::callvirt(get_length));
        e.emit(Instruction::new(
            OpCode::Newarr,
            Operand::Token(byte_ty.into()),
        ));
        e.stloc(buf);
        e.ldc_i4(0).stloc(k);

        let top = e.label();
        let done = e.label();
        e.mark(top);
        // if k >= buf.Length goto done
        e.ldloc(k)
            .ldloc(buf)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .branch(OpCode::Bge, done);
        // buf[k] = (byte)(arg0[k] ^ (key + k));
        e.ldloc(buf).ldloc(k);
        e.ldarg(0).ldloc(k).emit(Instruction::callvirt(get_chars));
        e.ldc_i4(key as i32)
            .ldloc(k)
            .op(OpCode::Add)
            .op(OpCode::Xor)
            .op(OpCode::Conv_U1);
        e.op(OpCode::Stelem_I1);
        // k++
        e.ldloc(k).ldc_i4(1).op(OpCode::Add).stloc(k);
        e.branch(OpCode::Br, top);
        e.mark(done);
        // return Encoding.UTF8.GetString(buf);
        e.emit(Instruction::call(get_utf8));
        e.ldloc(buf).emit(Instruction::callvirt(get_string));
        e.ret();
    });

    let decode = class.add_method(
        Method::public_static(
            DECODER_METHOD,
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
        )
        .with_body(body),
    );
    Ok(decode)
}
