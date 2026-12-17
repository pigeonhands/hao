//! `System.Threading`: `Interlocked`, `Volatile`, `Monitor` and `Thread`.
//!
//! A run is single-threaded, so the atomic operations are plain reads and
//! writes through their `ref` argument, locks are always free, and barriers,
//! sleeps and spins do nothing.

use hao::dotnet::il::Instruction;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{InterlockedMethod, MonitorMethod, ThreadMethod, VolatileMethod};

use crate::emul::Emulator;
use crate::value::Value;

use super::{callee_sig, deref, write_ref};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    /// `Increment`/`Decrement`/`Add`: the new value.
    Add(Delta),
    /// `Exchange`: the old value.
    Exchange,
    /// `CompareExchange(ref location, value, comparand)`: the old value.
    CompareExchange,
    /// `Interlocked.Read`, `Volatile.Read`.
    Read,
    /// `Volatile.Write`.
    Write,
    /// `Monitor.Enter`/`TryEnter`/`Exit`: always acquired, so a `ref bool
    /// lockTaken` is set and `TryEnter` returns `true`.
    Lock,
    /// Barriers, `Sleep`, `SpinWait`: no effect.
    Nothing,
    /// `Thread.Yield()`: with no other thread to run, `false`.
    Yield,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Delta {
    One,
    MinusOne,
    Operand,
}

pub(super) fn interlocked(m: InterlockedMethod) -> Option<Op> {
    use InterlockedMethod as I;
    Some(match m {
        I::Increment | I::IncrementI64 => Op::Add(Delta::One),
        I::Decrement | I::DecrementI64 => Op::Add(Delta::MinusOne),
        I::Add | I::AddI64 => Op::Add(Delta::Operand),
        I::Exchange | I::ExchangeI64 | I::ExchangeObject | I::ExchangeT => Op::Exchange,
        I::CompareExchange
        | I::CompareExchangeI64
        | I::CompareExchangeObject
        | I::CompareExchangeT => Op::CompareExchange,
        I::Read => Op::Read,
        I::MemoryBarrier => Op::Nothing,
    })
}

pub(super) fn volatile(m: VolatileMethod) -> Option<Op> {
    use VolatileMethod as V;
    Some(match m {
        V::Read | V::ReadI64 | V::ReadT => Op::Read,
        V::Write | V::WriteI64 | V::WriteT => Op::Write,
    })
}

pub(super) fn monitor(m: MonitorMethod) -> Option<Op> {
    use MonitorMethod as M;
    match m {
        M::Enter | M::Exit | M::EnterTaken | M::TryEnter => Some(Op::Lock),
        // Whether the lock is held would need the enters and exits counted.
        M::IsEntered => None,
    }
}

pub(super) fn thread(m: ThreadMethod) -> Option<Op> {
    Some(match m {
        ThreadMethod::MemoryBarrier | ThreadMethod::Sleep | ThreadMethod::SpinWait => Op::Nothing,
        ThreadMethod::Yield => Op::Yield,
    })
}

pub(super) fn apply(op: Op, emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let sig = callee_sig(insn)?;
    let params = sig.params;
    let mut args: Vec<Value> = (0..params.len()).map(|_| emu.pop()).collect();
    args.reverse();
    match op {
        Op::Add(delta) => {
            let location = &args[0];
            let wide = match &params[0] {
                TypeSig::ByRef(inner) if **inner == TypeSig::INT32 => false,
                TypeSig::ByRef(inner) if **inner == TypeSig::INT64 => true,
                _ => return None,
            };
            let old = deref(emu, location.clone());
            let delta = match delta {
                Delta::One => 1,
                Delta::MinusOne => -1,
                Delta::Operand => args[1].as_i64()?,
            };
            // Wraps on overflow, as the atomic add does.
            let new = if wide {
                Value::I64(old.as_i64()?.wrapping_add(delta))
            } else {
                Value::I32(old.as_i32()?.wrapping_add(delta as i32))
            };
            write_ref(emu, location, new.clone())?;
            emu.push(new);
        }
        Op::Exchange => {
            let old = known(deref(emu, args[0].clone()))?;
            write_ref(emu, &args[0], args[1].clone())?;
            emu.push(old);
        }
        Op::CompareExchange => {
            let old = known(deref(emu, args[0].clone()))?;
            if same(&old, &args[2])? {
                write_ref(emu, &args[0], args[1].clone())?;
            }
            emu.push(old);
        }
        Op::Read => {
            let value = deref(emu, args[0].clone());
            // Only a pointer reads through; anything else isn't a location.
            if matches!(
                args[0],
                Value::LocalRef(_) | Value::ElemRef(..) | Value::FieldRef(..)
            ) {
                emu.push(value);
            } else {
                return None;
            }
        }
        Op::Write => write_ref(emu, &args[0], args[1].clone())?,
        Op::Lock => {
            // Locking `null` throws ArgumentNullException.
            if matches!(args[0], Value::Null | Value::Unknown) {
                return None;
            }
            // `Enter(obj, ref lockTaken)`, `TryEnter(obj, [timeout,] ref lockTaken)`.
            for (param, arg) in params.iter().zip(&args) {
                if matches!(param, TypeSig::ByRef(_)) {
                    write_ref(emu, arg, Value::I32(1))?;
                }
            }
            // `TryEnter(obj[, timeout])` returns whether it was acquired.
            if !sig.ret.is_void() {
                emu.push(Value::I32(1));
            }
        }
        Op::Nothing => {}
        Op::Yield => emu.push(Value::I32(0)),
    }
    Some(())
}

/// `value`, unless it is unknown (no location a pointer resolves to).
fn known(value: Value) -> Option<Value> {
    (!matches!(value, Value::Unknown)).then_some(value)
}

/// Whether `CompareExchange` sees its comparand: numbers by their bits,
/// references by identity. Two equal strings may or may not be the same object, so that
/// pairing isn't known.
fn same(a: &Value, b: &Value) -> Option<bool> {
    use std::rc::Rc;
    Some(match (a, b) {
        (Value::I32(_) | Value::I64(_), Value::I32(_) | Value::I64(_)) => {
            a.as_i64()? == b.as_i64()?
        }
        // The atomic compare is on the bits: NaN matches itself, 0.0 not -0.0.
        (Value::F64(x, _), Value::F64(y, _)) => x.to_bits() == y.to_bits(),
        (Value::Null, Value::Null) => true,
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        (Value::Array(x), Value::Array(y)) => Rc::ptr_eq(x, y),
        (Value::Native(x), Value::Native(y)) => x.ptr_eq(y),
        (Value::Str(x), Value::Str(y)) if x != y => false,
        (Value::Unknown, _) | (_, Value::Unknown) | (Value::Str(_), Value::Str(_)) => {
            return None;
        }
        // Different kinds of value: a null against an object, a string
        // against an array.
        _ => false,
    })
}
