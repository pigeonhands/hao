//! The header CoreCLR's JIT leaves in front of a method's code, by which the
//! start of compiled code is told from a stub or any other code.
//!
//! The word before the code points at the header, which is allocated apart
//! from it:
//!
//! ```text
//! debug info, exception clauses, GC info    three pointers, any may be null
//! method                                    the method's handle
//! unwind entry count                        u32: one, and one per funclet
//! unwind entries                            u32 begin, u32 end, u32 data
//! ```
//!
//! An unwind entry's offsets count from the base of the code heap the code is
//! in, which starts at a page boundary, and the first entry begins at the
//! code. That ties a header to the address in front of which it was found.

use crate::memory::{check_readable, read_at};

/// Bytes a stub or the start of a method is decoded from.
pub(crate) const CODE_START_LEN: usize = 32;

/// Words of a header that are looked through for the method: its place moves
/// between runtime versions.
const HEADER_WORDS: usize = 6;

/// The granularity of a code heap's base.
const PAGE_SIZE: usize = 0x1000;

/// More unwind entries than any method has, each being a `catch` or a
/// `finally`.
const MAX_UNWIND_ENTRIES: u32 = 0x1_0000;

/// Whether `address` is the start of code the JIT produced for `method`.
///
/// # Safety
/// `method` must be a method handle's value. `address` can be anything.
#[cfg_attr(
    not(feature = "coreclr"),
    allow(dead_code, reason = "used to hook CoreCLR methods")
)]
pub(crate) unsafe fn is_jit_compiled_code_of(address: usize, method: usize) -> bool {
    // SAFETY: the reads are checked.
    unsafe { header_of(address) }.is_some_and(|header| header.contains(&method))
}

/// Whether `address` is the start of a method's code as CoreCLR's JIT
/// compiled it, whatever its first bytes are by now: a jump patched over them
/// changes nothing, since the answer comes from the header the JIT leaves in
/// front of the code.
///
/// It is `false` for the stubs in front of a method (a precode, a
/// call-counting stub), for an address inside a method, for native code, and
/// for precompiled (ReadyToRun) code, which has no such header. Code the
/// runtime has since freed is not told from live code.
///
/// ```no_run
/// use hao_runtime::{jit, Runtime};
///
/// /// Whether calls of the method run its own code, not a patch over it.
/// fn runs_its_own_code(runtime: &Runtime) -> Result<bool, Box<dyn std::error::Error>> {
///     let entry = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
///     // SAFETY: a method's entry point, and what it leads to.
///     Ok(unsafe {
///         let code = jit::resolve_jit_body(entry)?;
///         jit::is_jit_compiled_code(code) && jit::stub_target(code).is_none()
///     })
/// }
/// ```
///
/// # Safety
/// `address` can be anything, mapped or not, but no other thread may unmap
/// the memory around it during the call.
pub unsafe fn is_jit_compiled_code(address: usize) -> bool {
    // SAFETY: the caller's contract.
    unsafe { method_of_jit_compiled_code(address) }.is_some()
}

/// The handle of the method whose code, as the JIT compiled it, starts at
/// `address`: `None` where [`is_jit_compiled_code`] is `false`.
///
/// # Safety
/// As for [`is_jit_compiled_code`].
pub(crate) unsafe fn method_of_jit_compiled_code(address: usize) -> Option<usize> {
    // SAFETY: the reads are checked.
    let header = unsafe { header_of(address) }?;
    (0..HEADER_WORDS - 2)
        .map(|index| (index, header[index]))
        .find_map(|(index, method)| {
            // The word after the method is the count and the first entry's begin,
            // the one after that its end and its data.
            let (count, begin) = halves(header[index + 1]);
            let (end, _) = halves(header[index + 2]);
            let is_method = (1..=MAX_UNWIND_ENTRIES).contains(&count)
                && begin < end
                && address
                    .checked_sub(begin as usize)
                    .is_some_and(|heap| heap.is_multiple_of(PAGE_SIZE))
                && method != 0
                && method.is_multiple_of(size_of::<usize>())
                && check_readable(method, size_of::<usize>()).is_ok();
            is_method.then_some(method)
        })
}

/// The low and the high half of a word.
fn halves(word: usize) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}

/// The words of the header the word before `address` points at, if that word
/// points at readable memory and `address` is readable itself.
///
/// # Safety
/// As for [`is_jit_compiled_code`].
unsafe fn header_of(address: usize) -> Option<[usize; HEADER_WORDS]> {
    let header_slot = address.checked_sub(size_of::<usize>())?;
    let header = unsafe { read_at::<usize>(header_slot) }.ok()?;
    if !header.is_multiple_of(size_of::<usize>()) {
        return None;
    }
    check_readable(address, CODE_START_LEN).ok()?;
    unsafe { read_at(header) }.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page-aligned stand-in for a code heap.
    #[repr(align(4096))]
    struct Heap([usize; 64]);

    /// Where the code starts in a [`Heap`], as a word and as an offset.
    const CODE: usize = 8;
    const CODE_OFFSET: u64 = (CODE * size_of::<usize>()) as u64;

    /// A header for code from `begin` to `begin + 0x40` in its heap.
    fn header(method: usize, begin: u64) -> [usize; HEADER_WORDS] {
        let count_and_begin = 1 | begin << 32;
        let end_and_data = (begin + 0x40) | (begin + 0x44) << 32;
        [
            0,
            0,
            0,
            method,
            count_and_begin as usize,
            end_and_data as usize,
        ]
    }

    /// Writes the word before the code and the code's first word, and returns
    /// the code's address. The reads under test go through addresses the compiler cannot follow.
    fn fill(heap: &mut Heap, code_words: [usize; 2]) -> usize {
        heap.0[CODE - 1..=CODE].copy_from_slice(&code_words);
        std::hint::black_box(&heap.0[CODE]) as *const usize as usize
    }

    #[test]
    fn compiled_code_is_recognised_by_its_header() {
        let method_data = 7usize;
        let method = &method_data as *const usize as usize;
        let real = header(method, CODE_OFFSET);
        let mut heap = Heap([0; 64]);
        let address = fill(&mut heap, [real.as_ptr() as usize, 0]);

        assert!(unsafe { is_jit_compiled_code(address) });
        assert_eq!(
            unsafe { method_of_jit_compiled_code(address) },
            Some(method)
        );
        assert!(unsafe { is_jit_compiled_code_of(address, method) });
        assert!(!unsafe { is_jit_compiled_code_of(address, method + 8) });
        // The code's own bytes have no say: here is a jump over them.
        fill(&mut heap, [real.as_ptr() as usize, 0x25ff]);
        assert!(unsafe { is_jit_compiled_code(address) });
        assert!(!unsafe { is_jit_compiled_code(address + 8) });
        for unmapped in [0, 0x10] {
            assert!(!unsafe { is_jit_compiled_code(unmapped) });
            assert!(!unsafe { is_jit_compiled_code_of(unmapped, method) });
        }
    }

    #[test]
    fn a_header_of_other_code_is_not_this_code_s() {
        let method_data = 7usize;
        let method = &method_data as *const usize as usize;
        let mut heap = Heap([0; 64]);
        for (wrong, words) in [
            ("begins elsewhere", header(method, CODE_OFFSET + 16)),
            ("no method", header(0, CODE_OFFSET)),
            ("an unreadable method", header(0x10, CODE_OFFSET)),
            ("empty", [0; HEADER_WORDS]),
        ] {
            let address = fill(&mut heap, [words.as_ptr() as usize, 0]);
            assert!(!unsafe { is_jit_compiled_code(address) }, "{wrong}");
        }
    }
}
