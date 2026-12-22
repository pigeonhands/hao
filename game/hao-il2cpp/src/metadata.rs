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
//! let metadata = Metadata::from_path("Game_Data/il2cpp_data/Metadata/global-metadata.dat")?;
//! println!("metadata v{}", metadata.version);
//! for image in &metadata.images {
//!     println!("{}:", metadata.image_name(image));
//!     for index in metadata.image_types(image) {
//!         let ty = &metadata.type_definitions[index as usize];
//!         println!("    {} ({} methods)", metadata.type_full_name(index), ty.method_count);
//!     }
//! }
//! # Ok::<(), hao_il2cpp::Error>(())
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

struct Cursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl Cursor<'_> {
    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let value = self.data[self.position..self.position + N]
            .try_into()
            .unwrap();
        self.position += N;
        value
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.bytes())
    }
    fn i16(&mut self) -> i16 {
        i16::from_le_bytes(self.bytes())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes())
    }
    fn i32(&mut self) -> i32 {
        i32::from_le_bytes(self.bytes())
    }
    fn u8(&mut self) -> u8 {
        let v = self.data[self.position];
        self.position += 1;
        v
    }
    /// Reads a variable-width metadata index (`width` of 1/2/4 bytes) as an
    /// unsigned value, widened to `i32`; the all-ones value is the `-1` sentinel.
    /// See [`index_size`]. v29/v31 pass `width == 4` (plain `i32`).
    fn idx(&mut self, width: usize) -> i32 {
        match width {
            1 => match self.u8() {
                0xFF => -1,
                v => v as i32,
            },
            2 => match self.u16() {
                0xFFFF => -1,
                v => v as i32,
            },
            _ => self.i32(),
        }
    }
}

/// In v38+, index fields are as narrow as their
/// target table's record count allows — 1 byte for ≤255, 2 for ≤65535, else 4.
fn index_size(count: usize) -> usize {
    if count <= 0xFF {
        1
    } else if count <= 0xFFFF {
        2
    } else {
        4
    }
}

/// The width of a v38+ `TypeIndex`, inferred from the parameter section: each
/// record is `name(u32) token(u32) typeIndex`. Only 1, 2 and 4 are index widths.
fn parameter_type_index_width(section_size: usize, record_count: usize) -> Result<usize> {
    if record_count == 0 || !section_size.is_multiple_of(record_count) {
        return Err(Error::BadSection("parameters"));
    }
    match (section_size / record_count).checked_sub(8) {
        Some(width @ (1 | 2 | 4)) => Ok(width),
        Some(_) | None => Err(Error::BadSection("parameters")),
    }
}

/// The deepest type nesting accepted. Real code nests a handful of levels;
/// the limit keeps the walks over declaring types short.
const MAX_NESTING_DEPTH: usize = 128;

/// Whether the declaring types form a cycle or nest deeper than
/// [`MAX_NESTING_DEPTH`]. Each type is visited once.
fn nesting_is_malformed(declaring_types: &[Option<TypeDefinitionIndex>]) -> bool {
    // 0: not visited yet; usize::MAX: on the current path; otherwise depth + 1.
    const ON_PATH: usize = usize::MAX;
    let mut depths = vec![0usize; declaring_types.len()];
    let mut path = Vec::new();
    for start in 0..declaring_types.len() {
        let mut current = Some(start);
        let mut base_depth = 0;
        while let Some(index) = current {
            match depths[index] {
                ON_PATH => return true,
                0 => {
                    depths[index] = ON_PATH;
                    path.push(index);
                    current = declaring_types[index]
                        .and_then(|parent| usize::try_from(parent).ok())
                        .filter(|parent| *parent < declaring_types.len());
                }
                known => {
                    base_depth = known;
                    current = None;
                }
            }
        }
        // `path` runs innermost to outermost; fill depths from the outside in.
        for (outward, index) in path.drain(..).rev().enumerate() {
            let depth = base_depth + outward + 1;
            if depth > MAX_NESTING_DEPTH + 1 {
                return true;
            }
            depths[index] = depth;
        }
    }
    false
}

/// An index into the binary's `Il2CppType` table.
pub type TypeIndex = i32;
/// An index into [`Metadata::type_definitions`].
pub type TypeDefinitionIndex = i32;

