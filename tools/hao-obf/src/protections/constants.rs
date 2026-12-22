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

use std::collections::HashMap;

use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;
use hao::prelude::well_known::{
    BitConverterMethod, BufferMethod, EncodingMethod, RuntimeHelpersMethod, StringMethod,
    SystemType, WellKnownMethod,
};
use hao::prelude::*;

/// The type that holds the injected decoder methods.
const DECODER_TYPE: &str = "HaoStrings";

/// How encrypted string/number literals are stored and reached at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum LiteralStorage {
    /// Each literal becomes `ldstr "<encoded>"; call Decode…` — the encoded
    /// bytes live inline at the call site, one per `char`.
    #[default]
    PerLiteral,
    /// All encrypted literals are packed into one `FieldRVA` `byte[]` buffer
    /// (filled via `RuntimeHelpers.InitializeArray` in a cctor); each site loads
    /// its `(offset, len)` and calls a buffer decoder. No `ldstr` blobs remain
    /// at the call sites. See `const_buffer`.
    Buffer,
}

/// The string, number and array-initializer encryption protection.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Constants {
    /// Encrypt string literals (`ldstr`).
    pub strings: bool,
    /// Encrypt full-width numeric literals (`ldc.i4/i8/r4/r8`).
    pub numbers: bool,
    /// Encrypt array-initializer blobs (`RuntimeHelpers.InitializeArray`).
    pub arrays: bool,
    /// How encrypted string/number literals are stored (array encryption is
    /// unaffected).
    pub storage: LiteralStorage,
    /// Give each string/number literal site its own decryption key instead of
    /// one module-wide key. The decoders then take an extra `int key` argument,
    /// supplied inline at each call site (derived from a per-site random salt),
    /// so the same literal encodes differently per site and the decoder can't be
    /// invoked from the ciphertext alone. Only affects the
    /// [`PerLiteral`](LiteralStorage::PerLiteral) storage (the buffer backend's
    /// shared blob keeps one key); array encryption is also unaffected.
    pub per_site_keys: bool,
}

impl Default for Constants {
    fn default() -> Self {
        Self {
            strings: true,
            numbers: true,
            arrays: true,
            storage: LiteralStorage::default(),
            per_site_keys: false,
        }
    }
}

impl Constants {
    /// A constants protection with default settings (strings, numbers, arrays).
    pub fn new() -> Self {
        Self::default()
    }
}

/// A literal to relocate into the buffer backend: the method, the instruction
/// index of the literal, the literal itself, and its byte offset in the blob.
type BufferSite = (Entry<Method>, usize, Literal, usize);

/// One buffered literal within a single method: `(instruction index, literal,
/// blob offset)`.
type Placement = (usize, Literal, usize);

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

        let methods: Vec<_> = cx.target_methods().collect();
        let (any_string, any_number, any_array) = self.detect(&methods);
        if !any_string && !any_number && !any_array {
            return Ok(());
        }

        match self.storage {
            LiteralStorage::PerLiteral => self.run_per_literal(
                cx, &methods, key, &mut rng, any_string, any_number, any_array,
            ),
            LiteralStorage::Buffer => {
                self.run_buffer(cx, &methods, key, any_string, any_number, any_array)
            }
        }
    }
}

