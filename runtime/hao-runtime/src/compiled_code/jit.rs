//! CoreCLR JIT helpers — resolve precode indirections and call JIT'd methods.
//!
//! CoreCLR compiles methods lazily. Before a method is JIT'd, calls go through
//! a *precode* stub that triggers compilation and then patches itself to jump
//! directly to the native code. The two common precode forms on x86-64 are:
//!
//! - **`ff 25 <disp32>`** — indirect jump through a pointer slot
//! - **`e9 <disp32>`** — relative jump to the JIT'd body
//!
//! [`resolve_jit`] follows one level of indirection so you get the actual
//! native address, and [`patch_precode_target`] rewrites the indirect-jump
//! slot to redirect a method. Both decode the instruction with iced-x86 rather
//! than matching raw opcode bytes.
//!
//! More than one stub can stand between a method's entry point and its code.
//! With tiered compilation a not-yet-promoted method's precode points at a
//! *CallCountingStub* (a call counter) rather than the body, and the entry
//! point the runtime hands out for a virtual method is a precode of its own
//! that jumps to the method's precode. [`resolve_jit_body`] follows them all
//! to the method's current native code, and [`stub_target`] is one step of
//! that.
//!
//! A stub is told from code by its first instructions, and code can start
//! with a jump too: another component may have patched one over the first
//! bytes of a method. [`is_jit_compiled_code`] asks the runtime's own record
//! instead (the header the JIT leaves in front of a method's code), and
//! [`resolve_jit_body`] stops at the first address it answers yes for:
//!
//! ```no_run
//! use hao_runtime::{jit, Runtime};
//!
//! fn f(runtime: &Runtime) -> Result<(), Box<dyn std::error::Error>> {
//!     let entry = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
//!     // SAFETY: a method's entry point.
//!     let code = unsafe { jit::resolve_jit_body(entry) }?;
//!     // SAFETY: the method's code.
//!     let is_patched =
//!         unsafe { jit::is_jit_compiled_code(code) && jit::stub_target(code).is_some() };
//!     if is_patched {
//!         println!("{code:#x} is the method's code and starts with a jump");
//!     }
//!     Ok(())
//! }
//! ```
//!
//! [`call_native`] and [`call_native_float`] are small trampolines that call a
//! native function pointer with up to 6 integer arguments, used by script
//! runtimes to invoke managed methods generically.

use std::fmt;

#[cfg(target_arch = "x86_64")]
pub use crate::jit_code_header::is_jit_compiled_code;

#[cfg(target_arch = "x86_64")]
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind};

/// Errors returned by JIT helpers.
#[derive(Debug)]
#[non_exhaustive]
pub enum JitError {
    /// The code at the address isn't a `jmp qword ptr [rip+slot]` precode stub,
    /// so there is no target pointer to patch.
    NotAPrecode,
    /// [`resolve_jit_body`] followed as many stubs as it follows and was
    /// still at one: the stubs jump in a circle, or this is not a method's
    /// entry point.
    TooManyStubs {
        /// How many stubs were followed.
        followed: usize,
        /// The stub the last of them jumps to.
        stopped_at: usize,
    },
    /// A [`call_native`]-family call was given more arguments than it passes
    /// in registers; nothing was called.
    TooManyArguments {
        /// How many arguments were given.
        given: usize,
        /// The most that call passes.
        max: usize,
    },
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JitError::NotAPrecode => write!(f, "not a precode (expected ff 25)"),
            JitError::TooManyStubs {
                followed,
                stopped_at,
            } => write!(
                f,
                "followed {followed} stubs and the code at {stopped_at:#x} is still one"
            ),
            JitError::TooManyArguments { given, max } => {
                write!(
                    f,
                    "{given} arguments given, but at most {max} can be passed"
                )
            }
        }
    }
}

impl std::error::Error for JitError {}

