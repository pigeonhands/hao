//! `System.Threading`: `Interlocked`, `Volatile`, `Monitor` and `Thread`.
//!
//! A run is single-threaded, so the atomic operations are plain reads and
//! writes through their `ref` argument, locks are always free, and barriers,
//! sleeps and spins do nothing.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    InterlockedMethod, MonitorMethod, ThreadMethod, VolatileMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

use super::{deref, write_ref};

/// `Interlocked`, `Volatile`, `Monitor` and `Thread`. A run has one thread, so
/// every lock is acquired at once and the atomics are plain reads and writes.
pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use InterlockedMethod as I;
    use MonitorMethod as M;
    use ThreadMethod as T;
    use VolatileMethod as V;
    use WellKnownMethod as W;
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        let args = emu.pop_many(params.len());
        match method {
            // `Increment`/`Decrement`/`Add`: the new value.
            W::Interlocked(
                m @ (I::Increment
                | I::IncrementI64
                | I::Decrement
                | I::DecrementI64
                | I::Add
                | I::AddI64),
            ) => {
                let location = &args[0];
                let wide = match &params[0] {
                    TypeSig::ByRef(inner) if **inner == TypeSig::INT32 => false,
                    TypeSig::ByRef(inner) if **inner == TypeSig::INT64 => true,
                    _ => return None,
                };
                let old = deref(emu, location.clone());
                let delta = match m {
                    I::Increment | I::IncrementI64 => 1,
                    I::Decrement | I::DecrementI64 => -1,
                    _ => args[1].as_i64()?,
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
            // `Exchange`: the old value.
            W::Interlocked(I::Exchange | I::ExchangeI64 | I::ExchangeObject | I::ExchangeT) => {
                let old = known(deref(emu, args[0].clone()))?;
                write_ref(emu, &args[0], args[1].clone())?;
                emu.push(old);
            }
            // `CompareExchange(ref location, value, comparand)`: the old value.
            W::Interlocked(
                I::CompareExchange
                | I::CompareExchangeI64
                | I::CompareExchangeObject
                | I::CompareExchangeT,
            ) => {
                let old = known(deref(emu, args[0].clone()))?;
                if same(&old, &args[2])? {
                    write_ref(emu, &args[0], args[1].clone())?;
                }
                emu.push(old);
            }
            W::Interlocked(I::Read) | W::Volatile(V::Read | V::ReadI64 | V::ReadT) => {
                let value = deref(emu, args[0].clone());
                // Only a pointer reads through; anything else isn't a location.
                if matches!(
                    args[0],
                    Value::LocalRef(_)
                        | Value::ArgRef(_)
                        | Value::BoxRef(_)
                        | Value::ElemRef(..)
                        | Value::FieldRef(..)
                ) {
                    emu.push(value);
                } else {
                    return None;
                }
            }
            W::Volatile(V::Write | V::WriteI64 | V::WriteT) => {
                write_ref(emu, &args[0], args[1].clone())?
            }
            // `Monitor.Enter`/`TryEnter`/`Exit`: always acquired, so a `ref bool
            // lockTaken` is set and `TryEnter` returns `true`.
            W::Monitor(M::Enter | M::Exit | M::EnterTaken | M::TryEnter) => {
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
            // `Thread.Yield()`: with no other thread to run, `false`.
            W::Thread(T::Yield) => emu.push(Value::I32(0)),
            // Barriers, `Sleep`, `SpinWait`: no effect.
            W::Interlocked(I::MemoryBarrier)
            | W::Thread(T::MemoryBarrier | T::Sleep | T::SpinWait) => {}
            // `Monitor.IsEntered` would need the enters and exits counted.
            _ => return Some(Intrinsic::Unhandled),
        }
        Some(Intrinsic::Applied)
    })?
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
