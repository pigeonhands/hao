//! The metadata token an entry was loaded from.

use super::{
    Assembly, AssemblyRef, Entry, Event, ExportedType, Field, File, GenericParam, ManifestResource,
    MemberRef, Method, MethodSpec, ModuleDef, ModuleRef, Param, Property, TypeDef, TypeRef,
    TypeSpec,
};
use crate::dotnet::md::MDToken;

/// An entry type loaded from rows of one metadata table, so an
/// [`Entry::token`] can name its row.
pub trait TableEntry {
    /// The table number, one of the [`MDToken`] table constants.
    const TABLE: u8;
}

macro_rules! table_entries {
    ($($entry:ty => $table:ident),* $(,)?) => {$(
        impl TableEntry for $entry {
            const TABLE: u8 = MDToken::$table;
        }
    )*};
}

table_entries! {
    ModuleDef => MODULE,
    TypeRef => TYPE_REF,
    TypeDef => TYPE_DEF,
    Field => FIELD,
    Method => METHOD_DEF,
    Param => PARAM,
    MemberRef => MEMBER_REF,
    Event => EVENT,
    Property => PROPERTY,
    ModuleRef => MODULE_REF,
    TypeSpec => TYPE_SPEC,
    Assembly => ASSEMBLY,
    AssemblyRef => ASSEMBLY_REF,
    File => FILE,
    ExportedType => EXPORTED_TYPE,
    ManifestResource => MANIFEST_RESOURCE,
    GenericParam => GENERIC_PARAM,
    MethodSpec => METHOD_SPEC,
}

impl<T: TableEntry> Entry<T> {
    /// The token of the row this entry was loaded from: its table and
    /// [`rid`](Self::rid). `None` for an entry created after loading (rid 0).
    ///
    /// The rid can be changed with [`set_rid`](Self::set_rid), and an entry
    /// moved into another module keeps it, so this is the row of the image
    /// the entry came from, which only that module's
    /// [`lookup_token`](crate::Module::lookup_token) maps back to it. Writing
    /// numbers rows afresh, so the written image's tokens can differ.
    ///
    /// ```
    /// use hao::dotnet::md::MDToken;
    /// use hao::prelude::*;
    ///
    /// let method = Entry::new(Method::public_static("Run", MethodSig::new_static(TypeSig::VOID, vec![])));
    /// assert_eq!(method.token(), None);
    /// method.set_rid(4);
    /// assert_eq!(method.token(), Some(MDToken::new(MDToken::METHOD_DEF, 4)));
    /// ```
    pub fn token(&self) -> Option<MDToken> {
        match self.rid() {
            0 => None,
            rid => Some(MDToken::new(T::TABLE, rid)),
        }
    }
}