/// Follow one level of CoreCLR precode indirection.
///
/// Given a method's precode address, returns the address it currently points
/// to — either the JIT'd native body or the prestub. A `jmp qword ptr [slot]`
/// returns the pointer stored in `slot`; a `jmp rel32` returns its target. If
/// the address is not a jump, returns the input unchanged.
///
/// # Safety
///
/// `addr` must point to at least 16 bytes (one x86 instruction) of readable
/// memory containing a valid precode or native code, mapped for the call.
#[cfg(target_arch = "x86_64")]
pub unsafe fn resolve_jit(addr: usize) -> usize {
    let Some(insn) = (unsafe { decode_at(addr) }) else {
        return addr;
    };
    if insn.mnemonic() == Mnemonic::Jmp {
        if let Some(slot) = indirect_jmp_slot(&insn) {
            // `jmp qword ptr [slot]` — the pointer the precode currently targets.
            // The slot is wherever the code put it, not at a pointer boundary.
            return unsafe { (slot as *const usize).read_unaligned() };
        }
        if insn.op0_kind() == OpKind::NearBranch64 {
            // `jmp rel32` — a direct branch to the JIT'd body.
            return insn.near_branch_target() as usize;
        }
    }
    addr
}

/// Rewrite an indirect-jump precode's target pointer to redirect the method.
///
/// # Safety
///
/// `precode_addr` must point to a `jmp qword ptr [slot]` instruction whose
/// pointer slot is writable (or has been made writable), with at least 16
/// readable bytes at the instruction.
#[cfg(target_arch = "x86_64")]
pub unsafe fn patch_precode_target(precode_addr: usize, new_target: usize) -> Result<(), JitError> {
    let insn = unsafe { decode_at(precode_addr) }.ok_or(JitError::NotAPrecode)?;
    match indirect_jmp_slot(&insn) {
        Some(slot) => {
            unsafe { (slot as *mut usize).write_unaligned(new_target) };
            Ok(())
        }
        None => Err(JitError::NotAPrecode),
    }
}

/// Decode the single instruction at `addr`, reading a 16-byte window (the
/// maximum x86 instruction length). `None` if the bytes don't decode.
///
/// # Safety
///
/// `addr` must point to at least 16 bytes of readable memory.
#[cfg(target_arch = "x86_64")]
unsafe fn decode_at(addr: usize) -> Option<Instruction> {
    let code = unsafe { std::slice::from_raw_parts(addr as *const u8, 16) };
    let mut decoder = Decoder::with_ip(64, code, addr as u64, DecoderOptions::NONE);
    let insn = decoder.decode();
    (!insn.is_invalid()).then_some(insn)
}

/// The absolute address of the pointer slot a `jmp qword ptr [mem]` reads
/// through, or `None` if `insn` is not an indirect memory jump.
#[cfg(target_arch = "x86_64")]
fn indirect_jmp_slot(insn: &Instruction) -> Option<usize> {
    if insn.mnemonic() != Mnemonic::Jmp || insn.op0_kind() != OpKind::Memory {
        return None;
    }
    let cell = if insn.is_ip_rel_memory_operand() {
        insn.ip_rel_memory_address()
    } else {
        insn.memory_displacement64()
    };
    Some(cell as usize)
}

/// The method body a CoreCLR tiered-compilation CallCountingStub at `addr`
/// currently jumps to (the target of its `jmp qword ptr [cell]`), or `None`
/// when the code there is not one. The stub decrements a call counter and,
/// until it trips, jumps to the real code:
///
/// ```text
/// mov rax, [counter_cell]
/// dec word ptr [rax]          <- fingerprint
/// je  <promote>
/// jmp qword ptr [target_cell] <- *target_cell = current body
/// ```
///
/// Requiring the `dec [mem]` before following the `jmp [mem]` keeps a real
/// method body's indirect jump from being mistaken for a stub.
///
/// # Safety
///
/// `addr` must point to readable code (at least the stub's length).
#[cfg(target_arch = "x86_64")]
unsafe fn call_counting_stub_target(addr: usize) -> Option<usize> {
    let code = unsafe { std::slice::from_raw_parts(addr as *const u8, 32) };
    let mut decoder = Decoder::with_ip(64, code, addr as u64, DecoderOptions::NONE);
    let mut saw_counter_dec = false;
    let mut insn = Instruction::default();
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        if insn.is_invalid() {
            break;
        }
        match insn.mnemonic() {
            // `dec word ptr [rax]` — the call-counter decrement, the fingerprint.
            Mnemonic::Dec if insn.op0_kind() == OpKind::Memory => saw_counter_dec = true,
            // `jmp qword ptr [cell]` after the counter — dispatches to the body.
            Mnemonic::Jmp if saw_counter_dec => {
                let body = unsafe { (indirect_jmp_slot(&insn)? as *const usize).read_unaligned() };
                return (body != 0).then_some(body);
            }
            // A control-flow transfer before the counter: not a counting stub.
            Mnemonic::Jmp | Mnemonic::Ret | Mnemonic::Call => break,
            _ => {}
        }
    }
    None
}

