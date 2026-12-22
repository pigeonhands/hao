//! Reading the tables: a cursor over a section's bytes, the index widths of
//! each format version, and the record layouts.

use super::{
    AssemblyDefinition, EventDefinition, FieldDefaultValue, FieldDefinition, GenericContainer,
    GenericParameter, ImageDefinition, Metadata, MethodDefinition, ParameterDefinition,
    PropertyDefinition, TypeDefinition, TypeDefinitionIndex,
};
use crate::error::{Error, Result};

pub(super) struct Cursor<'a> {
    pub(super) data: &'a [u8],
    pub(super) position: usize,
}

impl Cursor<'_> {
    pub(super) fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let value = self.data[self.position..self.position + N]
            .try_into()
            .unwrap();
        self.position += N;
        value
    }
    pub(super) fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.bytes())
    }
    pub(super) fn i16(&mut self) -> i16 {
        i16::from_le_bytes(self.bytes())
    }
    pub(super) fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes())
    }
    pub(super) fn i32(&mut self) -> i32 {
        i32::from_le_bytes(self.bytes())
    }
    pub(super) fn u8(&mut self) -> u8 {
        let v = self.data[self.position];
        self.position += 1;
        v
    }
    /// Reads a variable-width metadata index (`width` of 1/2/4 bytes) as an
    /// unsigned value, widened to `i32`; the all-ones value is the `-1` sentinel.
    /// See [`index_size`]. v29/v31 pass `width == 4` (plain `i32`).
    pub(super) fn idx(&mut self, width: usize) -> i32 {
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
pub(super) const MAX_NESTING_DEPTH: usize = 128;

/// Whether the declaring types form a cycle or nest deeper than
/// [`MAX_NESTING_DEPTH`]. Each type is visited once.
pub(super) fn nesting_is_malformed(declaring_types: &[Option<TypeDefinitionIndex>]) -> bool {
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

impl Metadata {
    pub(super) fn table<T>(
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

    pub(super) fn read_tables(&mut self) -> Result<()> {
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
}
