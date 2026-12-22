//! `global-metadata.dat`: names and the shape of every type, method and field.
//!
//! Types of fields, parameters and return values are indices into the
//! `Il2CppType` table, which lives in the game binary, not in this file.
//!
//! Three metadata versions are supported:
//! - **v29** (Unity 2021.2 – 2023.x): header entries are `(offset, size)` pairs.
//! - **v31** (later Unity 2022.3 LTS / 2023.x): identical to v29 except the
//!   method record gained a `returnParameterToken` field (so each record is 4
//!   bytes larger). The section list, header-entry size and all other record
//!   layouts match v29. **Unverified against a real v31 game** (none available).
//! - **v38 / v39** (Unity 6): each header entry carries a record count (12-byte
//!   entries), and index fields are **variable-width** — as narrow as their
//!   target table's count allows (≤255→1 byte, ≤65535→2, else 4). So "v39" is not one fixed layout; record sizes depend on
//!   the game's table sizes, and the counts are the ground truth. `read_tables`
//!   derives the widths from them (see `index_size`); `TypeIndex` is inferred
//!   from the parameter record's stride since the Il2CppType table is in the
//!   binary and must come out as 1, 2 or 4 bytes; each table's size must equal
//!   its record count times the derived record size, or parsing fails with
//!   [`Error::BadSection`]. v39 additionally drops `element_type_index`. Validated end-to-end
//!   against real Unity 6 games; v38 shares the reader but is unverified.
//!
//! ```no_run
//! use hao_il2cpp::Metadata;
//!
//! fn main() -> Result<(), hao_il2cpp::Error> {
//!     let metadata = Metadata::from_path("Game_Data/il2cpp_data/Metadata/global-metadata.dat")?;
//!     println!("metadata v{}", metadata.version);
//!     for image in &metadata.images {
//!         println!("{}:", metadata.image_name(image));
//!         for index in metadata.image_types(image) {
//!             let ty = &metadata.type_definitions[index as usize];
//!             println!("    {} ({} methods)", metadata.type_full_name(index), ty.method_count);
//!         }
//!     }
//!     Ok(())
//! }
//! ```

use std::collections::HashMap;

use hao::dotnet::entries::well_known::TypeName;

use crate::error::{Error, Result};

pub(crate) const SANITY: u32 = 0xFAB1_1BAF;

/// Section names in header order, per metadata version.
pub(crate) fn section_names(version: u32) -> Option<&'static [&'static str]> {
    const V29: &[&str] = &[
        "string_literal",
        "string_literal_data",
        "string",
        "events",
        "properties",
        "methods",
        "parameter_default_values",
        "field_default_values",
        "field_and_parameter_default_value_data",
        "field_marshaled_sizes",
        "parameters",
        "fields",
        "generic_parameters",
        "generic_parameter_constraints",
        "generic_containers",
        "nested_types",
        "interfaces",
        "vtable_methods",
        "interface_offsets",
        "type_definitions",
        "images",
        "assemblies",
        "field_refs",
        "referenced_assemblies",
        "attribute_data",
        "attribute_data_range",
        "unresolved_virtual_call_parameter_types",
        "unresolved_virtual_call_parameter_ranges",
        "windows_runtime_type_names",
        "windows_runtime_strings",
        "exported_type_definitions",
    ];
    // v31 and v39 keep the same sections in the same order as v29. v31 only
    // widens the method record (see `read_tables`); v39 additionally changes the
    // per-entry header size and several record layouts.
    match version {
        29 | 31 | 38 | 39 => Some(V29),
        _ => None,
    }
}

/// Bytes per header section entry: `(offset, size)` for v29, plus a record-count
/// `u32` for v39.
fn header_entry_size(version: u32) -> usize {
    if version >= 38 {
        12
    } else {
        8
    }
}

mod definitions;
mod reader;
#[cfg(test)]
mod tests;

pub use definitions::{
    AssemblyDefinition, EventDefinition, FieldDefaultValue, FieldDefinition, GenericContainer,
    GenericParameter, ImageDefinition, MethodDefinition, ParameterDefinition, PropertyDefinition,
    TypeDefinition, TypeDefinitionIndex, TypeIndex,
};
use reader::Cursor;