/// Where the stub at `addr` currently sends a call, or `None` when the code
/// there is not one of the stubs CoreCLR puts in front of a method's code:
///
/// - a precode, which starts with a jump through a slot
///   (`jmp qword ptr [rip+slot]`) or a relative jump (`jmp rel32`);
/// - a tiered-compilation call-counting stub, which loads and decrements a
///   counter and then jumps through a slot.
///
/// One step of [`resolve_jit_body`], going by the instructions alone: for a
/// method's code that starts with a jump this is where the jump goes, which
/// [`is_jit_compiled_code`] tells from a stub. A precode of a method that has not been
/// compiled yet sends the call to its own second half, which is not a stub
/// in this sense: that is where following ends.
///
/// # Safety
///
/// `addr` must point to at least 32 bytes of readable memory holding code,
/// and a jump found there must go through a readable slot.
#[cfg(target_arch = "x86_64")]
pub unsafe fn stub_target(addr: usize) -> Option<usize> {
    let next = unsafe { resolve_jit(addr) };
    if next != addr {
        return (next != 0).then_some(next);
    }
    unsafe { call_counting_stub_target(addr) }
}

/// The most stubs [`resolve_jit_body`] follows. A method has at most three in
/// front of its code: the entry point handed out for it, its own precode
/// and a call-counting stub.
#[cfg(target_arch = "x86_64")]
pub const MAX_STUBS_FOLLOWED: usize = 8;

/// The current native code of the method whose entry point is `addr`:
/// follows every stub ([`stub_target`]) from there until it is at compiled
/// code ([`is_jit_compiled_code`]) or at something that is not a stub. Use
/// this to get real code to hook; use [`resolve_jit`] for the raw
/// one-level precode target.
///
/// A method that has not been compiled yet resolves to the part of its
/// precode that compiles it. [`JitError::TooManyStubs`] when
/// [`MAX_STUBS_FOLLOWED`] stubs do not lead to anything else.
///
/// Compiled code that starts with a jump is not followed out of: neither a
/// jump some other component patched over the method, nor a method that is
/// one jump (a tail call). Precompiled (ReadyToRun) code has no JIT header to
/// recognise it by, so there a jump is still taken for a stub.
///
/// # Safety
///
/// As for [`stub_target`], for `addr` and each stub it leads to.
#[cfg(target_arch = "x86_64")]
pub unsafe fn resolve_jit_body(addr: usize) -> Result<usize, JitError> {
    // SAFETY: `stub_target`'s contract is this function's, for each address.
    let next_of = |code: usize| unsafe {
        if is_jit_compiled_code(code) {
            return None;
        }
        stub_target(code)
    };
    let mut code = addr;
    for _ in 0..MAX_STUBS_FOLLOWED {
        match next_of(code) {
            Some(next) => code = next,
            None => return Ok(code),
        }
    }
    match next_of(code) {
        Some(_) => Err(JitError::TooManyStubs {
            followed: MAX_STUBS_FOLLOWED,
            stopped_at: code,
        }),
        None => Ok(code),
    }
}

/// Read `count` bytes starting at `addr` as a hex string, capped at 64.
///
/// # Safety
///
/// `addr` must point to at least `min(count, 64)` bytes of readable memory.
pub unsafe fn peek_bytes(addr: usize, count: usize) -> String {
    let n = count.min(64);
    let bytes: Vec<u8> = (0..n)
        .map(|i| unsafe { *((addr + i) as *const u8) })
        .collect();
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    hex.join(" ")
}

