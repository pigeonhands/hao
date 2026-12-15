//! The `FieldRVA` constant-buffer backend for the constants protection.
//!
//! An alternative to the per-literal `ldstr "<encoded>"` shape: every encrypted
//! string/number literal is concatenated into one blob, stored as the initial
//! data of a `FieldRVA` field (a sized value type, exactly as the C# compiler
//! lays out `new byte[]{…}`), and copied into a `byte[]` at module load via
//! `RuntimeHelpers.InitializeArray`. Each literal site then loads `(offset, len)`
//! and calls a decoder that slices and decrypts its bytes out of the buffer.
//!
//! The blob holds the *encrypted* bytes; decryption stays per-literal (each byte
//! xored with `key + position_within_literal`), so the decoders reset the key at
//! the slice start — matching the per-literal `Decode…` methods.

use crate::Result;
use hao::dotnet::entries::ClassLayout;
use hao::prelude::well_known::{BitConverterMethod, EncodingMethod, SystemTextType, SystemType};
use hao::prelude::*;

/// The injected holder type.
const BUFFER_TYPE: &str = "HaoConstBuffer";
/// The injected sized value type whose `FieldRVA` data is the blob.
const BLOB_TYPE: &str = "HaoBlobData";

/// The buffer decoders a literal site may call. Each is static and reads from the
/// decrypted-on-demand buffer slice; `None` when that kind of literal is absent.
pub(crate) struct Accessors {
    /// `DecodeStr(int off, int len) -> string`.
    pub string: Option<Entry<Method>>,
    /// `DecodeI4(int off) -> int`.
    pub i4: Option<Entry<Method>>,
    /// `DecodeI8(int off) -> long`.
    pub i8: Option<Entry<Method>>,
    /// `DecodeR4(int off) -> float`.
    pub r4: Option<Entry<Method>>,
    /// `DecodeR8(int off) -> double`.
    pub r8: Option<Entry<Method>>,
}

