use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;

use crate::{
    dotnet::signature::encode_compressed_u32,
    error::{HaoError, Result},
};

/// `#Strings` entries end at the first NUL, so one inside a value would be
/// read back truncated.
fn check_no_nul(value: &str) -> Result<()> {
    if value.contains('\0') {
        return Err(HaoError::WriteError(format!(
            "#Strings value {value:?} contains a NUL character"
        )));
    }
    Ok(())
}

/// The dedup index of a heap: a hash table of entry offsets that compares
/// candidates against the heap's own bytes, so no entry is stored twice.
///
/// Entries are compared in their encoded form. Each heap's encoding is
/// prefix-free (NUL-terminated without inner NULs, or length-prefixed), so
/// equal bytes at an offset mean an equal entry.
#[derive(Debug, Default)]
struct EntryIndex {
    /// Open-addressed with linear probing; the length is zero or a power of two.
    slots: Vec<Option<IndexedEntry>>,
    entry_count: usize,
    hasher: RandomState,
}

#[derive(Debug, Clone, Copy)]
struct IndexedEntry {
    hash: u32,
    offset: std::num::NonZeroU32,
}

impl EntryIndex {
    /// Interns the encoded entry just appended to `heap` at `start`: removes it
    /// again and returns the first copy's offset if an equal entry is indexed,
    /// otherwise indexes it. `start` is never 0, which every heap reserves for
    /// its empty entry.
    fn intern_appended(&mut self, heap: &mut Vec<u8>, start: u32) -> u32 {
        // At most 3/4 full, so a probe always ends at an empty slot.
        if (self.entry_count + 1) * 4 > self.slots.len() * 3 {
            self.grow();
        }
        let (existing, entry) = heap.split_at(start as usize);
        let hash = self.hasher.hash_one(entry) as u32;
        let mask = self.slots.len() - 1;
        let mut slot = hash as usize & mask;
        while let Some(candidate) = self.slots[slot] {
            let offset = candidate.offset.get();
            if candidate.hash == hash && existing[offset as usize..].starts_with(entry) {
                heap.truncate(start as usize);
                return offset;
            }
            slot = (slot + 1) & mask;
        }
        let offset = std::num::NonZeroU32::new(start).expect("offset 0 is the empty entry");
        self.slots[slot] = Some(IndexedEntry { hash, offset });
        self.entry_count += 1;
        start
    }

    fn grow(&mut self) {
        let slot_count = (self.slots.len() * 2).max(16);
        let mask = slot_count - 1;
        let old_slots = std::mem::replace(&mut self.slots, vec![None; slot_count]);
        for entry in old_slots.into_iter().flatten() {
            let mut slot = entry.hash as usize & mask;
            while self.slots[slot].is_some() {
                slot = (slot + 1) & mask;
            }
            self.slots[slot] = Some(entry);
        }
    }
}

#[derive(Debug)]
pub(crate) struct StringsHeap {
    pub data: Vec<u8>,
    index: EntryIndex,
}

impl Default for StringsHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            index: EntryIndex::default(),
        }
    }
}

impl StringsHeap {
    /// Interns `value`, returning its offset. Errors if it contains a NUL.
    pub fn add(&mut self, value: &str) -> Result<u32> {
        if value.is_empty() {
            return Ok(0);
        }
        let start = self.add_no_dedup(value)?;
        Ok(self.index.intern_appended(&mut self.data, start))
    }

    /// Appends `value` (NUL-terminated) without consulting or updating the
    /// dedup index, so an identical string already present is stored again.
    /// Returns the offset of the fresh copy. Errors if it contains a NUL.
    pub fn add_no_dedup(&mut self, value: &str) -> Result<u32> {
        check_no_nul(value)?;
        let offset = self.data.len() as u32;
        self.data.extend_from_slice(value.as_bytes());
        self.data.push(0);
        Ok(offset)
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
    index: EntryIndex,
}

impl Default for BlobHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            index: EntryIndex::default(),
        }
    }
}

impl BlobHeap {
    /// Interns `value`, returning its offset. Errors if it is too long for a
    /// compressed length prefix.
    pub fn add(&mut self, value: &[u8]) -> Result<u32> {
        if value.is_empty() {
            return Ok(0);
        }
        let start = self.add_no_dedup(value)?;
        Ok(self.index.intern_appended(&mut self.data, start))
    }

    /// Appends a length-prefixed blob without consulting or updating the dedup
    /// index, so identical bytes already present are stored again. Returns the
    /// offset of the fresh copy. Errors if it is too long for a compressed
    /// length prefix.
    pub fn add_no_dedup(&mut self, value: &[u8]) -> Result<u32> {
        let length =
            u32::try_from(value.len()).map_err(|_| HaoError::ValueTooLarge("blob length"))?;
        let offset = self.data.len() as u32;
        encode_compressed_u32(&mut self.data, length)?;
        self.data.extend_from_slice(value);
        Ok(offset)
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
    index: EntryIndex,
}

impl Default for UserStringHeap {
    fn default() -> Self {
        Self {
            data: vec![0],
            index: EntryIndex::default(),
        }
    }
}

impl UserStringHeap {
    pub fn add(&mut self, value: &str) -> Result<u32> {
        // Count the units without materializing them, then stream them in.
        let start = self.append(value.encode_utf16().count(), value.encode_utf16())?;
        Ok(self.index.intern_appended(&mut self.data, start))
    }

