//! The constants protection: string and numeric literal encryption.
//!
//! Each eligible literal is replaced with `ldstr "<encoded>"; call Decode…`,
//! where the decoders are injected methods. The encoded literal is the value's
//! bytes (UTF-8 for strings, little-endian for numbers), each xored with a
//! position-dependent key and stored one byte per `char`.
//!
//! Strings and full-width numeric literals (`ldc.i4`, `ldc.i4.s`, `ldc.i8`,
//! `ldc.r4`, `ldc.r8`) are handled. The tiny implied forms (`ldc.i4.0`..`.8`,
//! `.m1`) are left alone (low value), and array initializers are a follow-up.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::{BitConverterMethod, BufferMethod, SystemType};
use hao::prelude::*;

/// The type that holds the injected decoder methods.
const DECODER_TYPE: &str = "HaoStrings";

/// The string, number and array-initializer encryption protection.
#[derive(Debug, Clone)]
pub struct Constants {
    /// Encrypt string literals (`ldstr`).
    pub strings: bool,
    /// Encrypt full-width numeric literals (`ldc.i4/i8/r4/r8`).
    pub numbers: bool,
    /// Encrypt array-initializer blobs (`RuntimeHelpers.InitializeArray`).
    pub arrays: bool,
}

impl Default for Constants {
    fn default() -> Self {
        Self {
            strings: true,
            numbers: true,
            arrays: true,
        }
    }
}

impl Constants {
    /// A constants protection with default settings (strings, numbers, arrays).
    pub fn new() -> Self {
        Self::default()
    }
}

/// What kind of literal a call site holds, and the value's raw little-endian /
/// UTF-8 bytes.
enum Literal {
    Str(String),
    I4(i32),
    I8(i64),
    R4(f32),
    R8(f64),
}

impl Literal {
    /// The bytes that get encoded into the literal.
    fn bytes(&self) -> Vec<u8> {
        match self {
            Literal::Str(s) => s.as_bytes().to_vec(),
            Literal::I4(v) => v.to_le_bytes().to_vec(),
            Literal::I8(v) => v.to_le_bytes().to_vec(),
            Literal::R4(v) => v.to_le_bytes().to_vec(),
            Literal::R8(v) => v.to_le_bytes().to_vec(),
        }
    }
}

/// The injected decoder methods.
struct Decoders {
    string: Option<Entry<Method>>,
    i4: Option<Entry<Method>>,
    i8: Option<Entry<Method>>,
    r4: Option<Entry<Method>>,
    r8: Option<Entry<Method>>,
    array: Option<Entry<Method>>,
}

impl Decoders {
    /// The decoder method for `literal`.
    fn for_literal(&self, literal: &Literal) -> Option<Entry<Method>> {
        match literal {
            Literal::Str(_) => self.string.clone(),
            Literal::I4(_) => self.i4.clone(),
            Literal::I8(_) => self.i8.clone(),
            Literal::R4(_) => self.r4.clone(),
            Literal::R8(_) => self.r8.clone(),
        }
    }
}

impl Protection for Constants {
    fn name(&self) -> &str {
        "constants"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let key = rng.next_u32() as u8;

        let methods = cx.module.all_methods();

        // What needs encrypting?
        let mut any_string = false;
        let mut any_number = false;
        for method in &methods {
            if let Some(body) = method.get().body.as_ref() {
                for instr in &body.instructions {
                    match self.classify(instr) {
                        Some(Literal::Str(_)) => any_string = true,
                        Some(_) => any_number = true,
                        None => {}
                    }
                }
            }
        }
        let any_array = self.arrays
            && methods.iter().any(|m| {
                m.get()
                    .body
                    .as_ref()
                    .is_some_and(|b| b.instructions.iter().any(is_initialize_array))
            });
        if !any_string && !any_number && !any_array {
            return Ok(());
        }

        let decoders = inject_decoders(cx.module, key, any_string, any_number, any_array)?;

        // Encrypt each array-initializer field once.
        if any_array {
            let mut seen: Vec<Entry<Field>> = Vec::new();
            for method in &methods {
                let md = method.get();
                let Some(body) = md.body.as_ref() else {
                    continue;
                };
                for field in init_array_fields(&body.instructions) {
                    if seen.iter().any(|f| Entry::ptr_eq(f, &field)) {
                        continue;
                    }
                    seen.push(field.clone());
                    if let Some(bytes) = field.get_mut().initial_value.as_mut() {
                        for (i, b) in bytes.iter_mut().enumerate() {
                            *b ^= key.wrapping_add(i as u8);
                        }
                    }
                }
            }
        }

        for method in &methods {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            // Descending, so insertions don't shift indices still to process.
            let targets: Vec<usize> = (0..body.instructions.len()).rev().collect();
            for i in targets {
                if let Some(literal) = self.classify(&body.instructions[i]) {
                    if let Some(decode) = decoders.for_literal(&literal) {
                        let encoded = encode(&literal.bytes(), key);
                        body.instructions[i] = Instruction::ldstr(encoded);
                        body.insert(i + 1, [Instruction::call(decode)]);
                    }
                } else if is_initialize_array(&body.instructions[i]) {
                    if let Some(decode) = &decoders.array {
                        // After InitializeArray the array is on the stack;
                        // DecodeArray decrypts it in place and returns it.
                        body.insert(i + 1, [Instruction::call(decode.clone())]);
                    }
                }
            }
        }
        Ok(())
    }
}