/// A parsed `global-metadata.dat`: its tables, decoded, and its string and
/// data sections, read on demand.
///
/// The public tables are the raw records, in file order; indices stored in
/// one record (e.g. [`TypeDefinition::method_start`]) index into these
/// vectors.
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Metadata {
    /// The metadata version: 29, 31, 38 or 39.
    pub version: u32,
    data: Vec<u8>,
    sections: HashMap<&'static str, (usize, usize)>,
    /// Per-section record counts, stored by the v38+ header (empty otherwise).
    counts: HashMap<&'static str, usize>,
    /// Offset and size of the `string` section, which every name read uses.
    strings: (usize, usize),
    /// Every image (module), e.g. `Assembly-CSharp.dll`.
    pub images: Vec<ImageDefinition>,
    /// Every assembly, one per image.
    pub assemblies: Vec<AssemblyDefinition>,
    /// Every type definition in the game, grouped by image; a [`TypeDefinitionIndex`] indexes this.
    pub type_definitions: Vec<TypeDefinition>,
    /// Every method definition, grouped by declaring type.
    pub methods: Vec<MethodDefinition>,
    /// Every field definition, grouped by declaring type.
    pub fields: Vec<FieldDefinition>,
    /// Every method parameter, grouped by method.
    pub parameters: Vec<ParameterDefinition>,
    /// Every property, grouped by declaring type.
    pub properties: Vec<PropertyDefinition>,
    /// Every event, grouped by declaring type.
    pub events: Vec<EventDefinition>,
    /// Generic parameter lists of generic types and methods.
    pub generic_containers: Vec<GenericContainer>,
    /// Every generic parameter; [`TypeKind::Var`](crate::binary::TypeKind::Var) and `MVar` index this.
    pub generic_parameters: Vec<GenericParameter>,
    /// Nested type lists, sliced by each type's `nested_types_start` and `nested_type_count`.
    pub nested_types: Vec<TypeDefinitionIndex>,
    /// Implemented interface lists, sliced by each type's `interfaces_start` and `interfaces_count`.
    pub interfaces: Vec<TypeIndex>,
    /// Constraint type lists, sliced by each generic parameter's `constraints_start` and `constraints_count`.
    pub generic_parameter_constraints: Vec<TypeIndex>,
    /// Constant values of `const` fields and enum members.
    pub field_default_values: Vec<FieldDefaultValue>,
    declaring_types: Vec<Option<TypeDefinitionIndex>>,
    /// Position in `field_default_values` by field index.
    default_value_by_field: HashMap<i32, usize>,
}

