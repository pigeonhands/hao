//! Custom attributes on stand-alone signatures.

use super::CustomAttribute;
use crate::dotnet::signature::StandAloneSig;

/// The custom attributes of one stand-alone signature: a method body's local
/// variable signature, or the call-site signature of a `calli`.
///
/// Stand-alone signatures have no entry of their own (a body holds its locals
/// and a `calli` its signature directly), so a module keeps their attributes
/// by signature in
/// [`Module::stand_alone_sig_attributes`](crate::Module::stand_alone_sig_attributes).
/// Writing attaches them to the row of that signature, which every body
/// using an equal signature shares.
///
/// ```
/// use hao::dotnet::entries::{CustomAttribute, StandAloneSigAttributes};
/// use hao::dotnet::signature::StandAloneSig;
/// use hao::prelude::*;
///
/// fn main() -> Result<(), hao::error::HaoError> {
///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     let obsolete = module.corlib_attribute(("System", "ObsoleteAttribute"))?;
///     module.stand_alone_sig_attributes.push(StandAloneSigAttributes {
///         signature: StandAloneSig::Locals(vec![TypeSig::INT32]),
///         custom_attributes: vec![CustomAttribute::without_arguments(obsolete)],
///     });
///
///     let reloaded = Module::from_bytes(&module.write()?)?;
///     assert_eq!(reloaded.stand_alone_sig_attributes.len(), 1);
///     Ok(())
/// }
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct StandAloneSigAttributes {
    /// The signature the attributes are on.
    pub signature: StandAloneSig,
    /// The attributes.
    pub custom_attributes: Vec<CustomAttribute>,
}