/// Call a native function pointer with up to 6 integer/pointer arguments.
///
/// This is the generic trampoline for calling managed methods through the
/// raw pointers returned by [`Runtime::method_pointer`](crate::Runtime::method_pointer).
/// More than 6 arguments is [`JitError::TooManyArguments`], without calling.
///
/// # Safety
///
/// `ptr` must be a valid function pointer. `args` must contain the correct
/// number and types of arguments for the target function.
#[cfg(target_arch = "x86_64")]
pub unsafe fn call_native(ptr: usize, args: &[u64]) -> Result<u64, JitError> {
    type F0 = unsafe extern "C" fn() -> u64;
    type F1 = unsafe extern "C" fn(u64) -> u64;
    type F2 = unsafe extern "C" fn(u64, u64) -> u64;
    type F3 = unsafe extern "C" fn(u64, u64, u64) -> u64;
    type F4 = unsafe extern "C" fn(u64, u64, u64, u64) -> u64;
    type F5 = unsafe extern "C" fn(u64, u64, u64, u64, u64) -> u64;
    type F6 = unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64;

    Ok(unsafe {
        match *args {
            [] => std::mem::transmute::<usize, F0>(ptr)(),
            [a] => std::mem::transmute::<usize, F1>(ptr)(a),
            [a, b] => std::mem::transmute::<usize, F2>(ptr)(a, b),
            [a, b, c] => std::mem::transmute::<usize, F3>(ptr)(a, b, c),
            [a, b, c, d] => std::mem::transmute::<usize, F4>(ptr)(a, b, c, d),
            [a, b, c, d, e] => std::mem::transmute::<usize, F5>(ptr)(a, b, c, d, e),
            [a, b, c, d, e, g] => std::mem::transmute::<usize, F6>(ptr)(a, b, c, d, e, g),
            _ => {
                return Err(JitError::TooManyArguments {
                    given: args.len(),
                    max: 6,
                })
            }
        }
    })
}

/// Like [`call_native`], but for methods returning a small struct of floats
/// (up to 4 × f32) via xmm0+xmm1 on x86-64 SysV ABI. Up to 3 integer
/// arguments; more is [`JitError::TooManyArguments`], without calling.
///
/// # Safety
///
/// Same requirements as [`call_native`].
#[cfg(target_arch = "x86_64")]
pub unsafe fn call_native_f32x4(ptr: usize, args: &[u64]) -> Result<[f32; 4], JitError> {
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct F4(f32, f32, f32, f32);

    type F0 = unsafe extern "C" fn() -> F4;
    type F1 = unsafe extern "C" fn(u64) -> F4;
    type F2 = unsafe extern "C" fn(u64, u64) -> F4;
    type F3 = unsafe extern "C" fn(u64, u64, u64) -> F4;

    let r = unsafe {
        match *args {
            [] => std::mem::transmute::<usize, F0>(ptr)(),
            [a] => std::mem::transmute::<usize, F1>(ptr)(a),
            [a, b] => std::mem::transmute::<usize, F2>(ptr)(a, b),
            [a, b, c] => std::mem::transmute::<usize, F3>(ptr)(a, b, c),
            _ => {
                return Err(JitError::TooManyArguments {
                    given: args.len(),
                    max: 3,
                })
            }
        }
    };
    Ok([r.0, r.1, r.2, r.3])
}