impl Metadata {
    /// Reads and parses a `global-metadata.dat` file.
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Self::parse(std::fs::read(path)?)
    }

    /// Parses `global-metadata.dat` from its bytes, decoding every table.
    ///
    /// Fails with [`Error::BadSanity`] if it isn't IL2CPP metadata,
    /// [`Error::UnsupportedVersion`] for a version other than 29, 31, 38 or 39,
    /// and [`Error::BadSection`] if the header is inconsistent with the file,
    /// a v38+ table's size disagrees with its record count, or the nested
    /// types form a cycle or nest absurdly deep.
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        if data.len() < 8 {
            return Err(Error::BadSection("header"));
        }
        let mut c = Cursor {
            data: &data,
            position: 0,
        };
        let sanity = c.u32();
        if sanity != SANITY {
            return Err(Error::BadSanity(sanity));
        }
        let version = c.u32();
        let names = section_names(version).ok_or(Error::UnsupportedVersion(version))?;
        let entry = header_entry_size(version);
        let header_end = 8 + names.len() * entry;
        if data.len() < header_end {
            return Err(Error::BadSection("header"));
        }
        let mut sections = HashMap::new();
        let mut counts = HashMap::new();
        for name in names {
            let offset = c.u32() as usize;
            let size = c.i32().max(0) as usize;
            // v38+ stores a record count after each (offset, size); it drives the
            // variable index widths (see `read_tables`).
            if entry >= 12 {
                counts.insert(*name, c.u32() as usize);
                c.position += entry - 12;
            }
            if offset < header_end && size != 0 || offset + size > data.len() {
                return Err(Error::BadSection(name));
            }
            sections.insert(*name, (offset, size));
        }

        let mut metadata = Self {
            version,
            strings: sections["string"],
            sections,
            counts,
            images: Vec::new(),
            assemblies: Vec::new(),
            type_definitions: Vec::new(),
            methods: Vec::new(),
            fields: Vec::new(),
            parameters: Vec::new(),
            properties: Vec::new(),
            events: Vec::new(),
            generic_containers: Vec::new(),
            generic_parameters: Vec::new(),
            nested_types: Vec::new(),
            interfaces: Vec::new(),
            generic_parameter_constraints: Vec::new(),
            field_default_values: Vec::new(),
            declaring_types: Vec::new(),
            default_value_by_field: HashMap::new(),
            data: Vec::new(),
        };
        metadata.data = data;
        metadata.read_tables()?;
        Ok(metadata)
    }

    /// A string from the `#Strings`-like string section.
    pub fn string(&self, index: u32) -> &str {
        let (offset, size) = self.strings;
        let heap = &self.data[offset..offset + size];
        let start = (index as usize).min(heap.len());
        let end = heap[start..]
            .iter()
            .position(|b| *b == 0)
            .map_or(heap.len(), |p| start + p);
        std::str::from_utf8(&heap[start..end]).unwrap_or("")
    }

    /// A type definition's own name, without namespace or declaring type.
    ///
    /// Panics if `index` is out of range.
    pub fn type_name(&self, index: TypeDefinitionIndex) -> &str {
        self.string(self.type_definitions[index as usize].name_index)
    }

    /// `Namespace.Name`, with `/` separating nested types.
    ///
    /// Panics if `index` is out of range.
    pub fn type_full_name(&self, index: TypeDefinitionIndex) -> String {
        // Innermost first; `parse` rejects nesting cycles and deep nesting.
        let mut chain = vec![index];
        let mut outermost = index;
        while let Some(parent) = self.declaring_type_definition(outermost) {
            chain.push(parent);
            outermost = parent;
        }
        let top = &self.type_definitions[outermost as usize];
        let mut full_name = match self.string(top.namespace_index) {
            "" => String::new(),
            ns => format!("{ns}."),
        };
        for (position, ty) in chain.iter().rev().enumerate() {
            if position > 0 {
                full_name.push('/');
            }
            full_name.push_str(self.type_name(*ty));
        }
        full_name
    }

    /// The index of the top-level type definition named `ty`, e.g.
    /// `metadata.find_type(WellKnown::System(SystemType::String))` or
    /// `metadata.find_type(("System", "String"))`.
    pub fn find_type(&self, ty: impl TypeName) -> Option<TypeDefinitionIndex> {
        let (namespace, name) = ty.type_name();
        self.type_definitions
            .iter()
            .position(|t| {
                t.declaring_type_index < 0
                    && self.string(t.namespace_index) == namespace.as_ref()
                    && self.string(t.name_index) == name.as_ref()
            })
            .map(|i| i as TypeDefinitionIndex)
    }

    /// The enclosing type definition, found through the nested type lists.
    pub fn declaring_type_definition(
        &self,
        index: TypeDefinitionIndex,
    ) -> Option<TypeDefinitionIndex> {
        self.declaring_types.get(index as usize).copied().flatten()
    }

    /// An image's file name, e.g. `Assembly-CSharp.dll`.
    pub fn image_name(&self, image: &ImageDefinition) -> &str {
        self.string(image.name_index)
    }

    /// Type definition indices belonging to `image`.
    pub fn image_types(&self, image: &ImageDefinition) -> std::ops::Range<TypeDefinitionIndex> {
        image.type_start..image.type_start + image.type_count as i32
    }

    /// The methods a type declares; empty if its range is out of bounds.
    pub fn type_methods(&self, t: &TypeDefinition) -> &[MethodDefinition] {
        let start = t.method_start.max(0) as usize;
        self.methods
            .get(start..start + t.method_count as usize)
            .unwrap_or(&[])
    }

    /// The fields a type declares; empty if its range is out of bounds.
    pub fn type_fields(&self, t: &TypeDefinition) -> &[FieldDefinition] {
        let start = t.field_start.max(0) as usize;
        self.fields
            .get(start..start + t.field_count as usize)
            .unwrap_or(&[])
    }

    /// The properties a type declares; empty if its range is out of bounds.
    pub fn type_properties(&self, t: &TypeDefinition) -> &[PropertyDefinition] {
        let start = t.property_start.max(0) as usize;
        self.properties
            .get(start..start + t.property_count as usize)
            .unwrap_or(&[])
    }

    /// The types nested directly in `t`, as [`TypeDefinitionIndex`]es; empty if
    /// its range is out of bounds. The reverse of
    /// [`declaring_type_definition`](Self::declaring_type_definition).
    pub fn type_nested_types(&self, t: &TypeDefinition) -> &[TypeDefinitionIndex] {
        let start = t.nested_types_start.max(0) as usize;
        self.nested_types
            .get(start..start + t.nested_type_count as usize)
            .unwrap_or(&[])
    }

    /// The interfaces `t` implements directly, as [`TypeIndex`]es into the
    /// binary's type table; empty if its range is out of bounds.
    pub fn type_interfaces(&self, t: &TypeDefinition) -> &[TypeIndex] {
        let start = t.interfaces_start.max(0) as usize;
        self.interfaces
            .get(start..start + t.interfaces_count as usize)
            .unwrap_or(&[])
    }

    /// The base type of `t` as a [`TypeIndex`] into the binary's type table, or
    /// `None` for `System.Object` and interfaces (which store -1). Resolving the
    /// index to a [`TypeDefinition`] needs the loaded binary's type table, so
    /// this is only the raw reference.
    pub fn type_parent(&self, t: &TypeDefinition) -> Option<TypeIndex> {
        (t.parent_index >= 0).then_some(t.parent_index)
    }

    /// The constant value record of a field, by its index into
    /// [`fields`](Self::fields), or `None` if it has none. Looks the field up
    /// as [`field_default_values`](Self::field_default_values) was parsed.
    pub fn field_default_value(&self, field_index: i32) -> Option<&FieldDefaultValue> {
        self.field_default_values
            .get(*self.default_value_by_field.get(&field_index)?)
    }

    /// Bytes of the default value data section from `index` on.
    pub fn default_value_data(&self, index: i32) -> &[u8] {
        let (offset, size) = self.sections["field_and_parameter_default_value_data"];
        let data = &self.data[offset..offset + size];
        usize::try_from(index)
            .ok()
            .and_then(|i| data.get(i..))
            .unwrap_or(&[])
    }

    /// The generic parameters of a [`GenericContainer`], by index into
    /// [`Metadata::generic_containers`] (e.g. a type's `generic_container_index`);
    /// empty for -1.
    pub fn generic_container_parameters(&self, container: i32) -> &[GenericParameter] {
        let Some(c) = usize::try_from(container)
            .ok()
            .and_then(|i| self.generic_containers.get(i))
        else {
            return &[];
        };
        let start = c.generic_parameter_start.max(0) as usize;
        self.generic_parameters
            .get(start..start + c.type_argc.max(0) as usize)
            .unwrap_or(&[])
    }

    /// A method's parameters, in order; empty if its range is out of bounds.
    pub fn method_parameters(&self, m: &MethodDefinition) -> &[ParameterDefinition] {
        let start = m.parameter_start.max(0) as usize;
        self.parameters
            .get(start..start + m.parameter_count as usize)
            .unwrap_or(&[])
    }

    /// The `(token, start_offset)` entries of the `attribute_data_range` section
    /// (v29+). Each `start_offset` indexes into [`Metadata::attribute_data`]; a
    /// range ends where the next entry begins, as the section is laid out in global
    /// offset order (`Il2CppCustomAttributeDataRange`).
    pub fn attribute_data_ranges(&self) -> Vec<(u32, u32)> {
        let (offset, size) = self.sections["attribute_data_range"];
        self.data[offset..offset + size]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                (
                    u32::from_le_bytes(c[0..4].try_into().unwrap()),
                    u32::from_le_bytes(c[4..8].try_into().unwrap()),
                )
            })
            .collect()
    }

    /// The raw `attribute_data` blob holding v29+ custom attribute values.
    pub fn attribute_data(&self) -> &[u8] {
        let (offset, size) = self.sections["attribute_data"];
        &self.data[offset..offset + size]
    }
}
