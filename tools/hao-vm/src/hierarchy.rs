//! An in-module type's place in its class hierarchy.

use hao::dotnet::entries::{Entry, TypeDef};

/// `ty` and then its in-module base types, nearest first. It ends at a base
/// of another assembly, and at a type already walked: a circular chain is
/// walked once round.
pub(crate) fn with_bases(ty: &Entry<TypeDef>) -> impl Iterator<Item = Entry<TypeDef>> {
    std::iter::once(ty.clone()).chain(ty.base_types().map(|(base, _)| base))
}