/// `Il2CppImageDefinition`: one image (module) of the game, e.g.
/// `Assembly-CSharp.dll`, and the range of type definitions it owns.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ImageDefinition {
    /// The image's file name, e.g. `Assembly-CSharp.dll`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Index into [`Metadata::assemblies`] of the assembly this image belongs to.
    pub assembly_index: i32,
    /// Index into [`Metadata::type_definitions`] of this image's first type.
    ///
    /// v39 doesn't store it; it's computed as a running total, since types are laid out in image order.
    pub type_start: i32,
    /// How many type definitions the image owns, from `type_start` on.
    pub type_count: u32,
    /// Index into the `exported_type_definitions` section of this image's first exported type.
    pub exported_type_start: i32,
    /// How many exported types (e.g. type forwarders) the image has.
    pub exported_type_count: u32,
    /// Index into [`Metadata::methods`] of the entry point (`Main`), or -1.
    pub entry_point_index: i32,
    /// The image's module metadata token.
    pub token: u32,
    /// Index into the `attribute_data_range` section of this image's first attribute range.
    pub custom_attribute_start: i32,
    /// How many attribute ranges the image has. Always 0 for v39, which doesn't store it.
    pub custom_attribute_count: u32,
}

/// `Il2CppAssemblyDefinition`: an assembly's identity and the image that holds it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AssemblyDefinition {
    /// Index into [`Metadata::images`] of this assembly's image.
    pub image_index: i32,
    /// The assembly's metadata token.
    pub token: u32,
    /// Index into the `referenced_assemblies` section of the first assembly this one references.
    pub referenced_assembly_start: i32,
    /// How many assemblies this one references.
    pub referenced_assembly_count: i32,
    /// The assembly's simple name, e.g. `Assembly-CSharp`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The assembly's culture, empty for neutral. Index into the string pool; read it with [`Metadata::string`].
    pub culture_index: u32,
    /// The assembly's public key, as an escaped string. Index into the string pool; read it with [`Metadata::string`].
    pub public_key_index: u32,
    /// The hash algorithm id (`AssemblyHashAlgorithm`).
    pub hash_alg: u32,
    /// The length of the assembly hash.
    pub hash_len: i32,
    /// `AssemblyFlags`, e.g. whether the public key is full or a token.
    pub flags: u32,
    /// `[major, minor, build, revision]`.
    pub version: [i32; 4],
    /// The last 8 bytes of the public key's hash; all zero for an unsigned assembly.
    pub public_key_token: [u8; 8],
}

/// `Il2CppTypeDefinition`: one type's name, flags, base type and the ranges
/// of its members in the other tables.
///
/// Each `*_start` indexes the matching [`Metadata`] table and pairs with its
/// `*_count`; [`Metadata::type_methods`] and [`Metadata::type_fields`] slice
/// them for you.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeDefinition {
    /// The type's name, with the `` `N `` arity suffix for generics. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The type's namespace, empty for nested types and the global namespace. Index into the string pool; read it with [`Metadata::string`].
    pub namespace_index: u32,
    /// This type itself in the binary's `Il2CppType` table (see [`Binary::type_at`](crate::Binary::type_at)).
    pub byval_type_index: TypeIndex,
    /// The enclosing type, as a [`TypeIndex`], or -1 for a top-level type.
    pub declaring_type_index: TypeIndex,
    /// The base type, as a [`TypeIndex`], or -1 (`System.Object`, interfaces).
    pub parent_index: TypeIndex,
    /// For an enum, its underlying type as a [`TypeIndex`]; otherwise -1.
    ///
    /// v39 doesn't store it, so it's always -1 there.
    pub element_type_index: TypeIndex,
    /// Index into [`Metadata::generic_containers`] if the type is generic, or -1.
    pub generic_container_index: i32,
    /// `TypeAttributes`: visibility, layout, class semantics (class or interface), etc.
    pub flags: u32,
    /// Index into [`Metadata::fields`] of the first field.
    pub field_start: i32,
    /// Index into [`Metadata::methods`] of the first method.
    pub method_start: i32,
    /// Index into [`Metadata::events`] of the first event.
    pub event_start: i32,
    /// Index into [`Metadata::properties`] of the first property.
    pub property_start: i32,
    /// Index into [`Metadata::nested_types`] of the first nested type.
    pub nested_types_start: i32,
    /// Index into [`Metadata::interfaces`] of the first implemented interface.
    pub interfaces_start: i32,
    /// Index into the `vtable_methods` section of the first vtable slot.
    pub vtable_start: i32,
    /// Index into the `interface_offsets` section of the first interface's vtable offset.
    pub interface_offsets_start: i32,
    /// How many methods the type declares.
    pub method_count: u16,
    /// How many properties the type declares.
    pub property_count: u16,
    /// How many fields the type declares.
    pub field_count: u16,
    /// How many events the type declares.
    pub event_count: u16,
    /// How many types are nested directly in this one.
    pub nested_type_count: u16,
    /// How many vtable slots the type has.
    pub vtable_count: u16,
    /// How many interfaces the type implements directly.
    pub interfaces_count: u16,
    /// How many interface vtable offsets the type has.
    pub interface_offsets_count: u16,
    /// Packed flags (IL2CPP's `bitfield`): value type, enum, has finalizer, has cctor, blittable, and the packing size.
    pub bitfield: u32,
    /// The type's `TypeDef` metadata token in its image.
    pub token: u32,
}