impl Constants {
    /// Classifies an instruction as an encryptable literal, honoring config.
    fn classify(&self, instr: &Instruction) -> Option<Literal> {
        match (instr.opcode, &instr.operand) {
            (OpCode::Ldstr, Operand::String(s)) if self.strings && !s.is_empty() => {
                Some(Literal::Str(s.clone()))
            }
            (OpCode::Ldc_I4 | OpCode::Ldc_I4_S, Operand::Int32(v)) if self.numbers => {
                Some(Literal::I4(*v))
            }
            (OpCode::Ldc_I8, Operand::Int64(v)) if self.numbers => Some(Literal::I8(*v)),
            (OpCode::Ldc_R4, Operand::Float32(v)) if self.numbers => Some(Literal::R4(*v)),
            (OpCode::Ldc_R8, Operand::Float64(v)) if self.numbers => Some(Literal::R8(*v)),
            _ => None,
        }
    }
}

/// Encodes `bytes` as the literal the decoder reverses: each byte xored with
/// `key + position` (mod 256), one byte per `char`.
fn encode(bytes: &[u8], key: u8) -> String {
    bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| (b ^ key.wrapping_add(i as u8)) as char)
        .collect()
}

/// Injects the shared `decode_bytes` core plus the requested typed decoders.
fn inject_decoders(
    module: &mut Module,
    key: u8,
    strings: bool,
    numbers: bool,
    arrays: bool,
) -> Result<Decoders> {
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

    let class = module.add_static_class("", DECODER_TYPE)?;

    // decode_bytes(string) -> byte[]
    let decode_bytes = {
        let local_ty = byte_array.clone();
        let body = Emitter::build(move |e| {
            let buf = e.declare_local(local_ty);
            let k = e.declare_local(TypeSig::INT32);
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
            e.ldloc(k)
                .ldloc(buf)
                .op(OpCode::Ldlen)
                .op(OpCode::Conv_I4)
                .branch(OpCode::Bge, done);
            e.ldloc(buf).ldloc(k);
            e.ldarg(0).ldloc(k).emit(Instruction::callvirt(get_chars));
            e.ldc_i4(key as i32)
                .ldloc(k)
                .op(OpCode::Add)
                .op(OpCode::Xor)
                .op(OpCode::Conv_U1);
            e.op(OpCode::Stelem_I1);
            e.ldloc(k).ldc_i4(1).op(OpCode::Add).stloc(k);
            e.branch(OpCode::Br, top);
            e.mark(done);
            e.ldloc(buf).ret();
        });
        class.add_method(
            Method::public_static(
                "decode_bytes",
                MethodSig::new_static(byte_array.clone(), vec![TypeSig::STRING]),
            )
            .with_body(body),
        )
    };

    let string = if strings {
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
        let decode_bytes = decode_bytes.clone();
        let body = Emitter::build(move |e| {
            e.emit(Instruction::call(get_utf8));
            e.ldarg(0).emit(Instruction::call(decode_bytes));
            e.emit(Instruction::callvirt(get_string));
            e.ret();
        });
        Some(
            class.add_method(
                Method::public_static(
                    "Decode",
                    MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
                )
                .with_body(body),
            ),
        )
    } else {
        None
    };

    let (mut i4, mut i8, mut r4, mut r8) = (None, None, None, None);
    if numbers {
        // BitConverter.To*(byte[], int) imported from the well-known catalog.
        let mut num =
            |wk: BitConverterMethod, suffix: &str, ret: TypeSig| -> Result<Entry<Method>> {
                let to = module.import_well_known_method(wk)?;
                let decode_bytes = decode_bytes.clone();
                let body = Emitter::build(move |e| {
                    e.ldarg(0).emit(Instruction::call(decode_bytes));
                    e.ldc_i4(0).emit(Instruction::call(to));
                    e.ret();
                });
                Ok(class.add_method(
                    Method::public_static(
                        format!("Decode{suffix}"),
                        MethodSig::new_static(ret, vec![TypeSig::STRING]),
                    )
                    .with_body(body),
                ))
            };
        i4 = Some(num(BitConverterMethod::ToInt32, "I4", TypeSig::INT32)?);
        i8 = Some(num(BitConverterMethod::ToInt64, "I8", TypeSig::INT64)?);
        r4 = Some(num(
            BitConverterMethod::ToSingle,
            "R4",
            TypeSig::Primitive(PrimitiveType::R4),
        )?);
        r8 = Some(num(BitConverterMethod::ToDouble, "R8", TypeSig::FLOAT64)?);
    }

    // DecodeArray(Array arr): xor the array's raw bytes in place (primitive
    // arrays only, which is all InitializeArray produces) and return it.
    let array = if arrays {
        let array_ty = module.corlib_type(SystemType::Array)?;
        let array_sig = TypeSig::class(array_ty);
        let byte_length = module.import_well_known_method(BufferMethod::ByteLength)?;
        let get_byte = module.import_well_known_method(BufferMethod::GetByte)?;
        let set_byte = module.import_well_known_method(BufferMethod::SetByte)?;
        let body = Emitter::build(move |e| {
            let n = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            e.ldarg(0).emit(Instruction::call(byte_length)).stloc(n);
            e.ldc_i4(0).stloc(i);
            let top = e.label();
            let done = e.label();
            e.mark(top);
            e.ldloc(i).ldloc(n).branch(OpCode::Bge, done);
            // Buffer.SetByte(arr, i, (byte)(Buffer.GetByte(arr, i) ^ (key + i)))
            e.ldarg(0).ldloc(i);
            e.ldarg(0).ldloc(i).emit(Instruction::call(get_byte));
            e.ldc_i4(key as i32)
                .ldloc(i)
                .op(OpCode::Add)
                .op(OpCode::Xor)
                .op(OpCode::Conv_U1);
            e.emit(Instruction::call(set_byte));
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.branch(OpCode::Br, top);
            e.mark(done);
            e.ldarg(0).ret();
        });
        Some(
            class.add_method(
                Method::public_static(
                    "DecodeArray",
                    MethodSig::new_static(array_sig.clone(), vec![array_sig]),
                )
                .with_body(body),
            ),
        )
    } else {
        None
    };

    Ok(Decoders {
        string,
        i4,
        i8,
        r4,
        r8,
        array,
    })
}

/// Whether an instruction calls `RuntimeHelpers.InitializeArray`.
fn is_initialize_array(instr: &Instruction) -> bool {
    if !matches!(instr.opcode, OpCode::Call | OpCode::Callvirt) {
        return false;
    }
    match &instr.operand {
        Operand::Token(MemberToken::MemberRef(m)) => m.get().name == "InitializeArray",
        Operand::Token(MemberToken::Method(m)) => m.get().name == "InitializeArray",
        _ => false,
    }
}

/// The array-initializer data fields referenced by `InitializeArray` calls: the
/// `ldtoken <field>` immediately precedes each call.
fn init_array_fields(instructions: &[Instruction]) -> Vec<Entry<Field>> {
    let mut fields = Vec::new();
    for (i, instr) in instructions.iter().enumerate() {
        if !is_initialize_array(instr) || i == 0 {
            continue;
        }
        if let Operand::Token(MemberToken::Field(f)) = &instructions[i - 1].operand {
            fields.push(f.clone());
        }
    }
    fields
}
