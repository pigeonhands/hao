//! Array initial data stored as a `FieldRVA` blob: a sized value type, a static
//! field of that type carrying the bytes, and the `InitializeArray` call that
//! copies them into a fresh array — the shape of a `new T[] { … }` constant.

use hao::dotnet::entries::ClassLayout;
use hao::dotnet::il::OpCode;
use hao::prelude::*;

/// A value type of exactly `size` bytes (`LayoutKind.Explicit, Pack = 1`),
/// deriving from `value_type`.
pub(crate) fn sized_value_type(
    visibility: TypeAttributes,
    name: &str,
    value_type: TypeDefOrRef,
    size: usize,
) -> TypeDef {
    let mut ty = TypeDef::new(
        visibility | TypeAttributes::Sealed | TypeAttributes::ExplicitLayout,
        "",
        name,
        Some(value_type),
    );
    ty.class_layout = Some(ClassLayout {
        packing_size: 1,
        class_size: size as u32,
    });
    ty
}

/// A static read-only field of the [sized value type](sized_value_type)
/// `data_type`, with `bytes` as its initial data.
pub(crate) fn data_field(name: &str, data_type: Entry<TypeDef>, bytes: Vec<u8>) -> Field {
    let mut field = Field::new(
        FieldFlags::Static | FieldFlags::Assembly | FieldFlags::HasFieldRVA | FieldFlags::InitOnly,
        name,
        FieldSig {
            ty: TypeSig::value_type(TypeDefOrRef::TypeDef(data_type)),
        },
    );
    field.initial_value = Some(bytes);
    field
}

/// Pushes `new element_type[length]` filled from `data`'s initial bytes.
pub(crate) fn emit_initialized_array(
    e: &mut Emitter,
    element_type: TypeDefOrRef,
    length: usize,
    data: Entry<Field>,
    initialize_array: MemberToken,
) {
    e.ldc_i4(length as i32)
        .newarr(element_type)
        .op(OpCode::Dup)
        .ldtoken(data)
        .call(initialize_array);
}
