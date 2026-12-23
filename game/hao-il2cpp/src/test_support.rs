//! Builds `global-metadata.dat` bytes in code, for tests and for
//! [`fixtures`](crate::fixtures).

use crate::metadata::{section_names, SANITY};

/// One header section: its bytes and, for v38+, its record count.
pub(crate) struct Section {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub count: usize,
}

impl Section {
    pub fn new(name: &'static str, bytes: Vec<u8>, count: usize) -> Self {
        Self { name, bytes, count }
    }
}

/// A `global-metadata.dat` for `version` with the given sections filled in
/// and every other section empty.
pub(crate) fn metadata_bytes(version: u32, sections: &[Section]) -> Vec<u8> {
    let names = section_names(version).unwrap();
    let entry_size = if version >= 38 { 12 } else { 8 };
    let header_end = 8 + names.len() * entry_size;

    let mut header = Vec::new();
    header.extend_from_slice(&SANITY.to_le_bytes());
    header.extend_from_slice(&version.to_le_bytes());
    let mut body = Vec::new();
    for name in names {
        let section = sections.iter().find(|s| s.name == *name);
        let (offset, size, count) = match section {
            Some(s) => {
                let offset = header_end + body.len();
                body.extend_from_slice(&s.bytes);
                (offset, s.bytes.len(), s.count)
            }
            None => (0, 0, 0),
        };
        header.extend_from_slice(&(offset as u32).to_le_bytes());
        header.extend_from_slice(&(size as u32).to_le_bytes());
        if version >= 38 {
            header.extend_from_slice(&(count as u32).to_le_bytes());
        }
    }
    assert_eq!(header.len(), header_end);
    header.extend_from_slice(&body);
    header
}

/// Little-endian `u32`s, concatenated.
pub(crate) fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A v29 `Il2CppTypeDefinition` (88 bytes) with no members.
#[cfg(test)]
pub(crate) fn v29_type_definition(
    name_index: u32,
    nested_types_start: i32,
    nested_type_count: u16,
) -> Vec<u8> {
    let mut record = words(&[name_index, 0]);
    // byval, declaring, parent, element, generic container
    record.extend(words(&[0, u32::MAX, u32::MAX, u32::MAX, u32::MAX]));
    // flags; field, method, event, property starts
    record.extend(words(&[0, 0, 0, 0, 0]));
    record.extend(words(&[nested_types_start as u32]));
    // interfaces, vtable, interface offsets starts
    record.extend(words(&[0, 0, 0]));
    // method, property, field, event, nested type, vtable, interfaces,
    // interface offsets counts
    for count in [0u16, 0, 0, 0, nested_type_count, 0, 0, 0] {
        record.extend_from_slice(&count.to_le_bytes());
    }
    record.extend(words(&[0, 0x0200_0000])); // bitfield, token
    assert_eq!(record.len(), 88);
    record
}

/// A v29 `Il2CppImageDefinition` (40 bytes).
#[cfg(test)]
pub(crate) fn v29_image(
    name_index: u32,
    assembly_index: i32,
    type_start: i32,
    type_count: u32,
) -> Vec<u8> {
    words(&[
        name_index,
        assembly_index as u32,
        type_start as u32,
        type_count,
        0,
        0,
        u32::MAX,
        0,
        0,
        0,
    ])
}

/// A v29 `Il2CppAssemblyDefinition` (64 bytes).
#[cfg(test)]
pub(crate) fn v29_assembly(image_index: i32, name_index: u32) -> Vec<u8> {
    let mut record = words(&[image_index as u32, 0, 0, 0, name_index, 0, 0, 0, 0, 0]);
    record.extend(words(&[1, 0, 0, 0]));
    record.extend_from_slice(&[0; 8]);
    assert_eq!(record.len(), 64);
    record
}