/// Injects the blob value type, the `FieldRVA` data field, the decrypted-buffer
/// `byte[]`, a cctor that fills it via `InitializeArray`, and the requested
/// decoders. `blob` is the concatenated encrypted literal bytes; `key` is the
/// per-literal xor key.
pub(crate) fn inject(
    module: &mut Module,
    blob: &[u8],
    key: u8,
    want_string: bool,
    want_numbers: bool,
) -> Result<Accessors> {
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let byte_tok: MemberToken = module.corlib_type(SystemType::Byte)?.into();
    let value_type = module.corlib_type(SystemType::ValueType)?;

    // A sized value type: `[StructLayout(LayoutKind.Explicit, Pack=1, Size=N)]`,
    // the shape `InitializeArray` reads its source bytes from.
    let blob_type = module.add_type(TypeDef::new(
        TypeAttributes::NotPublic | TypeAttributes::Sealed | TypeAttributes::ExplicitLayout,
        "",
        BLOB_TYPE,
        Some(value_type),
    ));
    blob_type.get_mut().class_layout = Some(ClassLayout {
        packing_size: 1,
        class_size: blob.len() as u32,
    });

    let holder = module.add_static_class("", BUFFER_TYPE)?;

    // `static <blob> Data` with the blob as FieldRVA initial data.
    let mut data = Field::new(
        FieldFlags::Static | FieldFlags::Assembly | FieldFlags::HasFieldRVA | FieldFlags::InitOnly,
        "Data",
        FieldSig {
            ty: TypeSig::value_type(TypeDefOrRef::TypeDef(blob_type.clone())),
        },
    );
    data.initial_value = Some(blob.to_vec());
    // Added for its FieldRVA blob; the cctor reaches it by name via
    // `init_array(_, HaoConstBuffer::Data)`, so the handle isn't needed here.
    holder.add_field(data);

    // `static byte[] Buf`, filled from the FieldRVA data at module load.
    let buf_field = holder.add_field(Field::new(
        FieldFlags::Static | FieldFlags::Assembly,
        "Buf",
        FieldSig {
            ty: byte_array.clone(),
        },
    ));

    let blob_len = blob.len() as i32;
    let holder_t = TypeDefOrRef::TypeDef(holder.clone());
    let cctor_body = {
        let byte_tok = byte_tok.clone();
        hao::managed_body! {
            module: &mut *module,
            types { HaoConstBuffer: class(holder_t.clone()) },
            params(),
            result: (),
            body {
                // Buf = new byte[blob_len]; the length is a Rust compile-time
                // value, so the newarr is a raw push (`array(n)` takes only a
                // managed count).
                let buf: [u8] = raw |e| {
                    e.ldc_i4(blob_len);
                    e.newarr(byte_tok.clone());
                };
                HaoConstBuffer::Buf = buf;
                // RuntimeHelpers.InitializeArray(Buf, &Data) — fill the byte[]
                // from the FieldRVA blob.
                init_array(buf, HaoConstBuffer::Data);
            },
        }?
    };
    holder.add_method(Method::new_cctor().with_body(cctor_body));

    // `Slice(off, len) -> byte[]`: the decrypted bytes of `Buf[off .. off+len]`,
    // each xored with `key + position_within_slice`.
    let slice = {
        let (buf, byte_tok, ba) = (buf_field.clone(), byte_tok.clone(), byte_array.clone());
        let body = Emitter::build(move |e| {
            let out = e.declare_local(ba);
            let j = e.declare_local(TypeSig::INT32);
            e.ldarg(1).newarr(byte_tok).stloc(out);
            e.ldc_i4(0).stloc(j);
            let top = e.label();
            let done = e.label();
            e.mark(top);
            e.ldloc(j).ldarg(1).branch(OpCode::Bge, done);
            // out[j] = (byte)(Buf[off + j] ^ (key + j))
            e.ldloc(out).ldloc(j);
            e.ldsfld(buf.clone())
                .ldarg(0)
                .ldloc(j)
                .op(OpCode::Add)
                .op(OpCode::Ldelem_U1);
            e.ldc_i4(key as i32)
                .ldloc(j)
                .op(OpCode::Add)
                .op(OpCode::Xor)
                .op(OpCode::Conv_U1);
            e.op(OpCode::Stelem_I1);
            e.ldloc(j).ldc_i4(1).op(OpCode::Add).stloc(j);
            e.branch(OpCode::Br, top);
            e.mark(done);
            e.ldloc(out).ret();
        });
        holder.add_method(
            Method::public_static(
                "Slice",
                MethodSig::new_static(byte_array.clone(), vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(body),
        )
    };

    let string = if want_string {
        let encoding_ty = module.import_well_known_type(SystemTextType::Encoding)?;
        let get_utf8 = module.import_well_known_method(EncodingMethod::GetUtf8)?;
        let get_string = module.import_well_known_method(EncodingMethod::GetString)?;
        let slice = slice.clone();
        // Encoding.UTF8.GetString(Slice(off, len)).
        let body = hao::managed_body! {
            module: &mut *module,
            types { Encoding: class(encoding_ty) },
            methods {
                get_utf8: static get_utf8,
                get_string: virtual get_string,
                slice: static slice,
            },
            params(off: i32, len: i32),
            result: string,
            body {
                let enc: Encoding = get_utf8();
                let bytes: [u8] = slice(off, len);
                return enc.get_string(bytes);
            },
        }?;
        Some(
            holder.add_method(
                Method::public_static(
                    "DecodeStr",
                    MethodSig::new_static(TypeSig::STRING, vec![TypeSig::INT32, TypeSig::INT32]),
                )
                .with_body(body),
            ),
        )
    } else {
        None
    };

    let (mut i4, mut i8, mut r4, mut r8) = (None, None, None, None);
    if want_numbers {
        // `DecodeNN(off) -> T = BitConverter.To*(Slice(off, width), 0)`.
        let mut num = |wk: BitConverterMethod,
                       name: &str,
                       width: i32,
                       ret: TypeSig|
         -> Result<Entry<Method>> {
            let to = module.import_well_known_method(wk)?;
            let slice = slice.clone();
            let body = hao::managed_body! {
                module: &mut *module,
                methods { slice: static slice, to: static to },
                params(off: i32),
                result: { ret.clone() },
                body {
                    // `width` is a Rust value, so it rides in as a `const` arg.
                    let bytes: [u8] = slice(off, const width);
                    return to(bytes, 0);
                },
            }?;
            Ok(holder.add_method(
                Method::public_static(name, MethodSig::new_static(ret, vec![TypeSig::INT32]))
                    .with_body(body),
            ))
        };
        i4 = Some(num(
            BitConverterMethod::ToInt32,
            "DecodeI4",
            4,
            TypeSig::INT32,
        )?);
        i8 = Some(num(
            BitConverterMethod::ToInt64,
            "DecodeI8",
            8,
            TypeSig::INT64,
        )?);
        r4 = Some(num(
            BitConverterMethod::ToSingle,
            "DecodeR4",
            4,
            TypeSig::Primitive(PrimitiveType::R4),
        )?);
        r8 = Some(num(
            BitConverterMethod::ToDouble,
            "DecodeR8",
            8,
            TypeSig::FLOAT64,
        )?);
    }

    Ok(Accessors {
        string,
        i4,
        i8,
        r4,
        r8,
    })
}
