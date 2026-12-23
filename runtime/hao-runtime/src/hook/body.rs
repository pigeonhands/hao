//! Finds a compiled method's current native code, the address an inline hook
//! patches.
//!
//! A method's entry point is normally a precode, a jump through a slot that the
//! runtime points at the code. Three things stand between it and the code:
//!
//! - Tiered compilation inserts a call-counting stub.
//! - The entry point the runtime hands out for a virtual method is a precode
//!   of its own, which jumps to the method's precode.
//! - A virtual method's callers go through the type's vtable, so the runtime
//!   keeps the code in the vtable slot and leaves the precode's slot pointing
//!   at the precode's own fixup thunk, which only compiles and never becomes
//!   the code. Patching that thunk hooks nothing.
//!
//! So more than one place is looked at, and an address only counts as the
//! method's code when the runtime says so: the JIT stores a pointer to a header
//! in the word before a method's code, and the header names the method.

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use super::describe::Handles;
use crate::jit;
use crate::memory::{check_readable, read_at};

/// Bytes a stub is decoded from.
const STUB_LEN: usize = 32;

/// The current code of the method `handles` names, whose prepared entry point
/// is `entry`; `None` when it can't be found.
///
/// # Safety
/// `handles` must be a live method's, and `entry` that method's entry point.
pub(super) unsafe fn find(entry: usize, handles: Handles) -> Option<usize> {
    let is_code = |&address: &usize| unsafe { is_jitted_code_of(address, handles.method) };
    // Through every stub, and no further than the method's code: code that
    // is one jump (a tail call) reads as a stub too.
    let follow = |address: usize| {
        let mut address = address;
        for _ in 0..jit::MAX_STUBS_FOLLOWED {
            if is_code(&address) {
                break;
            }
            check_readable(address, STUB_LEN).ok()?;
            match unsafe { jit::stub_target(address) } {
                Some(next) => address = next,
                None => break,
            }
        }
        Some(address)
    };

    let target = follow(entry)?;
    [target]
        .into_iter()
        .chain(
            unsafe { vtable_slots(handles.declaring_type) }
                .into_iter()
                .filter_map(follow),
        )
        // Where the runtime keeps the first compiled version.
        .chain(unsafe { words_at(handles.method, 8) })
        .find(is_code)
        // Precompiled (ReadyToRun) code has no JIT header. The precode jumping
        // somewhere that is neither a thunk nor one more stub is all there is
        // to go by.
        .or_else(|| {
            (target != entry && !unsafe { is_thunk(target) || is_stub(target) }).then_some(target)
        })
}

/// Whether `address` is the start of code the JIT produced for `method`.
///
/// # Safety
/// `method` must be a method handle's value. `address` can be anything.
pub(super) unsafe fn is_jitted_code_of(address: usize, method: usize) -> bool {
    let Some(header_slot) = address.checked_sub(size_of::<usize>()) else {
        return false;
    };
    let Ok(header) = (unsafe { read_at::<usize>(header_slot) }) else {
        return false;
    };
    check_readable(address, STUB_LEN).is_ok()
        && unsafe { words_at(header, 6) }
            .into_iter()
            .any(|word| word == method)
}

/// Up to `count` words at `address`, none when they aren't all readable.
unsafe fn words_at(address: usize, count: usize) -> Vec<usize> {
    if !address.is_multiple_of(size_of::<usize>())
        || check_readable(address, count * size_of::<usize>()).is_err()
    {
        return Vec::new();
    }
    (0..count)
        .map(|index| unsafe { *(address as *const usize).add(index) })
        .collect()
}

/// The words of the vtable of the type at `method_table`: the method table's
/// own fields give the number of virtual methods, and are followed by pointers
/// to chunks of eight slots. Callers check every slot, so reading a few words
/// that aren't chunk pointers does no harm.
unsafe fn vtable_slots(method_table: usize) -> Vec<usize> {
    const VIRTUAL_COUNT_OFFSET: usize = 0xC;
    const CHUNK_POINTERS_OFFSET: usize = 0x40;
    const SLOTS_PER_CHUNK: usize = 8;
    let Ok(count) = (unsafe { read_at::<u16>(method_table + VIRTUAL_COUNT_OFFSET) }) else {
        return Vec::new();
    };
    let chunks = usize::from(count).div_ceil(SLOTS_PER_CHUNK);
    unsafe { words_at(method_table + CHUNK_POINTERS_OFFSET, chunks) }
        .into_iter()
        .flat_map(|chunk| unsafe { words_at(chunk, SLOTS_PER_CHUNK) })
        .collect()
}

/// Whether the code at `address` is a stub that sends calls on somewhere.
unsafe fn is_stub(address: usize) -> bool {
    check_readable(address, STUB_LEN).is_err() || unsafe { jit::stub_target(address) }.is_some()
}

/// Whether `address` is a precode (or its fixup part), which loads the method
/// handle and jumps to the runtime: `mov r10, [rip+a]; jmp [rip+b]`.
unsafe fn is_thunk(address: usize) -> bool {
    if check_readable(address, STUB_LEN).is_err() {
        return true;
    }
    let code = unsafe { std::slice::from_raw_parts(address as *const u8, STUB_LEN) };
    let mut decoder = Decoder::with_ip(64, code, address as u64, DecoderOptions::NONE);
    let (load, jump) = (decoder.decode(), decoder.decode());
    load.mnemonic() == Mnemonic::Mov
        && load.op0_register() == Register::R10
        && load.is_ip_rel_memory_operand()
        && jump.mnemonic() == Mnemonic::Jmp
        && jump.op0_kind() == OpKind::Memory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixup_thunk_is_not_code() {
        // mov r10,[rip+0x3ffb]; jmp [rip+0x3ffd]
        let mut thunk = [0u8; STUB_LEN];
        thunk[..13].copy_from_slice(&[
            0x4c, 0x8b, 0x15, 0xfb, 0x3f, 0, 0, 0xff, 0x25, 0xfd, 0x3f, 0, 0,
        ]);
        assert!(unsafe { is_thunk(thunk.as_ptr() as usize) });
        // push rbp; mov rbp,rsp; ret
        let mut code = [0x90u8; STUB_LEN];
        code[..5].copy_from_slice(&[0x55, 0x48, 0x89, 0xe5, 0xc3]);
        assert!(!unsafe { is_thunk(code.as_ptr() as usize) });
    }

    #[test]
    fn jitted_code_is_recognised_by_its_header() {
        let method = 0x1234_5678usize;
        let header = [0usize, 0, 0, method, 0, 0];
        let mut code = [0usize; 8];
        code[0] = header.as_ptr() as usize;
        let address = &code[1] as *const usize as usize;
        assert!(unsafe { is_jitted_code_of(address, method) });
        assert!(!unsafe { is_jitted_code_of(address, method + 8) });
        assert!(!unsafe { is_jitted_code_of(0, method) });
        assert!(!unsafe { is_jitted_code_of(0x10, method) });
    }
}