    /// Interns a literal given as raw UTF-16 code units, which may hold an
    /// unpaired surrogate. Valid UTF-16 shares the [`add`](Self::add) entry.
    pub fn add_utf16(&mut self, units: &[u16]) -> Result<u32> {
        let start = self.append(units.len(), units.iter().copied())?;
        Ok(self.index.intern_appended(&mut self.data, start))
    }

    /// Appends one blob: the UTF-16 units (2 bytes each) plus a trailing flag
    /// byte. Returns its offset; errors if the literal is too long for a
    /// compressed length prefix.
    fn append(&mut self, unit_count: usize, units: impl Iterator<Item = u16>) -> Result<u32> {
        let length = u32::try_from(unit_count)
            .ok()
            .and_then(|count| count.checked_mul(2)?.checked_add(1))
            .ok_or(HaoError::ValueTooLarge("user string length"))?;
        let offset = self.data.len() as u32;
        encode_compressed_u32(&mut self.data, length)?;
        let mut special = 0;
        for unit in units {
            self.data.extend_from_slice(&unit.to_le_bytes());
            if unit > 0xFF || matches!(unit, 0x01..=0x08 | 0x0E..=0x1F | 0x27 | 0x2D | 0x7F) {
                special = 1;
            }
        }
        self.data.push(special);
        Ok(offset)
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

    /// Enough entries to grow the index several times, each looked up again.
    #[test]
    fn heaps_dedup_against_their_own_bytes() {
        let mut strings = StringsHeap::default();
        let mut blobs = BlobHeap::default();
        let values: Vec<String> = (0..5000).map(|i| format!("name{i}")).collect();
        let first: Vec<(u32, u32)> = values
            .iter()
            .map(|v| (strings.add(v).unwrap(), blobs.add(v.as_bytes()).unwrap()))
            .collect();
        let (strings_len, blobs_len) = (strings.data.len(), blobs.data.len());
        for (value, &(string, blob)) in values.iter().zip(&first) {
            assert_eq!(strings.add(value).unwrap(), string);
            assert_eq!(blobs.add(value.as_bytes()).unwrap(), blob);
            assert!(strings.data[string as usize..].starts_with(value.as_bytes()));
        }
        assert_eq!(strings.data.len(), strings_len);
        assert_eq!(blobs.data.len(), blobs_len);
        // A prefix of an entry is a different entry.
        assert_eq!(strings.add("name").unwrap() as usize, strings_len);
        assert_eq!(blobs.add(b"name").unwrap() as usize, blobs_len);
    }

    /// Copies stored behind the index's back are neither found nor indexed.
    #[test]
    fn undeduplicated_entries_stay_out_of_the_index() {
        let mut heap = StringsHeap::default();
        let hidden = heap.add_no_dedup("a").unwrap();
        let interned = heap.add("a").unwrap();
        assert_ne!(hidden, interned);
        heap.add_no_dedup("a").unwrap();
        assert_eq!(heap.add("a").unwrap(), interned);
        // A rejected value leaves the heap as it was.
        let len = heap.data.len();
        assert!(heap.add("a\0b").is_err());
        assert_eq!(heap.data.len(), len);
    }

    #[test]
    fn user_strings_share_entries_across_both_forms() {
        let mut heap = UserStringHeap::default();
        let text = heap.add("caf\u{e9}").unwrap();
        let units: Vec<u16> = "caf\u{e9}".encode_utf16().collect();
        assert_eq!(heap.add_utf16(&units).unwrap(), text);
        // An unpaired surrogate has no `str` form but dedups all the same.
        let lone = heap.add_utf16(&[0xD800]).unwrap();
        assert_ne!(lone, text);
        assert_eq!(heap.add_utf16(&[0xD800]).unwrap(), lone);
    }

    #[test]
    fn user_string_encodes_units_length_and_special_flag() {
        let mut heap = UserStringHeap::default();
        // "hi": two UTF-16 units, length prefix 2*2+1 = 5, all-ASCII flag 0.
        let offset = heap.add("hi").unwrap();
        assert_eq!(offset, 1);
        assert_eq!(
            heap.data,
            vec![0x00, 0x05, b'h', 0x00, b'i', 0x00, 0x00],
            "length prefix, little-endian units, then the 0 flag byte"
        );
        // A character above 0x00FF sets the trailing flag to 1.
        let offset = heap.add("\u{2764}").unwrap();
        assert_eq!(offset, 7);
        assert_eq!(heap.data[7..], [0x03, 0x64, 0x27, 0x01]);
        // Interning: the same value returns the first offset without re-adding.
        assert_eq!(heap.add("hi").unwrap(), 1);
        assert_eq!(heap.data.len(), 11);
    }
}
