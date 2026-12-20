use std::collections::HashMap;

use crate::dotnet::signature::encode_compressed_u32;

#[derive(Debug)]
pub(crate) struct StringsHeap {
    pub data: Vec<u8>,
    map: HashMap<String, u32>,
}

impl Default for StringsHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            map: HashMap::new(),
        }
    }
}

impl StringsHeap {
    pub fn add(&mut self, value: &str) -> u32 {
        if value.is_empty() {
            return 0;
        }
        if let Some(offset) = self.map.get(value) {
            return *offset;
        }
        let offset = self.data.len() as u32;
        self.data.extend_from_slice(value.as_bytes());
        self.data.push(0);
        self.map.insert(value.to_owned(), offset);
        offset
    }

    /// Appends `value` (NUL-terminated) without consulting or updating the
    /// dedup map, so an identical string already present is stored again.
    /// Returns the offset of the fresh copy.
    pub fn add_no_dedup(&mut self, value: &str) -> u32 {
        let offset = self.data.len() as u32;
        self.data.extend_from_slice(value.as_bytes());
        self.data.push(0);
        offset
    }

    /// Appends raw bytes to the heap verbatim (no terminator, no dedup) and
    /// returns the offset they start at.
    pub fn push_raw(&mut self, bytes: &[u8]) -> u32 {
        let offset = self.data.len() as u32;
        self.data.extend_from_slice(bytes);
        offset
    }
}

#[derive(Debug)]
pub(crate) struct BlobHeap {
    pub data: Vec<u8>,
    map: HashMap<Vec<u8>, u32>,
}

impl Default for BlobHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            map: HashMap::new(),
        }
    }
}

impl BlobHeap {
    pub fn add(&mut self, value: &[u8]) -> u32 {
        if value.is_empty() {
            return 0;
        }
        if let Some(offset) = self.map.get(value) {
            return *offset;
        }
        let offset = self.data.len() as u32;
        encode_compressed_u32(&mut self.data, value.len() as u32).expect("blob too large");
        self.data.extend_from_slice(value);
        self.map.insert(value.to_vec(), offset);
        offset
    }

    /// Appends a length-prefixed blob without consulting or updating the dedup
    /// map, so identical bytes already present are stored again. Returns the
    /// offset of the fresh copy.
    pub fn add_no_dedup(&mut self, value: &[u8]) -> u32 {
        let offset = self.data.len() as u32;
        encode_compressed_u32(&mut self.data, value.len() as u32).expect("blob too large");
        self.data.extend_from_slice(value);
        offset
    }

    /// Appends raw bytes to the heap verbatim (no length prefix, no dedup) and
    /// returns the offset they start at.
    pub fn push_raw(&mut self, bytes: &[u8]) -> u32 {
        let offset = self.data.len() as u32;
        self.data.extend_from_slice(bytes);
        offset
    }
}

#[derive(Debug, Default)]
pub(crate) struct GuidHeap {
    pub data: Vec<u8>,
    map: HashMap<[u8; 16], u32>,
}

impl GuidHeap {
    /// Returns the 1 based index of the guid, 0 for nil.
    pub fn add(&mut self, guid: &uuid::Uuid) -> u32 {
        if guid.is_nil() {
            return 0;
        }
        let bytes = guid.to_bytes_le();
        if let Some(&index) = self.map.get(&bytes) {
            return index;
        }
        self.data.extend_from_slice(&bytes);
        let index = (self.data.len() / 16) as u32;
        self.map.insert(bytes, index);
        index
    }
}

#[derive(Debug)]
pub(crate) struct UserStringHeap {
    pub data: Vec<u8>,
    map: HashMap<String, u32>,
    /// Literals that aren't valid UTF-16, keyed by their code units. They can
    /// never equal a `map` key, so the two dedup independently.
    raw_map: HashMap<Vec<u16>, u32>,
}

impl Default for UserStringHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            map: HashMap::new(),
            raw_map: HashMap::new(),
        }
    }
}

impl UserStringHeap {
    pub fn add(&mut self, value: &str) -> u32 {
        if let Some(offset) = self.map.get(value) {
            return *offset;
        }
        // Count the units without materializing them, then stream them in.
        let offset = self.append(value.encode_utf16().count(), value.encode_utf16());
        self.map.insert(value.to_owned(), offset);
        offset
    }

    /// Interns a literal given as raw UTF-16 code units, which may hold an
    /// unpaired surrogate. Valid UTF-16 shares the [`add`](Self::add) entry.
    pub fn add_utf16(&mut self, units: &[u16]) -> u32 {
        if let Ok(value) = String::from_utf16(units) {
            return self.add(&value);
        }
        if let Some(offset) = self.raw_map.get(units) {
            return *offset;
        }
        let offset = self.append(units.len(), units.iter().copied());
        self.raw_map.insert(units.to_vec(), offset);
        offset
    }

    /// Appends one blob: the UTF-16 units (2 bytes each) plus a trailing flag
    /// byte. Returns its offset.
    fn append(&mut self, unit_count: usize, units: impl Iterator<Item = u16>) -> u32 {
        let offset = self.data.len() as u32;
        encode_compressed_u32(&mut self.data, unit_count as u32 * 2 + 1).expect("string too large");
        let mut special = 0;
        for unit in units {
            self.data.extend_from_slice(&unit.to_le_bytes());
            if unit > 0xFF || matches!(unit, 0x01..=0x08 | 0x0E..=0x1F | 0x27 | 0x2D | 0x7F) {
                special = 1;
            }
        }
        self.data.push(special);
        offset
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_heap_dedups_and_indexes_from_one() {
        let mut heap = GuidHeap::default();
        let a = uuid::Uuid::from_u128(0x1234);
        let b = uuid::Uuid::from_u128(0x5678);

        assert_eq!(heap.add(&uuid::Uuid::nil()), 0);
        assert_eq!(heap.add(&a), 1);
        assert_eq!(heap.add(&b), 2);
        // A repeat returns the existing 1-based index, without growing the heap.
        assert_eq!(heap.add(&a), 1);
        assert_eq!(heap.add(&b), 2);
        assert_eq!(heap.data.len(), 32);
    }

    #[test]
    fn user_string_encodes_units_length_and_special_flag() {
        let mut heap = UserStringHeap::default();
        // "hi": two UTF-16 units, length prefix 2*2+1 = 5, all-ASCII flag 0.
        let offset = heap.add("hi");
        assert_eq!(offset, 1);
        assert_eq!(
            heap.data,
            vec![0x00, 0x05, b'h', 0x00, b'i', 0x00, 0x00],
            "length prefix, little-endian units, then the 0 flag byte"
        );
        // A character above 0x00FF sets the trailing flag to 1.
        let offset = heap.add("\u{2764}");
        assert_eq!(offset, 7);
        assert_eq!(heap.data[7..], [0x03, 0x64, 0x27, 0x01]);
        // Interning: the same value returns the first offset without re-adding.
        assert_eq!(heap.add("hi"), 1);
        assert_eq!(heap.data.len(), 11);
    }
}