impl Constants {
    /// Whether any string / number / array-initializer literal is present.
    fn detect(&self, methods: &[Entry<Method>]) -> (bool, bool, bool) {
        let mut any_string = false;
        let mut any_number = false;
        for method in methods {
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
        (any_string, any_number, any_array)
    }

    /// The per-literal backend: `ldstr "<encoded>"; call Decode…` per site. When
    /// [`per_site_keys`](Self::per_site_keys) is set each site additionally emits
    /// `ldc.i4 <site key>` before the call and the decoders take that key.
    #[allow(clippy::too_many_arguments)]
    fn run_per_literal(
        &self,
        cx: &mut Context<'_>,
        methods: &[Entry<Method>],
        key: u8,
        rng: &mut Random,
        any_string: bool,
        any_number: bool,
        any_array: bool,
    ) -> Result<()> {
        let decoders = inject_decoders(
            cx.module,
            key,
            self.per_site_keys,
            any_string,
            any_number,
            any_array,
        )?;

        let arrays_encrypted = if any_array {
            encrypt_init_array_fields(methods, key)
        } else {
            0
        };

        let mut encrypted = 0usize;
        for method in methods {
            method.edit_body(|body| {
                // Collect against the original indices and rebuild the body once.
                // Descending so the per-site keys are drawn from the RNG in the
                // same order a per-insert loop would.
                body.edit(|editor| {
                    for i in (0..editor.instructions().len()).rev() {
                        if let Some(literal) = self.classify(&editor.instructions()[i]) {
                            if let Some(decode) = decoders.for_literal(&literal) {
                                if self.per_site_keys {
                                    // A fresh per-site key; the low byte is what
                                    // the xor uses, but the full `int` is passed
                                    // to the decoder.
                                    let site_key = rng.next_u32() as i32;
                                    let encoded = encode(&literal.bytes(), site_key as u8);
                                    editor.replace(
                                        i,
                                        [
                                            Instruction::ldstr(encoded),
                                            Instruction::ldc_i4(site_key),
                                            Instruction::call(decode),
                                        ],
                                    );
                                } else {
                                    let encoded = encode(&literal.bytes(), key);
                                    editor.replace(
                                        i,
                                        [Instruction::ldstr(encoded), Instruction::call(decode)],
                                    );
                                }
                                encrypted += 1;
                            }
                        } else if is_initialize_array(&editor.instructions()[i]) {
                            if let Some(decode) = &decoders.array {
                                // After InitializeArray the array is on the stack;
                                // DecodeArray decrypts it in place and returns it.
                                editor.insert_after(i, [Instruction::call(decode.clone())]);
                            }
                        }
                    }
                });
            });
        }
        cx.report_count(encrypted, "literals encrypted");
        cx.report_count(arrays_encrypted, "arrays encrypted");
        Ok(())
    }

    /// The `FieldRVA` buffer backend: all encrypted literals are packed into one
    /// buffer and each site loads `(offset, len)` and calls a buffer decoder.
    /// Array initializers are handled exactly as in [`run_per_literal`].
    // `Entry<Method>` keys hash/compare by pointer identity, so their interior
    // mutability (the atomic rid) is irrelevant to the map.
    #[allow(clippy::mutable_key_type)]
    fn run_buffer(
        &self,
        cx: &mut Context<'_>,
        methods: &[Entry<Method>],
        key: u8,
        any_string: bool,
        any_number: bool,
        any_array: bool,
    ) -> Result<()> {
        // Arrays: inject only the array decoder (into its own HaoStrings type),
        // encrypt their fields, and splice the decode call in — same as elsewhere.
        let mut arrays_encrypted = 0usize;
        if any_array {
            let decoders = inject_decoders(cx.module, key, false, false, false, true)?;
            arrays_encrypted = encrypt_init_array_fields(methods, key);
            if let Some(decode) = decoders.array {
                for method in methods {
                    method.edit_body(|body| {
                        body.edit(|editor| {
                            for i in 0..editor.instructions().len() {
                                if is_initialize_array(&editor.instructions()[i]) {
                                    editor.insert_after(i, [Instruction::call(decode.clone())]);
                                }
                            }
                        });
                    });
                }
            }
        }

        let mut encrypted = 0usize;
        if any_string || any_number {
            // Snapshot every literal site, then pack each encrypted value into the
            // blob, recording where it landed.
            let mut sites: Vec<BufferSite> = Vec::new();
            let mut blob: Vec<u8> = Vec::new();
            for method in methods {
                let md = method.get();
                let Some(body) = md.body.as_ref() else {
                    continue;
                };
                for (i, instr) in body.instructions.iter().enumerate() {
                    if let Some(literal) = self.classify(instr) {
                        let offset = blob.len();
                        blob.extend(encode_bytes(&literal.bytes(), key));
                        sites.push((method.clone(), i, literal, offset));
                    }
                }
            }

            let acc = super::const_buffer::inject(cx.module, &blob, key, any_string, any_number)?;

            // Rewrite each site (descending per method, so indices stay valid).
            // Grouped by handle identity (`Entry` hashes/compares by pointer) for
            // O(1) per-site insertion rather than a linear scan of the methods seen.
            let mut by_method: HashMap<Entry<Method>, Vec<Placement>> = HashMap::new();
            for (method, i, literal, offset) in sites {
                by_method
                    .entry(method)
                    .or_default()
                    .push((i, literal, offset));
            }
            for (method, placements) in by_method {
                let mut md = method.get_mut();
                let Some(body) = md.body.as_mut() else {
                    continue;
                };
                body.edit(|editor| {
                    for (i, literal, offset) in placements {
                        // The decoder for this kind, and any extra args it needs
                        // before the `(offset, …)` call (strings also pass a length).
                        let (decode, tail) = match &literal {
                            Literal::Str(_) => (
                                acc.string.clone(),
                                vec![Instruction::ldc_i4(literal.bytes().len() as i32)],
                            ),
                            Literal::I4(_) => (acc.i4.clone(), vec![]),
                            Literal::I8(_) => (acc.i8.clone(), vec![]),
                            Literal::R4(_) => (acc.r4.clone(), vec![]),
                            Literal::R8(_) => (acc.r8.clone(), vec![]),
                        };
                        if let Some(decode) = decode {
                            let mut replacement = vec![Instruction::ldc_i4(offset as i32)];
                            replacement.extend(tail);
                            replacement.push(Instruction::call(decode));
                            editor.replace(i, replacement);
                            encrypted += 1;
                        }
                    }
                });
            }
        }

        cx.report_count(encrypted, "literals buffered");
        cx.report_count(arrays_encrypted, "arrays encrypted");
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
    encode_bytes(bytes, key)
        .into_iter()
        .map(char::from)
        .collect()
}

/// The raw encrypted bytes a decoder reverses: each byte xored with
/// `key + position` (mod 256). Used by the buffer backend, which packs the bytes
/// directly rather than one per `char`.
fn encode_bytes(bytes: &[u8], key: u8) -> Vec<u8> {
    bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ key.wrapping_add(i as u8))
        .collect()
}

/// Encrypts each distinct array-initializer field's `FieldRVA` data in place
/// (xor with `key + position`), returning how many were encrypted. Shared by
/// both literal backends.
fn encrypt_init_array_fields(methods: &[Entry<Method>], key: u8) -> usize {
    let mut seen: Vec<Entry<Field>> = Vec::new();
    let mut count = 0usize;
    for method in methods {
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
                count += 1;
            }
        }
    }
    count
}

