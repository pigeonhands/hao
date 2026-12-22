//! The rows a [`Module`](super::Module) was loaded from, by original row id.
//!
//! [`Entry::rid`] is public and mutable, and entries can move between modules
//! keeping their old rids, so it can't say which row of *this* module's image an
//! entry came from. Re-reading a body (whose tokens name rows of the image) and
//! attaching a PDB (whose rows are indexed by MethodDef row) need exactly that,
//! so the loader records it here once, and nothing changes it afterwards.

use super::{loader::Tables, Module};
use crate::dotnet::entries::{
    Entry, Field, MemberRef, Method, MethodSpec, TypeDef, TypeRef, TypeSpec, WeakEntry,
};
use crate::dotnet::{il::MemberToken, md::MDToken};

/// Weak handles to the entries loaded from each table a method body or PDB
/// names, indexed by `rid - 1`. Weak, so an entry removed from the module is
/// not kept alive by it, and dropping the module needs no extra cycle
/// breaking.
#[derive(Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct OriginalRows {
    pub type_refs: Vec<WeakEntry<TypeRef>>,
    pub type_defs: Vec<WeakEntry<TypeDef>>,
    pub fields: Vec<WeakEntry<Field>>,
    pub methods: Vec<WeakEntry<Method>>,
    pub member_refs: Vec<WeakEntry<MemberRef>>,
    pub type_specs: Vec<WeakEntry<TypeSpec>>,
    pub method_specs: Vec<WeakEntry<MethodSpec>>,
}

impl std::fmt::Debug for OriginalRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OriginalRows")
            .field("type_defs", &self.type_defs.len())
            .field("methods", &self.methods.len())
            .finish_non_exhaustive()
    }
}

fn downgrade_all<T>(entries: &[Entry<T>]) -> Vec<WeakEntry<T>> {
    entries.iter().map(Entry::downgrade).collect()
}

/// The live entries for `rows`, with a fresh placeholder standing in for any
/// entry since dropped — no token of a valid body names a dropped entry's row
/// unless the body itself was dropped with it.
pub(crate) fn upgrade_all<T: Default>(rows: &[WeakEntry<T>]) -> Vec<Entry<T>> {
    rows.iter()
        .map(|row| row.upgrade().unwrap_or_else(|| Entry::placeholder(0)))
        .collect()
}

impl OriginalRows {
    pub(crate) fn capture(tables: &Tables) -> Self {
        Self {
            type_refs: downgrade_all(&tables.type_refs),
            type_defs: downgrade_all(&tables.type_defs),
            fields: downgrade_all(&tables.fields),
            methods: downgrade_all(&tables.methods),
            member_refs: downgrade_all(&tables.member_refs),
            type_specs: downgrade_all(&tables.type_specs),
            method_specs: downgrade_all(&tables.method_specs),
        }
    }
}

/// The live entry of row `rid` (1-based) of `rows`, if it is still alive.
fn row<T>(rows: &[WeakEntry<T>], rid: u32) -> Option<Entry<T>> {
    rows.get(usize::try_from(rid).ok()?.checked_sub(1)?)?
        .upgrade()
}

impl OriginalRows {
    /// The entry a token of the loaded image names, from the tables IL
    /// operands name.
    fn lookup(&self, token: MDToken) -> Option<MemberToken> {
        let rid = token.rid();
        Some(match token.table() {
            MDToken::TYPE_REF => MemberToken::TypeRef(row(&self.type_refs, rid)?),
            MDToken::TYPE_DEF => MemberToken::TypeDef(row(&self.type_defs, rid)?),
            MDToken::FIELD => MemberToken::Field(row(&self.fields, rid)?),
            MDToken::METHOD_DEF => MemberToken::Method(row(&self.methods, rid)?),
            MDToken::MEMBER_REF => MemberToken::MemberRef(row(&self.member_refs, rid)?),
            MDToken::TYPE_SPEC => MemberToken::TypeSpec(row(&self.type_specs, rid)?),
            MDToken::METHOD_SPEC => MemberToken::MethodSpec(row(&self.method_specs, rid)?),
            // Not a type, field or method table.
            _ => return None,
        })
    }
}

impl Module {
    /// The type, field or method a metadata token of the loaded image names,
    /// such as an IL operand or a `MemberInfo.MetadataToken` seen at run time:
    /// `0x06000001` is the method loaded from MethodDef row 1.
    ///
    /// The lookup goes through the rows as loaded, so it still finds an entry
    /// that was renamed, moved or given another [`rid`](crate::dotnet::entries::Entry::rid)
    /// since. `None` for a token of another table, a row the image doesn't
    /// have, an entry since dropped, and for a module that wasn't loaded from
    /// an image.
    ///
    /// ```no_run
    /// use hao::prelude::*;
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let module = Module::from_path("Example.dll")?;
    ///     if let Some(MemberToken::Method(method)) = module.lookup_token(0x0600_0001) {
    ///         println!("first method: {}", method.get().name);
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn lookup_token(&self, token: u32) -> Option<MemberToken> {
        self.original_rows.lookup(MDToken::from(token))
    }
}
