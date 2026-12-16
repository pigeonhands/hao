//! The provenance marker attribute stamped on an obfuscated module.
//!
//! [`MARKER_ATTRIBUTE`] identifies a module as hao-obf's output. It is a
//! provenance stamp, not a cooperative signal: emitting a recognizable marker is
//! itself a tell, so whether to stamp it is the caller's choice.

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
    let ctor = ty.add_method(Method::new_ctor(vec![]).with_body(body));

    module
        .module
        .get_mut()
        .custom_attributes
        .push(CustomAttribute::without_arguments(
            CustomAttributeCtor::Method(ctor),
        ));
    Ok(())
}
