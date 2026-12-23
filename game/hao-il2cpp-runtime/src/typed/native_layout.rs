//! The C type compiled code passes each managed type as, for placing a
//! method's arguments by the calling convention.

use native::{abi::Flavor, CallConv, Struct, Type};

use super::element;
use crate::{Il2Cpp, Ptr};

/// How deep value types may nest before a type is given up on.
const MAX_NESTING: u32 = 16;

/// An object's header, which the field offsets of a value type count from.
pub(super) const OBJECT_HEADER_SIZE: usize = 2 * std::mem::size_of::<usize>();

/// `FIELD_ATTRIBUTE_STATIC` in a field's flags.
const FIELD_STATIC: i32 = 0x0010;

/// The convention and compiler rules of the game's code.
pub(super) fn native_convention(convention: hooking::RegisterConvention) -> (CallConv, Flavor) {
    match convention {
        hooking::RegisterConvention::SysV64 => (CallConv::SysV64, Flavor::Unix),
        hooking::RegisterConvention::Win64 => (CallConv::Win64, Flavor::Msvc),
        // `RegisterConvention` is another crate's `#[non_exhaustive]` enum;
        // x86_64 has these two.
        _ => (CallConv::SysV64, Flavor::Unix),
    }
}

/// The C type values of `il2cpp_type` (an `Il2CppType*`) are passed as under
/// `convention`, or `None` for one this can't lay out.
pub(super) fn native_type(
    il2cpp: &Il2Cpp,
    il2cpp_type: Ptr,
    convention: hooking::RegisterConvention,
) -> Option<Type> {
    native_type_nested(il2cpp, il2cpp_type, convention, 0)
}

fn native_type_nested(
    il2cpp: &Il2Cpp,
    il2cpp_type: Ptr,
    convention: hooking::RegisterConvention,
    nesting: u32,
) -> Option<Type> {
    let api = il2cpp.api();
    if il2cpp_type.is_null() || nesting > MAX_NESTING {
        return None;
    }
    if unsafe { (api.il2cpp_type_is_byref)(il2cpp_type) } {
        return Some(Type::Pointer);
    }
    let class = || unsafe { (api.il2cpp_class_from_type)(il2cpp_type) };
    Some(match unsafe { (api.il2cpp_type_get_type)(il2cpp_type) } {
        element::VOID => Type::Void,
        element::BOOLEAN | element::U1 => Type::U8,
        element::I1 => Type::I8,
        element::CHAR | element::U2 => Type::U16,
        element::I2 => Type::I16,
        element::I4 => Type::I32,
        element::U4 => Type::U32,
        element::I8 => Type::I64,
        element::U8 => Type::U64,
        element::R4 => Type::F32,
        element::R8 => Type::F64,
        element::I => Type::isize(),
        element::U => Type::usize(),
        element::STRING
        | element::PTR
        | element::CLASS
        | element::OBJECT
        | element::SZARRAY
        | element::ARRAY
        | element::FNPTR
        | element::VAR
        | element::MVAR => Type::Pointer,
        element::VALUETYPE => value_type(il2cpp, class(), convention, nesting)?,
        element::GENERICINST => {
            let class = class();
            if class.is_null() {
                return None;
            }
            if unsafe { (api.il2cpp_class_is_valuetype)(class) } {
                value_type(il2cpp, class, convention, nesting)?
            } else {
                Type::Pointer
            }
        }
        // `TypedReference` and the element types that never reach a
        // signature (modifiers, sentinels, internal markers).
        _ => return None,
    })
}

/// The C type of the value type `class`: its underlying integer for an enum,
/// else a struct of its instance fields.
fn value_type(
    il2cpp: &Il2Cpp,
    class: Ptr,
    convention: hooking::RegisterConvention,
    nesting: u32,
) -> Option<Type> {
    let api = il2cpp.api();
    if class.is_null() {
        return None;
    }
    if unsafe { (api.il2cpp_class_is_enum)(class) } {
        let underlying = unsafe { (api.il2cpp_class_enum_basetype)(class) };
        return native_type_nested(il2cpp, underlying, convention, nesting + 1);
    }
    let mut fields = Vec::new();
    let mut iter: Ptr = std::ptr::null_mut();
    loop {
        let field = unsafe { (api.il2cpp_class_get_fields)(class, &mut iter) };
        if field.is_null() {
            break;
        }
        if unsafe { (api.il2cpp_field_get_flags)(field) } & FIELD_STATIC != 0 {
            continue;
        }
        let offset =
            unsafe { (api.il2cpp_field_get_offset)(field) }.checked_sub(OBJECT_HEADER_SIZE)?;
        let field_type = unsafe { (api.il2cpp_field_get_type)(field) };
        fields.push((
            offset,
            native_type_nested(il2cpp, field_type, convention, nesting + 1)?,
        ));
    }
    let mut alignment = 0u32;
    let size = unsafe { (api.il2cpp_class_value_size)(class, &mut alignment) };
    Some(Type::Struct(struct_of(
        &fields,
        usize::try_from(size).ok()?,
        convention,
    )))
}

/// A struct of `fields` (offset and type each) that is `size` bytes long.
///
/// A managed struct declared larger than its fields (an explicit size, or no
/// fields at all) is compiled to a union with a byte array of that size,
/// which the bytes added here stand for: one in each eight bytes, as that is
/// what the calling conventions classify by.
pub(super) fn struct_of(
    fields: &[(usize, Type)],
    size: usize,
    convention: hooking::RegisterConvention,
) -> Struct {
    let build = |padded: bool| {
        let mut builder = Struct::builder();
        for (offset, field_type) in fields {
            builder = builder.field_at(*offset, field_type.clone());
        }
        if padded {
            for offset in (0..size).step_by(8) {
                builder = builder.field_at(offset, Type::U8);
            }
            builder = builder.field_at(size - 1, Type::U8);
        }
        builder.build()
    };
    let (call_convention, flavor) = native_convention(convention);
    let plain = build(false);
    if size > 0 && plain.layout(flavor.data_model(call_convention)).size < size {
        build(true)
    } else {
        plain
    }
}
