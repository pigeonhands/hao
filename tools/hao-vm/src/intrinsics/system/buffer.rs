//! `Buffer`.

use super::*;

// --------------------------------------------------------------- Buffer ------

/// `Buffer.BlockCopy(src, srcOffset, dst, dstOffset, count)`: copy `count`
/// elements from `src[srcOffset..]` into `dst[dstOffset..]` (our one-byte-per
/// -element model makes byte offsets element indices).
pub(super) fn block_copy(emu: &mut Emulator) -> Option<()> {
    let count = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst = emu.pop();
    let src_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let src = emu.pop();
    let (Value::Array(dst), Value::Array(src)) = (dst, src) else {
        return None;
    };
    // Snapshot the source slice first, so a copy within one array (src == dst)
    // doesn't read values it has already overwritten.
    let slice: Vec<Value> = {
        let s = src.borrow();
        (0..count)
            .map(|k| s.get(src_off + k).cloned().unwrap_or(Value::I32(0)))
            .collect()
    };
    let mut d = dst.borrow_mut();
    for (k, v) in slice.into_iter().enumerate() {
        if let Some(slot) = d.get_mut(dst_off + k) {
            *slot = v;
        }
    }
    Some(())
}