/// Like [`call_native`], but for methods returning a float (xmm0 on x86-64).
/// Up to 3 integer arguments; more is [`JitError::TooManyArguments`], without
/// calling.
///
/// # Safety
///
/// Same requirements as [`call_native`].
#[cfg(target_arch = "x86_64")]
pub unsafe fn call_native_float(ptr: usize, args: &[u64]) -> Result<f64, JitError> {
    type F0 = unsafe extern "C" fn() -> f64;
    type F1 = unsafe extern "C" fn(u64) -> f64;
    type F2 = unsafe extern "C" fn(u64, u64) -> f64;
    type F3 = unsafe extern "C" fn(u64, u64, u64) -> f64;

    Ok(unsafe {
        match *args {
            [] => std::mem::transmute::<usize, F0>(ptr)(),
            [a] => std::mem::transmute::<usize, F1>(ptr)(a),
            [a, b] => std::mem::transmute::<usize, F2>(ptr)(a, b),
            [a, b, c] => std::mem::transmute::<usize, F3>(ptr)(a, b, c),
            _ => {
                return Err(JitError::TooManyArguments {
                    given: args.len(),
                    max: 3,
                })
            }
        }
    })
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// A 64-byte buffer with `bytes` at the front. Its address is stable while
    /// it lives; RIP-relative displacements below are offset-based, so they do
    /// not depend on the absolute address.
    fn buf(bytes: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[..bytes.len()].copy_from_slice(bytes);
        v
    }

    fn write_usize(v: &mut [u8], off: usize, val: usize) {
        v[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    #[test]
    fn resolve_jit_ff25_derefs_slot() {
        // jmp qword ptr [rip+2]  -> slot at offset 8 (next_ip 6 + disp 2)
        let mut v = buf(&[0xff, 0x25, 0x02, 0x00, 0x00, 0x00]);
        write_usize(&mut v, 8, 0x1234_5678);
        assert_eq!(unsafe { resolve_jit(v.as_ptr() as usize) }, 0x1234_5678);
    }

    /// The slot of a jump whose pointer follows it directly (`jmp qword ptr
    /// [rip+0]`, six bytes, then the pointer) is not at a multiple of eight.
    #[test]
    fn a_slot_that_is_not_pointer_aligned_is_read_and_written() {
        let mut words = [0u64; 8];
        let base = words.as_mut_ptr() as *mut u8;
        let code = [0xffu8, 0x25, 0x00, 0x00, 0x00, 0x00];
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), base, code.len()) };
        unsafe { (base.add(6) as *mut usize).write_unaligned(0x1234_5678) };
        assert_eq!(unsafe { resolve_jit(base as usize) }, 0x1234_5678);

        unsafe { patch_precode_target(base as usize, 0x7654_3210) }.unwrap();
        assert_eq!(unsafe { resolve_jit(base as usize) }, 0x7654_3210);
    }

    #[test]
    fn resolve_jit_e9_returns_target() {
        // jmp rel32 (+0x20): target = base + 5 + 0x20
        let v = buf(&[0xe9, 0x20, 0x00, 0x00, 0x00]);
        let base = v.as_ptr() as usize;
        assert_eq!(unsafe { resolve_jit(base) }, base + 5 + 0x20);
    }

    #[test]
    fn resolve_jit_non_jump_returns_addr() {
        // push rbp; mov rbp,rsp
        let v = buf(&[0x55, 0x48, 0x89, 0xe5]);
        let base = v.as_ptr() as usize;
        assert_eq!(unsafe { resolve_jit(base) }, base);
    }

    #[test]
    fn patch_precode_target_writes_slot() {
        let mut v = buf(&[0xff, 0x25, 0x02, 0x00, 0x00, 0x00]);
        write_usize(&mut v, 8, 0);
        let base = v.as_ptr() as usize;
        unsafe { patch_precode_target(base, 0xABCD).unwrap() };
        assert_eq!(usize::from_le_bytes(v[8..16].try_into().unwrap()), 0xABCD);
    }

    #[test]
    fn patch_precode_target_rejects_non_precode() {
        let v = buf(&[0x55, 0x48, 0x89, 0xe5]);
        let base = v.as_ptr() as usize;
        assert!(matches!(
            unsafe { patch_precode_target(base, 0x1) },
            Err(JitError::NotAPrecode)
        ));
    }

    #[test]
    fn resolve_jit_body_follows_counting_stub() {
        // mov rax,[rip+0x11]; dec word ptr [rax]; je +2; jmp qword ptr [rip+0x0e]
        // mov(0..7) dec(7..10) je(10..12) jmp(12..18); target cell at offset 32.
        let mut v = buf(&[
            0x48, 0x8b, 0x05, 0x11, 0x00, 0x00, 0x00, // mov rax,[rip+0x11]
            0x66, 0xff, 0x08, // dec word ptr [rax]
            0x74, 0x02, // je +2
            0xff, 0x25, 0x0e, 0x00, 0x00, 0x00, // jmp qword ptr [rip+0x0e] -> cell@32
        ]);
        // The cell holds an address that is read, so it has to be real: a body.
        let body = buf(&[0x55, 0x48, 0x89, 0xe5]);
        write_usize(&mut v, 32, body.as_ptr() as usize);
        let base = v.as_ptr() as usize;
        // resolve_jit alone stops at the stub; resolve_jit_body sees through it.
        assert_eq!(unsafe { resolve_jit(base) }, base);
        assert_eq!(unsafe { stub_target(base) }, Some(body.as_ptr() as usize));
        assert_eq!(
            unsafe { resolve_jit_body(base) }.unwrap(),
            body.as_ptr() as usize
        );
    }

    /// `jmp qword ptr [rip+2]`, padding, and the slot it jumps through.
    fn precode_to(target: usize) -> Vec<u8> {
        let mut precode = buf(&[0xff, 0x25, 0x02, 0x00, 0x00, 0x00]);
        write_usize(&mut precode, 8, target);
        precode
    }

    #[test]
    fn resolve_jit_body_follows_a_precode_to_a_precode_to_a_counting_stub() {
        let body = buf(&[0x55, 0x48, 0x89, 0xe5]);
        let mut counting = buf(&[
            0x48, 0x8b, 0x05, 0x11, 0x00, 0x00, 0x00, // mov rax,[rip+0x11]
            0x66, 0xff, 0x08, // dec word ptr [rax]
            0x74, 0x02, // je +2
            0xff, 0x25, 0x0e, 0x00, 0x00, 0x00, // jmp qword ptr [rip+0x0e] -> cell@32
        ]);
        write_usize(&mut counting, 32, body.as_ptr() as usize);
        let method_precode = precode_to(counting.as_ptr() as usize);
        let handed_out = precode_to(method_precode.as_ptr() as usize);
        let entry = handed_out.as_ptr() as usize;

        // One step at a time, and all of them.
        assert_eq!(
            unsafe { resolve_jit(entry) },
            method_precode.as_ptr() as usize
        );
        assert_eq!(
            unsafe { stub_target(method_precode.as_ptr() as usize) },
            Some(counting.as_ptr() as usize)
        );
        assert_eq!(unsafe { stub_target(body.as_ptr() as usize) }, None);
        assert_eq!(
            unsafe { resolve_jit_body(entry) }.unwrap(),
            body.as_ptr() as usize
        );
    }

    #[test]
    fn resolve_jit_body_gives_up_on_stubs_that_never_end() {
        // Two precodes that jump to each other.
        let mut first = precode_to(0);
        let second = precode_to(first.as_ptr() as usize);
        write_usize(&mut first, 8, second.as_ptr() as usize);
        assert!(matches!(
            unsafe { resolve_jit_body(first.as_ptr() as usize) },
            Err(JitError::TooManyStubs {
                followed: MAX_STUBS_FOLLOWED,
                ..
            })
        ));
        // A slot nothing has been put in yet ends the chain where it is.
        let empty = precode_to(0);
        let base = empty.as_ptr() as usize;
        assert_eq!(unsafe { resolve_jit_body(base) }.unwrap(), base);
    }

    #[test]
    fn too_many_arguments_is_an_error_not_a_call() {
        // Never called: the arity check comes first.
        let unreachable = 0x10usize;
        assert!(matches!(
            unsafe { call_native(unreachable, &[0; 7]) },
            Err(JitError::TooManyArguments { given: 7, max: 6 })
        ));
        assert!(matches!(
            unsafe { call_native_float(unreachable, &[0; 4]) },
            Err(JitError::TooManyArguments { given: 4, max: 3 })
        ));
        assert!(matches!(
            unsafe { call_native_f32x4(unreachable, &[0; 4]) },
            Err(JitError::TooManyArguments { given: 4, max: 3 })
        ));
    }

    #[test]
    fn call_native_passes_six_arguments() {
        extern "C" fn weigh(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
            a + 10 * b + 100 * c + 1000 * d + 10_000 * e + 100_000 * f
        }
        let r = unsafe { call_native(weigh as *const () as usize, &[1, 2, 3, 4, 5, 6]) };
        assert_eq!(r.unwrap(), 654_321);
    }

    #[test]
    fn resolve_jit_body_passthrough_on_real_body() {
        let v = buf(&[0x55, 0x48, 0x89, 0xe5]); // push rbp; mov rbp,rsp
        let base = v.as_ptr() as usize;
        assert_eq!(unsafe { resolve_jit_body(base) }.unwrap(), base);
    }
}