/// `Il2CppMethodDefinition`: one method's name, signature and flags.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodDefinition {
    /// The method's name, e.g. `.ctor` or `Update`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The type that declares the method.
    pub declaring_type: TypeDefinitionIndex,
    /// The return type, as a [`TypeIndex`].
    pub return_type: TypeIndex,
    /// Index into [`Metadata::parameters`] of the first parameter; see [`Metadata::method_parameters`].
    pub parameter_start: i32,
    /// Index into [`Metadata::generic_containers`] if the method is generic, or -1.
    pub generic_container_index: i32,
    /// The method's `MethodDef` metadata token in its image; its RID indexes the image's method pointers in [`CodeGenModule`](crate::binary::CodeGenModule).
    pub token: u32,
    /// `MethodAttributes`: visibility, `static`, `virtual`, `abstract`, etc.
    pub flags: u16,
    /// `MethodImplAttributes`: e.g. `InternalCall`, `Synchronized`.
    pub iflags: u16,
    /// The method's vtable slot, or `0xFFFF` if it has none.
    pub slot: u16,
    /// How many parameters the method takes, not counting `this`.
    pub parameter_count: u16,
}

/// `Il2CppFieldDefinition`: one field's name and type.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldDefinition {
    /// The field's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The field's type, as a [`TypeIndex`]. Its `attrs` carry the field's `FieldAttributes` (e.g. `static`).
    pub type_index: TypeIndex,
    /// The field's `Field` metadata token in its image.
    pub token: u32,
}

/// `Il2CppParameterDefinition`: one method parameter's name and type.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ParameterDefinition {
    /// The parameter's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The parameter's `Param` metadata token in its image.
    pub token: u32,
    /// The parameter's type, as a [`TypeIndex`]. Its `attrs` carry the `ParamAttributes` (e.g. `out`).
    pub type_index: TypeIndex,
}

/// `Il2CppPropertyDefinition`: a property and its accessors.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct PropertyDefinition {
    /// The property's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Method index relative to the declaring type's `method_start`, or -1.
    pub get: i32,
    /// The setter, as for `get`.
    pub set: i32,
    /// `PropertyAttributes`.
    pub attrs: u32,
    /// The property's `Property` metadata token in its image.
    pub token: u32,
}

/// `Il2CppEventDefinition`: an event and its accessors.
///
/// Each accessor is a method index relative to the declaring type's
/// `method_start`, or -1 if it has none.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct EventDefinition {
    /// The event's name. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// The event's delegate type, as a [`TypeIndex`].
    pub type_index: TypeIndex,
    /// The `add` accessor.
    pub add: i32,
    /// The `remove` accessor.
    pub remove: i32,
    /// The `raise` accessor; C# never emits one, so usually -1.
    pub raise: i32,
    /// The event's `Event` metadata token in its image.
    pub token: u32,
}

