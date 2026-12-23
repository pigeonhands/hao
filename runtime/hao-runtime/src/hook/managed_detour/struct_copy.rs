//! Declares the types of a hooked method's arguments in the assembly made for
//! its hook.
//!
//! The assembly can't name the game's own structs: one may be private, or in
//! an assembly that isn't found by name. It declares a copy of each instead,
//! with the same kind of layout and the same fields in the same order, which
//! the runtime lays out and passes by the same rules. The hook's maker then
//! has the runtime describe the copies and compares.

use hao::dotnet::entries::{ClassLayout, CustomAttribute};
use hao::dotnet::signature::PrimitiveType;
use hao::prelude::well_known::{SystemRuntimeCompilerServicesType, SystemType};
use hao::prelude::*;
use native::{DataModel, Type};

use super::passed::{Passed, StructLayout, StructShape};
use crate::native_signature::LayoutKind;

/// Declares types in `module`, each copy under a name of its own.
pub(super) struct TypeCopies<'a> {
    pub(super) module: &'a mut Module,
    copied: usize,
}

impl<'a> TypeCopies<'a> {
    pub(super) fn new(module: &'a mut Module) -> Self {
        Self { module, copied: 0 }
    }

    /// The managed type a value is passed as.
    pub(super) fn managed_type(&mut self, passed: &Passed) -> hao::error::Result<TypeSig> {
        Ok(match passed {
            Passed::Nothing => TypeSig::VOID,
            Passed::Boolean => TypeSig::BOOL,
            Passed::Primitive(primitive) => primitive_type(primitive),
            Passed::Object => TypeSig::OBJECT,
            Passed::ByRef => TypeSig::ByRef(Box::new(TypeSig::U1)),
            Passed::Pointer => TypeSig::NATIVE_INT,
            Passed::Struct(shape) => TypeSig::ValueType(self.copy(shape)?),
        })
    }

    fn copy(&mut self, shape: &StructShape) -> hao::error::Result<TypeDefOrRef> {
        let (declared, fields) = match &shape.layout {
            StructLayout::ByName => return self.module.corlib_type(shape.name.as_str()),
            StructLayout::Fields { declared, fields } => (*declared, fields),
        };
        let field_types = fields
            .iter()
            .map(|(_, field)| self.managed_type(field))
            .collect::<hao::error::Result<Vec<_>>>()?;
        let value_type = self.module.corlib_type(SystemType::ValueType)?;
        let layout = match declared {
            LayoutKind::Sequential => TypeAttributes::SequentialLayout,
            LayoutKind::Explicit => TypeAttributes::ExplicitLayout,
            LayoutKind::Auto => TypeAttributes::AutoLayout,
        };
        let name = format!("Struct{}", self.copied);
        self.copied += 1;
        let ty = self.module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed | layout,
            "Hao",
            name,
            Some(value_type),
        ));
        for (index, ((offset, _), field_type)) in fields.iter().zip(field_types).enumerate() {
            let mut field = Field::new(
                FieldFlags::Public,
                format!("F{index}"),
                FieldSig::new(field_type),
            );
            if declared == LayoutKind::Explicit {
                field.offset = Some(*offset as u32);
            }
            ty.add_field(field);
        }
        // An explicit struct's size is stated, for what comes after its last
        // field. The runtime ignores both for a sequential one with objects.
        let size = shape.native.layout(DataModel::host()).size as u32;
        let class_layout = ClassLayout {
            packing_size: shape.native.pack().unwrap_or(0) as u16,
            class_size: if declared == LayoutKind::Explicit {
                size
            } else {
                0
            },
        };
        if class_layout != ClassLayout::default() && declared != LayoutKind::Auto {
            ty.get_mut().class_layout = Some(class_layout);
        }
        if shape.holds_refs() {
            let ref_struct = self
                .module
                .corlib_attribute(SystemRuntimeCompilerServicesType::IsByRefLikeAttribute)?;
            ty.get_mut()
                .custom_attributes
                .push(CustomAttribute::without_arguments(ref_struct));
        }
        Ok(TypeDefOrRef::TypeDef(ty))
    }
}

fn primitive_type(primitive: &Type) -> TypeSig {
    TypeSig::Primitive(match primitive {
        Type::I8 => PrimitiveType::I1,
        Type::U8 => PrimitiveType::U1,
        Type::I16 => PrimitiveType::I2,
        Type::U16 => PrimitiveType::U2,
        Type::I32 => PrimitiveType::I4,
        Type::U32 => PrimitiveType::U4,
        Type::I64 => PrimitiveType::I8,
        Type::U64 => PrimitiveType::U8,
        Type::F32 => PrimitiveType::R4,
        Type::F64 => PrimitiveType::R8,
        Type::Pointer | Type::Void | Type::Struct(_) => {
            unreachable!("{primitive:?} is described as itself, not as a primitive")
        }
        other => unreachable!("no managed primitive is a {other:?}"),
    })
}
