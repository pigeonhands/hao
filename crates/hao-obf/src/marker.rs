//! The marker attribute stamped on every obfuscated module.
//!
//! A deobfuscator detects this crate's output by the presence of the
//! [`MARKER_ATTRIBUTE`] type.

use crate::Result;
use hao::prelude::*;

/// The name of the marker attribute type defined and stamped on an obfuscated
/// module.
pub const MARKER_ATTRIBUTE: &str = "ObfuscatedByHaoAttribute";

/// Defines the [`MARKER_ATTRIBUTE`] type and stamps it on the module.
///
/// Idempotent: a module already carrying the marker type is left untouched.
/// The attribute type is `public sealed class ObfuscatedByHaoAttribute :
/// Attribute` with a parameterless constructor whose body chains to
/// `Attribute::.ctor`.
pub fn mark(module: &mut Module) -> Result<()> {
    let already_marked = module
        .types
        .iter()
        .any(|t| t.get().name == MARKER_ATTRIBUTE && t.get().namespace.is_empty());
    if already_marked {
        return Ok(());
    }

    let attribute_base = module.corlib_type(well_known::SystemType::Attribute)?;
    let base_ctor = module.import_corlib_method(
        well_known::SystemType::Attribute,
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![]),
    )?;

    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "",
        MARKER_ATTRIBUTE,
        Some(attribute_base),
    ));

    // The constructor: `base(); return;`
    let body = Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(base_ctor));
        e.ret();
    });
    let ctor = ty.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(body),
    );

    module
        .module
        .get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(
            CustomAttributeCtor::Method(ctor),
        ));
    Ok(())
}