/// `Il2CppGenericContainer`: the generic parameter list of a generic type or method.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericContainer {
    /// A type definition index, or a method index when `is_method`.
    pub owner_index: i32,
    /// How many generic parameters it has.
    pub type_argc: i32,
    /// Whether the owner is a method rather than a type.
    pub is_method: bool,
    /// Index into [`Metadata::generic_parameters`] of the first parameter; see [`Metadata::generic_container_parameters`].
    pub generic_parameter_start: i32,
}

/// `Il2CppGenericParameter`: one generic parameter, e.g. the `T` of `List<T>`.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct GenericParameter {
    /// Index into [`Metadata::generic_containers`] of the container it belongs to.
    pub owner_index: i32,
    /// The parameter's name, e.g. `T`. Index into the string pool; read it with [`Metadata::string`].
    pub name_index: u32,
    /// Index into [`Metadata::generic_parameter_constraints`] of its first constraint.
    pub constraints_start: i16,
    /// How many type constraints it has.
    pub constraints_count: i16,
    /// Its position in the owner's parameter list, from 0.
    pub num: u16,
    /// `GenericParameterAttributes`: variance and `class` / `struct` / `new()` constraints.
    pub flags: u16,
}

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

/// `Il2CppFieldDefaultValue`: a constant value for a field, stored in the
/// default value data section.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct FieldDefaultValue {
    /// Index into [`Metadata::fields`] of the field it belongs to.
    pub field_index: i32,
    /// The constant's type, as a [`TypeIndex`], which says how to decode the data.
    pub type_index: TypeIndex,
    /// Where the value starts in the default value data; read it with [`Metadata::default_value_data`].
    pub data_index: i32,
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

    fn table<T>(
        &self,
        name: &'static str,
        size: usize,
        read: impl Fn(&mut Cursor) -> T,
    ) -> Result<Vec<T>> {
        let (offset, length) = self.sections[name];
        if size == 0 || length % size != 0 {
            return Err(Error::BadSection(name));
        }
        // v38+ headers carry each table's record count; the record size derived
        // from the index widths must reproduce it.
        if let Some(&count) = self.counts.get(name) {
            if length / size != count {
                return Err(Error::BadSection(name));
            }
        }
        let mut c = Cursor {
            data: &self.data[offset..offset + length],
            position: 0,
        };
        Ok((0..length / size).map(|_| read(&mut c)).collect())
    }

    fn read_tables(&mut self) -> Result<()> {
        let v39 = self.version >= 39;
        // v38+ narrows index fields to the width their target table's count needs
        // (see `index_size`). `TypeIndex` can't be sized from a count
        // here (the Il2CppType table lives in the binary), so it's inferred from
        // the parameter record's stride: a parameter is `name(u32) token(u32)
        // typeIndex`, so `typeIndex = stride - 8`. Older versions use 4-byte indices.
        let count_driven = self.version >= 38;
        let (type_index, type_def_index, gc_index, param_index) = if count_driven {
            let (_, psize) = self.sections["parameters"];
            let pcount = self.counts["parameters"];
            (
                parameter_type_index_width(psize, pcount)?,
                index_size(self.counts["type_definitions"]),
                index_size(self.counts["generic_containers"]),
                index_size(pcount),
            )
        } else {
            (4, 4, 4, 4)
        };
        if count_driven {
            // Unity 6 packs the image record unaligned and no longer stores
            // type_start; type_count is at offset 10 and types are laid out in
            // image order, so type_start is filled in as a running total below.
            self.images = self.table("images", 36, |c| {
                let name_index = c.u32();
                let assembly_index = c.i32();
                let _pad = c.u16();
                let type_count = c.u32();
                let (token, entry_point_index, exported_type_start) = (c.u32(), c.i32(), c.i32());
                let (exported_type_count, custom_attribute_start) = (c.u32(), c.i32());
                let _tail = c.u16();
                ImageDefinition {
                    name_index,
                    assembly_index,
                    token,
                    entry_point_index,
                    exported_type_start,
                    exported_type_count,
                    custom_attribute_start,
                    custom_attribute_count: 0,
                    type_start: 0,
                    type_count,
                }
            })?;
            let mut start = 0;
            for image in &mut self.images {
                image.type_start = start;
                start += image.type_count as i32;
            }
            self.assemblies = self.table("assemblies", 68, |c| {
                let (image_index, token) = (c.i32(), c.u32());
                let (referenced_assembly_start, referenced_assembly_count) = (c.i32(), c.i32());
                let _custom_attribute_start = c.i32();
                AssemblyDefinition {
                    image_index,
                    token,
                    referenced_assembly_start,
                    referenced_assembly_count,
                    name_index: c.u32(),
                    culture_index: c.u32(),
                    public_key_index: c.u32(),
                    hash_alg: c.u32(),
                    hash_len: c.i32(),
                    flags: c.u32(),
                    version: [c.i32(), c.i32(), c.i32(), c.i32()],
                    public_key_token: c.bytes(),
                }
            })?;
        } else {
            self.images = self.table("images", 40, |c| ImageDefinition {
                name_index: c.u32(),
                assembly_index: c.i32(),
                type_start: c.i32(),
                type_count: c.u32(),
                exported_type_start: c.i32(),
                exported_type_count: c.u32(),
                entry_point_index: c.i32(),
                token: c.u32(),
                custom_attribute_start: c.i32(),
                custom_attribute_count: c.u32(),
            })?;
            self.assemblies = self.table("assemblies", 64, |c| AssemblyDefinition {
                image_index: c.i32(),
                token: c.u32(),
                referenced_assembly_start: c.i32(),
                referenced_assembly_count: c.i32(),
                name_index: c.u32(),
                culture_index: c.u32(),
                public_key_index: c.u32(),
                hash_alg: c.u32(),
                hash_len: c.i32(),
                flags: c.u32(),
                version: [c.i32(), c.i32(), c.i32(), c.i32()],
                public_key_token: c.bytes(),
            })?;
        }
        // v38+: byval/declaring/parent are `TypeIndex` and generic_container is a
        // `GenericContainerIndex`, each narrowed per table size; v39 also drops
        // `element_type_index` (rebuilt for enums from their `value__` field).
        // v29/v31 read every index as a 4-byte int.
        self.type_definitions = if count_driven {
            let size = 8
                + 3 * type_index
                + if v39 { 0 } else { type_index }
                + gc_index
                + 4
                + 8 * 4
                + 8 * 2
                + 8;
            self.table("type_definitions", size, |c| {
                let name_index = c.u32();
                let namespace_index = c.u32();
                let byval_type_index = c.idx(type_index);
                let declaring_type_index = c.idx(type_index);
                let parent_index = c.idx(type_index);
                let element_type_index = if v39 { -1 } else { c.idx(type_index) };
                let generic_container_index = c.idx(gc_index);
                TypeDefinition {
                    name_index,
                    namespace_index,
                    byval_type_index,
                    declaring_type_index,
                    parent_index,
                    element_type_index,
                    generic_container_index,
                    flags: c.u32(),
                    field_start: c.i32(),
                    method_start: c.i32(),
                    event_start: c.i32(),
                    property_start: c.i32(),
                    nested_types_start: c.i32(),
                    interfaces_start: c.i32(),
                    vtable_start: c.i32(),
                    interface_offsets_start: c.i32(),
                    method_count: c.u16(),
                    property_count: c.u16(),
                    field_count: c.u16(),
                    event_count: c.u16(),
                    nested_type_count: c.u16(),
                    vtable_count: c.u16(),
                    interfaces_count: c.u16(),
                    interface_offsets_count: c.u16(),
                    bitfield: c.u32(),
                    token: c.u32(),
                }
            })?
        } else {
            self.table("type_definitions", 88, |c| TypeDefinition {
                name_index: c.u32(),
                namespace_index: c.u32(),
                byval_type_index: c.i32(),
                declaring_type_index: c.i32(),
                parent_index: c.i32(),
                element_type_index: c.i32(),
                generic_container_index: c.i32(),
                flags: c.u32(),
                field_start: c.i32(),
                method_start: c.i32(),
                event_start: c.i32(),
                property_start: c.i32(),
                nested_types_start: c.i32(),
                interfaces_start: c.i32(),
                vtable_start: c.i32(),
                interface_offsets_start: c.i32(),
                method_count: c.u16(),
                property_count: c.u16(),
                field_count: c.u16(),
                event_count: c.u16(),
                nested_type_count: c.u16(),
                vtable_count: c.u16(),
                interfaces_count: c.u16(),
                interface_offsets_count: c.u16(),
                bitfield: c.u32(),
                token: c.u32(),
            })?
        };
        // v38+: declaring_type is a TypeDefinitionIndex, return_type a TypeIndex,
        // parameter_start a ParameterIndex (each narrowed per table size), and the
        // v31 return_parameter_token is still present (read and discarded).
        self.methods = if count_driven {
            let size = 4 + type_def_index + type_index + 4 + param_index + gc_index + 4 + 2 * 4;
            self.table("methods", size, |c| {
                let name_index = c.u32();
                let declaring_type = c.idx(type_def_index);
                let return_type = c.idx(type_index);
                let _return_parameter_token = c.u32();
                let parameter_start = c.idx(param_index);
                let generic_container_index = c.idx(gc_index);
                MethodDefinition {
                    name_index,
                    declaring_type,
                    return_type,
                    parameter_start,
                    generic_container_index,
                    token: c.u32(),
                    flags: c.u16(),
                    iflags: c.u16(),
                    slot: c.u16(),
                    parameter_count: c.u16(),
                }
            })?
        } else if self.version >= 31 {
            // v31 inserted a `returnParameterToken` (u32) right after `return_type`,
            // growing the aligned record to 36 bytes; the field is unused here and
            // discarded. This layout is unverified against a real v31 game.
            self.table("methods", 36, |c| {
                let name_index = c.u32();
                let declaring_type = c.i32();
                let return_type = c.i32();
                let _return_parameter_token = c.u32();
                MethodDefinition {
                    name_index,
                    declaring_type,
                    return_type,
                    parameter_start: c.i32(),
                    generic_container_index: c.i32(),
                    token: c.u32(),
                    flags: c.u16(),
                    iflags: c.u16(),
                    slot: c.u16(),
                    parameter_count: c.u16(),
                }
            })?
        } else {
            self.table("methods", 32, |c| MethodDefinition {
                name_index: c.u32(),
                declaring_type: c.i32(),
                return_type: c.i32(),
                parameter_start: c.i32(),
                generic_container_index: c.i32(),
                token: c.u32(),
                flags: c.u16(),
                iflags: c.u16(),
                slot: c.u16(),
                parameter_count: c.u16(),
            })?
        };
        self.fields = self.table("fields", 8 + type_index, |c| FieldDefinition {
            name_index: c.u32(),
            type_index: c.idx(type_index),
            token: c.u32(),
        })?;
        self.parameters = self.table("parameters", 8 + type_index, |c| ParameterDefinition {
            name_index: c.u32(),
            token: c.u32(),
            type_index: c.idx(type_index),
        })?;
        self.properties = self.table("properties", 20, |c| PropertyDefinition {
            name_index: c.u32(),
            get: c.i32(),
            set: c.i32(),
            attrs: c.u32(),
            token: c.u32(),
        })?;
        self.events = self.table("events", 20 + type_index, |c| EventDefinition {
            name_index: c.u32(),
            type_index: c.idx(type_index),
            add: c.i32(),
            remove: c.i32(),
            raise: c.i32(),
            token: c.u32(),
        })?;
        self.generic_containers = self.table("generic_containers", 16, |c| GenericContainer {
            owner_index: c.i32(),
            type_argc: c.i32(),
            is_method: c.i32() != 0,
            generic_parameter_start: c.i32(),
        })?;
        // owner_index is a GenericContainerIndex (v38+ narrows it per table size),
        // so name_index then sits right after it.
        self.generic_parameters =
            self.table("generic_parameters", gc_index + 12, |c| GenericParameter {
                owner_index: c.idx(gc_index),
                name_index: c.u32(),
                constraints_start: c.i16(),
                constraints_count: c.i16(),
                num: c.u16(),
                flags: c.u16(),
            })?;
        self.nested_types = self.table("nested_types", 4, |c| c.i32())?;
        // Interface and constraint lists hold `TypeIndex` entries (v38+ narrows them).
        self.interfaces = self.table("interfaces", type_index, |c| c.idx(type_index))?;
        self.generic_parameter_constraints =
            self.table("generic_parameter_constraints", type_index, |c| {
                c.idx(type_index)
            })?;
        self.field_default_values = self.table("field_default_values", 8 + type_index, |c| {
            FieldDefaultValue {
                field_index: c.i32(),
                type_index: c.idx(type_index),
                data_index: c.i32(),
            }
        })?;
        for (position, default) in self.field_default_values.iter().enumerate() {
            self.default_value_by_field
                .entry(default.field_index)
                .or_insert(position);
        }
        self.declaring_types = vec![None; self.type_definitions.len()];
        for (i, t) in self.type_definitions.iter().enumerate() {
            let start = t.nested_types_start.max(0) as usize;
            for nested in self
                .nested_types
                .get(start..start + t.nested_type_count as usize)
                .unwrap_or(&[])
            {
                if let Some(slot) = usize::try_from(*nested)
                    .ok()
                    .and_then(|n| self.declaring_types.get_mut(n))
                {
                    *slot = Some(i as TypeDefinitionIndex);
                }
            }
        }
        if nesting_is_malformed(&self.declaring_types) {
            return Err(Error::BadSection("nested_types"));
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid `global-metadata.dat` for `version` whose only
    /// non-empty section is `methods`, carrying the raw bytes `method`.
    fn metadata_with_method(version: u32, method: &[u8]) -> Vec<u8> {
        let names = section_names(version).unwrap();
        let header_end = 8 + names.len() * header_entry_size(version);
        let methods_index = names.iter().position(|n| *n == "methods").unwrap();

        let mut buf = Vec::new();
        buf.extend_from_slice(&SANITY.to_le_bytes());
        buf.extend_from_slice(&version.to_le_bytes());
        for (i, _) in names.iter().enumerate() {
            if i == methods_index {
                buf.extend_from_slice(&(header_end as u32).to_le_bytes());
                buf.extend_from_slice(&(method.len() as u32).to_le_bytes());
            } else {
                buf.extend_from_slice(&0u32.to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        assert_eq!(buf.len(), header_end);
        buf.extend_from_slice(method);
        buf
    }

    /// v31 dispatch: the method record is 36 bytes with a `returnParameterToken`
    /// inserted after `return_type` that must be skipped, not surfaced as any
    /// later field. (Reference layout; no real v31 game to validate against.)
    #[test]
    fn finds_a_fields_default_value_by_field_index() {
        // (field, type, data) records; not in field order, field 7 listed twice.
        let records = words(&[7, 1, 10, 3, 2, 20, 7, 3, 30]);
        let metadata = Metadata::parse(metadata_bytes(
            29,
            &[Section::new("field_default_values", records, 3)],
        ))
        .unwrap();
        let data_index = |field| metadata.field_default_value(field).map(|d| d.data_index);
        assert_eq!(data_index(3), Some(20));
        assert_eq!(data_index(7), Some(10));
        assert_eq!(data_index(4), None);
        assert_eq!(data_index(-1), None);
    }

    #[test]
    fn v31_method_record_skips_return_parameter_token() {
        let mut m = Vec::new();
        for v in [11u32, 22, 33, 0xDEAD_BEEF, 44, 55, 66] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        for v in [7u16, 8, 9, 10] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(m.len(), 36);

        let md = Metadata::parse(metadata_with_method(31, &m)).unwrap();
        assert_eq!(md.version, 31);
        assert_eq!(md.methods.len(), 1);
        let method = &md.methods[0];
        assert_eq!(method.name_index, 11);
        assert_eq!(method.declaring_type, 22);
        assert_eq!(method.return_type, 33);
        // 0xDEADBEEF was the returnParameterToken and must be discarded.
        assert_eq!(method.parameter_start, 44);
        assert_eq!(method.generic_container_index, 55);
        assert_eq!(method.token, 66);
        assert_eq!(method.flags, 7);
        assert_eq!(method.parameter_count, 10);
    }

    /// v29 stays a 32-byte record with no `returnParameterToken`.
    #[test]
    fn v29_method_record_is_unchanged() {
        let mut m = Vec::new();
        for v in [11u32, 22, 33, 44, 55, 66] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        for v in [7u16, 8, 9, 10] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(m.len(), 32);

        let md = Metadata::parse(metadata_with_method(29, &m)).unwrap();
        assert_eq!(md.methods.len(), 1);
        let method = &md.methods[0];
        assert_eq!(method.return_type, 33);
        assert_eq!(method.parameter_start, 44);
        assert_eq!(method.generic_container_index, 55);
    }

    use crate::test_support::{metadata_bytes, v29_type_definition, words, Section};

    fn is_bad_section(result: Result<Metadata>, section: &str) -> bool {
        matches!(result, Err(Error::BadSection(name)) if name == section)
    }

    #[test]
    fn v39_parameters_without_a_record_count_are_rejected() {
        let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; 12], 0)]);
        assert!(is_bad_section(Metadata::parse(bytes), "parameters"));
    }

    #[test]
    fn v39_type_index_width_must_be_an_index_width() {
        // Strides of 8, 11 and 16 bytes give type index widths of 0, 3 and 8.
        for stride in [8usize, 11, 16] {
            let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; stride * 2], 2)]);
            assert!(
                is_bad_section(Metadata::parse(bytes), "parameters"),
                "stride {stride}"
            );
        }
        // A size that isn't a whole number of records.
        let bytes = metadata_bytes(39, &[Section::new("parameters", vec![0; 25], 2)]);
        assert!(is_bad_section(Metadata::parse(bytes), "parameters"));
    }

    #[test]
    fn v39_table_size_must_match_its_record_count() {
        let parameters = Section::new("parameters", vec![0; 12], 1);
        // A field is `name(u32) typeIndex(4) token(u32)` here: 12 bytes, so 2 records.
        let fields = Section::new("fields", vec![0; 24], 5);
        let bytes = metadata_bytes(39, &[parameters, fields]);
        assert!(is_bad_section(Metadata::parse(bytes), "fields"));

        let parameters = Section::new("parameters", vec![0; 12], 1);
        let fields = Section::new("fields", vec![0; 24], 2);
        let metadata = Metadata::parse(metadata_bytes(39, &[parameters, fields])).unwrap();
        assert_eq!(metadata.fields.len(), 2);
    }

    /// v29 metadata with one type definition per `nested_lists` entry, each
    /// listing the given nested type indices.
    fn v29_with_nesting(nested_lists: &[&[i32]]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut nested = Vec::new();
        for list in nested_lists {
            types.extend(v29_type_definition(
                1,
                (nested.len() / 4) as i32,
                list.len() as u16,
            ));
            for index in *list {
                nested.extend_from_slice(&index.to_le_bytes());
            }
        }
        metadata_bytes(
            29,
            &[
                Section::new("string", b"\0T\0".to_vec(), 0),
                Section::new("type_definitions", types, 0),
                Section::new("nested_types", nested, 0),
            ],
        )
    }

    #[test]
    fn nesting_cycles_are_rejected() {
        let two_cycle = v29_with_nesting(&[&[1], &[0]]);
        assert!(is_bad_section(Metadata::parse(two_cycle), "nested_types"));
        let self_nested = v29_with_nesting(&[&[0]]);
        assert!(is_bad_section(Metadata::parse(self_nested), "nested_types"));
    }

    #[test]
    fn nesting_deeper_than_the_limit_is_rejected() {
        let chain = |length: usize| -> Vec<Vec<i32>> {
            (0..length)
                .map(|i| {
                    if i + 1 < length {
                        vec![i as i32 + 1]
                    } else {
                        vec![]
                    }
                })
                .collect()
        };
        let lists = chain(MAX_NESTING_DEPTH + 1);
        let refs: Vec<&[i32]> = lists.iter().map(Vec::as_slice).collect();
        let metadata = Metadata::parse(v29_with_nesting(&refs)).unwrap();
        let innermost = MAX_NESTING_DEPTH as TypeDefinitionIndex;
        let expected = vec!["T"; MAX_NESTING_DEPTH + 1].join("/");
        assert_eq!(metadata.type_full_name(innermost), expected);

        let lists = chain(MAX_NESTING_DEPTH + 2);
        let refs: Vec<&[i32]> = lists.iter().map(Vec::as_slice).collect();
        assert!(is_bad_section(
            Metadata::parse(v29_with_nesting(&refs)),
            "nested_types"
        ));
    }

    #[test]
    fn unknown_version_is_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&SANITY.to_le_bytes());
        buf.extend_from_slice(&30u32.to_le_bytes());
        assert!(matches!(
            Metadata::parse(buf),
            Err(Error::UnsupportedVersion(30))
        ));
    }
}
