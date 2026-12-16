//! The anti-ILDasm protection.
//!
//! Stamps the assembly with `System.Runtime.CompilerServices.SuppressIldasmAttribute`,
//! which the `ildasm` disassembler honors by refusing to open the assembly. It
//! is pure metadata and does not affect execution or other tools.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::SystemRuntimeCompilerServicesType;
use hao::prelude::*;

/// The attribute that suppresses `ildasm`.
const SUPPRESS_ATTRIBUTE: &str = "SuppressIldasmAttribute";

/// The anti-ILDasm protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AntiIlDasm {}

impl AntiIlDasm {
    /// An anti-ILDasm protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for AntiIlDasm {
    fn name(&self) -> &str {
        "anti-ildasm"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let ctor = cx
            .module
            .corlib_attribute(SystemRuntimeCompilerServicesType::SuppressIldasmAttribute)?;
        let attribute = CustomAttribute::without_arguments(ctor);

        // Prefer the assembly ([assembly: ...]); fall back to the module.
        let attributes = match &cx.module.assembly {
            Some(assembly) => return stamp(&mut assembly.get_mut().custom_attributes, attribute),
            None => &mut cx.module.module.get_mut().custom_attributes,
        };
        stamp(attributes, attribute)
    }
}

/// Pushes `attribute` unless one of the same type is already present.
fn stamp(attributes: &mut Vec<CustomAttribute>, attribute: CustomAttribute) -> Result<()> {
    let already = attributes
        .iter()
        .any(|c| c.type_name().ends_with(SUPPRESS_ATTRIBUTE));
    if !already {
        attributes.push(attribute);
    }
    Ok(())
}
