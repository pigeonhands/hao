//! Built-in [`WriterHook`] implementations for the cheap metadata tricks.
//!
//! These wrap the [`MetadataEdit`] primitives into ready-made, composable hooks
//! so callers get the tricks without writing their own hook. They are added to
//! a [`WriterOptions`](super::WriterOptions) through
//! [`with_unsorted_tables`](super::WriterOptions::with_unsorted_tables) /
//! [`with_decoy_stream`](super::WriterOptions::with_decoy_stream), or directly
//! via [`add_hook`](super::WriterOptions::add_hook).

use super::{MetadataEdit, MetadataTable, WriterHook};
use crate::error::Result;

/// The sort-dependent tables: the ones the runtime keeps ordered by their key
/// (the bits set in the canonical `SORTED` mask). Leaving these unsorted while
/// advertising `SORTED = 0` is the trick [`UnsortedTablesHook`] performs.
const SORT_DEPENDENT_TABLES: &[MetadataTable] = &[
    MetadataTable::InterfaceImpl,
    MetadataTable::Constant,
    MetadataTable::CustomAttribute,
    MetadataTable::FieldMarshal,
    MetadataTable::DeclSecurity,
    MetadataTable::ClassLayout,
    MetadataTable::FieldLayout,
    MetadataTable::MethodSemantics,
    MetadataTable::MethodImpl,
    MetadataTable::ImplMap,
    MetadataTable::FieldRVA,
    MetadataTable::NestedClass,
    MetadataTable::GenericParam,
    MetadataTable::GenericParamConstraint,
];

/// A [`WriterHook`] that leaves the sort-dependent metadata tables unsorted and
/// advertises `SORTED = 0`. Runtime-legal (the CLR re-sorts on load) but it
/// trips naive parsers that assume the standard ascending order.
///
/// The seam runs after hao has already sorted the tables, so each affected
/// table is *reversed* into a non-sorted order rather than restored to its
/// original insertion order; the anti-parser intent is identical.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsortedTablesHook;

impl UnsortedTablesHook {
    /// Constructs the hook.
    pub fn new() -> Self {
        Self
    }
}

impl WriterHook for UnsortedTablesHook {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        for &table in SORT_DEPENDENT_TABLES {
            // Compose the primitives: reverse the rows into a non-sorted order
            // and clear the matching `SORTED` bit so the header stays honest.
            md.reverse_table(table);
            md.set_sorted(table, false);
        }
        Ok(())
    }
}

/// A [`WriterHook`] that appends an extra, unreferenced metadata stream named
/// `#Str` holding a copy of the `#Strings` heap — a cheap decoy the CLR ignores
/// that breaks tools assuming the fixed five-stream set.
#[derive(Debug, Default, Clone, Copy)]
pub struct DecoyStreamHook;

impl DecoyStreamHook {
    /// Constructs the hook.
    pub fn new() -> Self {
        Self
    }
}

impl WriterHook for DecoyStreamHook {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        // Compose the primitives: copy the `#Strings` heap into an extra stream
        // under an unknown name the CLR loader ignores.
        let decoy = md.strings_bytes().to_vec();
        md.append_stream("#Str", decoy);
        Ok(())
    }
}