/// Injects the shared `decode_bytes` core plus the requested typed decoders.
///
/// With `per_site`, the string/number decoders take an extra `int key` argument
/// (used in place of the baked module-wide key), so each call site supplies its
/// own key. The array decoder always uses the module-wide `key`.
fn inject_decoders(
    module: &mut Module,
    key: u8,
    per_site: bool,
    strings: bool,
    numbers: bool,
    arrays: bool,
) -> Result<Decoders> {
    let get_length = module.import_well_known_method(StringMethod::GetLength)?;
    let get_chars = module.import_well_known_method(StringMethod::GetChars)?;
    let byte_ty = module.corlib_type(SystemType::Byte)?;
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));

    // The decoder parameter list: `string`, plus the per-site `int key` when in
    // per-site mode (so the key is argument 1 rather than a baked constant).
    let str_params = || {
        let mut p = vec![TypeSig::STRING];
        if per_site {
            p.push(TypeSig::INT32);
        }
        p
    };

    let class = module.add_static_class("", DECODER_TYPE)?;

    // decode_bytes(string [, int key]) -> byte[]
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
            // key: the per-site argument, or the baked module-wide constant.
            if per_site {
                e.ldarg(1);
            } else {
                e.ldc_i4(key as i32);
            }
            e.ldloc(k)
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
                MethodSig::new_static(byte_array.clone(), str_params()),
            )
            .with_body(body),
        )
    };

    let string = if strings {
        let get_utf8 = module.import_well_known_method(EncodingMethod::GetUtf8)?;
        let get_string = module.import_well_known_method(EncodingMethod::GetString)?;
        let decode_bytes = decode_bytes.clone();
        let body = Emitter::build(move |e| {
            e.emit(Instruction::call(get_utf8));
            e.ldarg(0);
            if per_site {
                e.ldarg(1);
            }
            e.emit(Instruction::call(decode_bytes));
            e.emit(Instruction::callvirt(get_string));
            e.ret();
        });
        Some(
            class.add_method(
                Method::public_static(
                    "Decode",
                    MethodSig::new_static(TypeSig::STRING, str_params()),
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
                    e.ldarg(0);
                    if per_site {
                        e.ldarg(1);
                    }
                    e.emit(Instruction::call(decode_bytes));
                    e.ldc_i4(0).emit(Instruction::call(to));
                    e.ret();
                });
                Ok(class.add_method(
                    Method::public_static(
                        format!("Decode{suffix}"),
                        MethodSig::new_static(ret, str_params()),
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

/// Whether an instruction calls the well-known
/// `System.Runtime.CompilerServices.RuntimeHelpers.InitializeArray`.
///
/// Matched through the well-known catalog (declaring type + name + signature),
/// not a bare name comparison, so an unrelated method that happens to be called
/// `InitializeArray` is not mistaken for it.
fn is_initialize_array(instr: &Instruction) -> bool {
    if !matches!(instr.opcode, OpCode::Call | OpCode::Callvirt) {
        return false;
    }
    match &instr.operand {
        Operand::Token(token) => {
            token.well_known_method()
                == Some(WellKnownMethod::RuntimeHelpers(
                    RuntimeHelpersMethod::InitializeArray,
                ))
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::well_known::RuntimeHelpersMethod;

    /// `is_initialize_array` recognizes the real well-known
    /// `RuntimeHelpers.InitializeArray`, but not an unrelated user method that
    /// merely shares the name.
    #[test]
    fn initialize_array_matched_by_catalog_not_name() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();

        // The real BCL method.
        let real = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        assert!(is_initialize_array(&Instruction::call(real)));

        // A decoy static method named InitializeArray on a user type.
        let decoy_type = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "My",
            "RuntimeHelpers",
            Some(object),
        ));
        let decoy = decoy_type.add_method(Method::public_static(
            "InitializeArray",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::OBJECT, TypeSig::OBJECT]),
        ));
        assert!(
            !is_initialize_array(&Instruction::call(decoy)),
            "a same-named method on another type is not the well-known InitializeArray"
        );
    }
}
