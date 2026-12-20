//! A small abstract-interpretation emulator for IL.
//!
//! It evaluates instructions over a model stack/locals/args, tracking a value
//! only when it is fully known and otherwise [`Value::Unknown`]. It never calls
//! methods or touches the heap (loads and calls yield `Unknown`), so it always
//! terminates and never runs the target — it exists to fold constant arithmetic
//! so branch conditions and decrypter arguments collapse to literals.
//!
//! This mirrors de4dot's `InstructionEmulator`, minus its per-bit "valid mask"
//! precision (a later upgrade): here a value is all-known or wholly unknown,
//! which is conservative (never wrong, only less precise) and enough for the
//! fully-concrete argument chains ConfuserEx produces after folding.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use crate::value::{FloatWidth, Value};

/// The largest `newarr` length the emulator will actually allocate. The length
/// is a constant folded from attacker/obfuscator-controlled IL, so an unbounded
/// `newarr` is a denial-of-service vector (a `0x7FFFFFFF` length is tens of
/// gigabytes); beyond this cap the array is modeled as [`Value::Unknown`] rather
/// than allocated. A few million elements covers every real decoder buffer while
/// keeping the worst-case allocation bounded.
pub const MAX_MODELED_ARRAY_LEN: i32 = 4 * 1024 * 1024;

/// The emulator state: a model evaluation stack plus known argument and local
/// slots. Build one, seed known args/locals, then [`emulate`](Self::emulate)
/// each instruction of a straight-line run.
#[derive(Debug, Clone, Default)]
pub struct Emulator {
    /// The model evaluation stack (public so passes can inspect/seed it).
    pub stack: Vec<Value>,
    args: Vec<Value>,
    locals: Vec<Value>,
    /// The largest `newarr` length that is still modeled as a real array;
    /// `None` uses the default [`MAX_MODELED_ARRAY_LEN`]. The concrete
    /// interpreter sets this from its execution limits.
    pub(crate) max_array_len: Option<i32>,
    /// Set when a `newarr` whose length exceeded [`max_array_len`](Self::max_array_len)
    /// was modeled as `Unknown` instead of allocated. The concrete interpreter
    /// reads this to surface a limit error; the abstract path ignores it.
    pub(crate) hit_array_cap: bool,
    /// The arguments of the call an intrinsics handler is answering, kept so
    /// an `Unhandled` answer can undo the handler's pops. Reused call to call.
    saved_args: Vec<Value>,
    /// The arguments a vararg call passed after its declared parameters,
    /// with their types, which `arglist` hands to an `ArgIterator`.
    pub(crate) varargs: Vec<(TypeSig, Value)>,
}

impl Emulator {
    /// A fresh emulator with `num_args` and `num_locals` unknown slots.
    pub fn new(num_args: usize, num_locals: usize) -> Self {
        Self::with_max_stack(num_args, num_locals, 0)
    }

    /// Like [`new`](Self::new), but pre-reserving the model stack to `max_stack`
    /// (a method body's declared maximum depth) so pushes don't reallocate.
    pub fn with_max_stack(num_args: usize, num_locals: usize, max_stack: usize) -> Self {
        Self {
            stack: Vec::with_capacity(max_stack),
            args: vec![Value::Unknown; num_args],
            locals: vec![Value::Unknown; num_locals],
            max_array_len: None,
            hit_array_cap: false,
            saved_args: Vec::new(),
            varargs: Vec::new(),
        }
    }

    /// Notes the top `count` values (a call's arguments) so
    /// [`restore_args`](Self::restore_args) can put them back, and returns the
    /// stack depth beneath them.
    pub(crate) fn mark_args(&mut self, count: usize) -> usize {
        let base = self.stack.len().saturating_sub(count);
        self.saved_args.clear();
        self.saved_args.extend_from_slice(&self.stack[base..]);
        base
    }

    /// Puts the stack back as [`mark_args`](Self::mark_args) found it: what was
    /// pushed since is dropped, what was popped is restored.
    pub(crate) fn restore_args(&mut self, base: usize) {
        self.stack.truncate(base);
        self.stack.append(&mut self.saved_args);
    }

    /// Seeds a known argument value.
    pub fn set_arg(&mut self, index: usize, value: Value) {
        if let Some(slot) = self.args.get_mut(index) {
            *slot = value;
        }
    }

    /// Seeds a known local value.
    pub fn set_local(&mut self, index: usize, value: Value) {
        if let Some(slot) = self.locals.get_mut(index) {
            *slot = value;
        }
    }

    /// Pushes a value onto the model stack.
    pub fn push(&mut self, value: Value) {
        self.stack.push(value);
    }

    /// Pops a value; an empty stack yields [`Value::Unknown`].
    pub fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or(Value::Unknown)
    }

    /// Pops `count` values, returned in the order they were pushed (a call's
    /// arguments, first parameter first). Past the bottom of the stack, the
    /// missing values are [`Value::Unknown`], as [`pop`](Self::pop) yields.
    pub fn pop_many(&mut self, count: usize) -> Vec<Value> {
        let at = self.stack.len().saturating_sub(count);
        let taken = self.stack.split_off(at);
        if taken.len() == count {
            return taken;
        }
        let mut values = vec![Value::Unknown; count - taken.len()];
        values.extend(taken);
        values
    }

    /// The top of the stack without removing it.
    pub fn peek(&self) -> Value {
        self.stack.last().cloned().unwrap_or(Value::Unknown)
    }

    /// Clears the model stack.
    pub fn clear_stack(&mut self) {
        self.stack.clear();
    }

    /// The argument slots (the receiver first, for an instance method).
    pub fn args(&self) -> &[Value] {
        &self.args
    }

    /// The arguments a vararg call passed after the declared parameters, with
    /// the types the call site gave them.
    pub fn varargs(&self) -> &[(TypeSig, Value)] {
        &self.varargs
    }

    /// The local slots.
    pub fn locals(&self) -> &[Value] {
        &self.locals
    }

    fn arg(&self, i: usize) -> Value {
        self.args.get(i).cloned().unwrap_or(Value::Unknown)
    }

    /// The value a managed pointer refers to: an array element, an object's
    /// field, a local or an argument. `None` for anything else, including a
    /// static field's address, which lives in the interpreter's static store.
    pub fn load_through(&self, pointer: &Value) -> Option<Value> {
        Some(match pointer {
            Value::ElemRef(a, i) => a.borrow().get(*i).cloned().unwrap_or(Value::Unknown),
            Value::FieldRef(o, f) => o.borrow().load(f),
            Value::LocalRef(n) => self.local(*n),
            Value::ArgRef(n) => self.arg(*n),
            Value::BoxRef(b) => b.value.clone(),
            _ => return None,
        })
    }

    /// Stores `value` through a managed pointer, as [`load_through`](Self::load_through)
    /// reads it. `None` when `pointer` isn't one it resolves, so the caller can
    /// stop rather than drop the write; a box's value can't be replaced.
    pub fn store_through(&mut self, pointer: &Value, value: Value) -> Option<()> {
        match pointer {
            Value::ElemRef(a, i) => *a.borrow_mut().get_mut(*i)? = value,
            Value::FieldRef(o, f) => o.borrow_mut().store(f, value),
            Value::LocalRef(n) => self.set_local(*n, value),
            Value::ArgRef(n) => self.set_arg(*n, value),
            _ => return None,
        }
        Some(())
    }

    /// The current value of local `index` (`Unknown` if out of range).
    pub fn local(&self, index: usize) -> Value {
        self.locals.get(index).cloned().unwrap_or(Value::Unknown)
    }

    fn bin(
        &mut self,
        fi: impl Fn(i32, i32) -> Option<i32>,
        fl: impl Fn(i64, i64) -> Option<i64>,
        fd: impl Fn(f64, f64) -> Option<f64>,
    ) {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => fi(*x, *y).map(Value::I32),
            (Value::I64(x), Value::I64(y)) => fl(*x, *y).map(Value::I64),
            (Value::F64(x, wx), Value::F64(y, wy)) => {
                fd(*x, *y).map(|r| Value::F64(r, wx.join(*wy)))
            }
            _ => None,
        };
        self.push(r.unwrap_or(Value::Unknown));
    }

    fn bitwise(&mut self, fi: impl Fn(i32, i32) -> i32, fl: impl Fn(i64, i64) -> i64) {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => Value::I32(fi(*x, *y)),
            (Value::I64(x), Value::I64(y)) => Value::I64(fl(*x, *y)),
            _ => Value::Unknown,
        };
        self.push(r);
    }

    fn shift(&mut self, right: bool, unsigned: bool) {
        let amount = self.pop().as_i32();
        let value = self.pop();
        let r = match (value, amount) {
            (Value::I32(x), Some(s)) => {
                let s = (s & 31) as u32;
                Value::I32(match (right, unsigned) {
                    (false, _) => x.wrapping_shl(s),
                    (true, false) => x.wrapping_shr(s),
                    (true, true) => ((x as u32) >> s) as i32,
                })
            }
            (Value::I64(x), Some(s)) => {
                let s = (s & 63) as u32;
                Value::I64(match (right, unsigned) {
                    (false, _) => x.wrapping_shl(s),
                    (true, false) => x.wrapping_shr(s),
                    (true, true) => ((x as u64) >> s) as i64,
                })
            }
            _ => Value::Unknown,
        };
        self.push(r);
    }

    fn compare(&mut self, op: Cmp, unsigned: bool) {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => {
                Some(cmp_ints(*x as i64, *y as i64, op, unsigned, 32))
            }
            (Value::I64(x), Value::I64(y)) => Some(cmp_ints(*x, *y, op, unsigned, 64)),
            // Float compares: the `.un` forms (`cgt.un`/`clt.un`) are *unordered*,
            // so a NaN operand makes them true; the ordered forms stay false on NaN
            // (Rust's `>`/`<` already give that). `ceq` has no unordered form.
            (Value::F64(x, _), Value::F64(y, _)) => {
                let unordered = unsigned && (x.is_nan() || y.is_nan());
                Some(match op {
                    Cmp::Eq => x == y,
                    Cmp::Gt => x > y || unordered,
                    Cmp::Lt => x < y || unordered,
                })
            }
            // References compare by identity. `cgt.un` against `null` is how
            // C# writes `x != null`.
            _ => match op {
                Cmp::Eq => a.same_reference(&b),
                Cmp::Gt if unsigned && b == Value::Null => match &a {
                    Value::Null => Some(false),
                    a => a.is_reference().then_some(true),
                },
                _ => None,
            },
        };
        self.push(match r {
            Some(b) => Value::I32(b as i32),
            None => Value::Unknown,
        });
    }

    fn conv(&mut self, kind: Conv) {
        let v = self.pop();
        // A known float converting to an integer target truncates toward zero
        // (C# `(int)3.9 == 3`, `(int)-3.9 == -3`), then narrows exactly as the
        // integer-source path below (`as i8 as i32`, …). `conv.*` (non-`.ovf`)
        // leaves the result *unspecified* for a NaN/±inf source or a truncated
        // value that doesn't fit the intermediate integer width (int32 for the
        // `I32`-producing conversions, int64 for `i8`/`u8`), so we *decline*
        // (push `Unknown`) there rather than emit a wrong constant — this only
        // ADDS definitely-correct folds. Float *targets* (`r4`/`r8`/`r.un`)
        // have no interval and fall through to the shared path, which already
        // handles a float source.
        if let (Value::F64(f, _), Some((lo, hi))) = (&v, conv_float_src_interval(kind)) {
            let t = f.trunc();
            // The bounds comparisons reject NaN and ±inf (every comparison with
            // NaN is false, and ±inf falls outside the half-open interval), so
            // the else-branch covers both non-finite and out-of-range.
            let r = if lo <= t && t < hi {
                let s = t as i128;
                match kind {
                    Conv::I1 => Value::I32(s as i8 as i32),
                    Conv::U1 => Value::I32(s as u8 as i32),
                    Conv::I2 => Value::I32(s as i16 as i32),
                    Conv::U2 => Value::I32(s as u16 as i32),
                    Conv::I4 => Value::I32(s as i32),
                    Conv::U4 => Value::I32(s as u32 as i32),
                    Conv::I8 => Value::I64(s as i64),
                    Conv::U8 => Value::I64(s as u64 as i64),
                    Conv::R4 | Conv::R8 | Conv::RUn => {
                        unreachable!("float target has no conv_float_src_interval")
                    }
                }
            } else {
                Value::Unknown
            };
            self.push(r);
            return;
        }
        let as_i64 = v.as_i64();
        let as_f = match &v {
            Value::F64(f, _) => Some(*f),
            _ => as_i64.map(|i| i as f64),
        };
        let r = match kind {
            Conv::I1 => as_i64.map(|i| Value::I32(i as i8 as i32)),
            Conv::U1 => as_i64.map(|i| Value::I32(i as u8 as i32)),
            Conv::I2 => as_i64.map(|i| Value::I32(i as i16 as i32)),
            Conv::U2 => as_i64.map(|i| Value::I32(i as u16 as i32)),
            Conv::I4 => as_i64.map(|i| Value::I32(i as i32)),
            Conv::U4 => as_i64.map(|i| Value::I32(i as u32 as i32)),
            Conv::I8 => as_i64.map(Value::I64),
            // `conv.u8` zero-extends a 32-bit source (treats it as unsigned), unlike
            // `conv.i8` which sign-extends; from int64 it is the identity.
            Conv::U8 => match &v {
                Value::I32(x) => Some(Value::I64((*x as u32) as i64)),
                Value::I64(x) => Some(Value::I64(*x)),
                _ => None,
            },
            Conv::R4 => as_f.map(|f| Value::F64(f, FloatWidth::R4)),
            Conv::R8 => as_f.map(|f| Value::F64(f, FloatWidth::R8)),
            // `conv.r.un` reads the integer source as *unsigned* before widening to
            // f64: `conv.r.un` of int32 `-1` is `4294967295.0`, not `-1.0` (the
            // signed `as_i64` path). A float source keeps its value and width.
            Conv::RUn => match &v {
                Value::F64(f, w) => Some(Value::F64(*f, *w)),
                Value::I32(x) => Some(Value::F64(*x as u32 as f64, FloatWidth::R8)),
                Value::I64(x) => Some(Value::F64(*x as u64 as f64, FloatWidth::R8)),
                _ => None,
            },
        };
        self.push(r.unwrap_or(Value::Unknown));
    }

    /// Overflow-checked conversion (`conv.ovf.*`). .NET throws `OverflowException`
    /// when the source doesn't fit the target, so this folds only when the value is
    /// provably in range and otherwise *declines* (pushes `Unknown`) — never the
    /// silent truncation of [`conv`](Self::conv). `src_unsigned` is the `.un` form,
    /// where the source bits are read as unsigned.
    fn conv_ovf(&mut self, kind: Conv, src_unsigned: bool) {
        let v = self.pop();
        // Only a known integer source can be range-checked; floats/unknown decline.
        let src: Option<i128> = match (&v, src_unsigned) {
            (Value::I32(x), false) => Some(*x as i128),
            (Value::I64(x), false) => Some(*x as i128),
            (Value::I32(x), true) => Some(*x as u32 as i128),
            (Value::I64(x), true) => Some(*x as u64 as i128),
            _ => None,
        };
        let (Some(s), Some((lo, hi))) = (src, conv_range(kind)) else {
            self.push(Value::Unknown);
            return;
        };
        if s < lo || s > hi {
            self.push(Value::Unknown); // out of range: the CLR would throw here.
            return;
        }
        let r = match kind {
            Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 => Value::I32(s as i32),
            Conv::U4 => Value::I32(s as u32 as i32),
            Conv::I8 => Value::I64(s as i64),
            Conv::U8 => Value::I64(s as u64 as i64),
            Conv::R4 | Conv::R8 | Conv::RUn => {
                unreachable!("conv.ovf has no floating-point target")
            }
        };
        self.push(r);
    }

    /// Emulates a single instruction, updating the stack/locals/args.
    pub fn emulate(&mut self, insn: &Instruction) {
        use OpCode as O;
        if self.pointer_arithmetic(insn.opcode) {
            return;
        }
        match insn.opcode {
            // The prefixes change nothing in a single-threaded run, and a
            // breakpoint nothing without a debugger.
            O::Nop | O::Volatile | O::Readonly | O::Unaligned | O::Tail | O::No | O::Break => {}
            // `ckfinite` leaves a finite value as it is (the interpreter
            // throws for the others).
            O::Ckfinite => {}
            O::Ldnull => self.push(Value::Null),
            O::Ldstr => {
                if let Operand::String(s) = &insn.operand {
                    self.push(Value::Str(s.clone()));
                } else {
                    self.push(Value::Unknown);
                }
            }
            O::Ldc_I4_M1 => self.push(Value::I32(-1)),
            O::Ldc_I4_0 => self.push(Value::I32(0)),
            O::Ldc_I4_1 => self.push(Value::I32(1)),
            O::Ldc_I4_2 => self.push(Value::I32(2)),
            O::Ldc_I4_3 => self.push(Value::I32(3)),
            O::Ldc_I4_4 => self.push(Value::I32(4)),
            O::Ldc_I4_5 => self.push(Value::I32(5)),
            O::Ldc_I4_6 => self.push(Value::I32(6)),
            O::Ldc_I4_7 => self.push(Value::I32(7)),
            O::Ldc_I4_8 => self.push(Value::I32(8)),
            O::Ldc_I4 | O::Ldc_I4_S => self.push(match insn.operand {
                Operand::Int32(v) => Value::I32(v),
                _ => Value::Unknown,
            }),
            O::Ldc_I8 => self.push(match insn.operand {
                Operand::Int64(v) => Value::I64(v),
                _ => Value::Unknown,
            }),
            O::Ldc_R4 => self.push(match insn.operand {
                Operand::Float32(v) => Value::F64(v as f64, FloatWidth::R4),
                _ => Value::Unknown,
            }),
            O::Ldc_R8 => self.push(match insn.operand {
                Operand::Float64(v) => Value::F64(v, FloatWidth::R8),
                _ => Value::Unknown,
            }),
            O::Dup => {
                let v = self.peek();
                self.push(v);
            }
            O::Pop => {
                self.pop();
            }
            O::Ldarg_0 => self.push(self.arg(0)),
            O::Ldarg_1 => self.push(self.arg(1)),
            O::Ldarg_2 => self.push(self.arg(2)),
            O::Ldarg_3 => self.push(self.arg(3)),
            O::Ldarg | O::Ldarg_S => {
                let v = self.arg(operand_index(&insn.operand));
                self.push(v);
            }
            O::Starg | O::Starg_S => {
                let v = self.pop().value_copy();
                self.set_arg(operand_index(&insn.operand), v);
            }
            O::Ldarga | O::Ldarga_S => {
                // Address taken: the slot may change behind our back.
                self.set_arg(operand_index(&insn.operand), Value::Unknown);
                self.push(Value::Unknown);
            }
            O::Ldloc_0 => self.push(self.local(0)),
            O::Ldloc_1 => self.push(self.local(1)),
            O::Ldloc_2 => self.push(self.local(2)),
            O::Ldloc_3 => self.push(self.local(3)),
            O::Ldloc | O::Ldloc_S => {
                let v = self.local(operand_index(&insn.operand));
                self.push(v);
            }
            O::Stloc_0 => {
                let v = self.pop().value_copy();
                self.set_local(0, v);
            }
            O::Stloc_1 => {
                let v = self.pop().value_copy();
                self.set_local(1, v);
            }
            O::Stloc_2 => {
                let v = self.pop().value_copy();
                self.set_local(2, v);
            }
            O::Stloc_3 => {
                let v = self.pop().value_copy();
                self.set_local(3, v);
            }
            O::Stloc | O::Stloc_S => {
                let v = self.pop().value_copy();
                self.set_local(operand_index(&insn.operand), v);
            }
            O::Ldloca | O::Ldloca_S => {
                self.set_local(operand_index(&insn.operand), Value::Unknown);
                self.push(Value::Unknown);
            }
            // The `.ovf` forms trap on overflow in .NET, so a faithful evaluator
            // must *decline to fold* (push `Unknown`) rather than wrap — otherwise a
            // folded constant would differ from what the CLR produces (it throws).
            O::Add => self.bin(
                |a, b| Some(a.wrapping_add(b)),
                |a, b| Some(a.wrapping_add(b)),
                |a, b| Some(a + b),
            ),
            O::Add_Ovf => self.bin(i32::checked_add, i64::checked_add, |_, _| None),
            O::Add_Ovf_Un => self.bin(
                |a, b| (a as u32).checked_add(b as u32).map(|v| v as i32),
                |a, b| (a as u64).checked_add(b as u64).map(|v| v as i64),
                |_, _| None,
            ),
            O::Sub => self.bin(
                |a, b| Some(a.wrapping_sub(b)),
                |a, b| Some(a.wrapping_sub(b)),
                |a, b| Some(a - b),
            ),
            O::Sub_Ovf => self.bin(i32::checked_sub, i64::checked_sub, |_, _| None),
            O::Sub_Ovf_Un => self.bin(
                |a, b| (a as u32).checked_sub(b as u32).map(|v| v as i32),
                |a, b| (a as u64).checked_sub(b as u64).map(|v| v as i64),
                |_, _| None,
            ),
            O::Mul => self.bin(
                |a, b| Some(a.wrapping_mul(b)),
                |a, b| Some(a.wrapping_mul(b)),
                |a, b| Some(a * b),
            ),
            O::Mul_Ovf => self.bin(i32::checked_mul, i64::checked_mul, |_, _| None),
            O::Mul_Ovf_Un => self.bin(
                |a, b| (a as u32).checked_mul(b as u32).map(|v| v as i32),
                |a, b| (a as u64).checked_mul(b as u64).map(|v| v as i64),
                |_, _| None,
            ),
            // Signed `div`/`rem` trap on both `b == 0` and `MIN / -1` in .NET
            // (`DivideByZeroException`/`OverflowException`), so fold via
            // `checked_div`/`checked_rem`, which decline (return `None`) in exactly
            // those cases — matching the `.ovf` ops above rather than wrapping.
            O::Div => self.bin(i32::checked_div, i64::checked_div, |a, b| Some(a / b)),
            O::Div_Un => self.bin(
                |a, b| (b != 0).then(|| ((a as u32) / (b as u32)) as i32),
                |a, b| (b != 0).then(|| ((a as u64) / (b as u64)) as i64),
                |a, b| Some(a / b),
            ),
            O::Rem => self.bin(i32::checked_rem, i64::checked_rem, |a, b| Some(a % b)),
            O::Rem_Un => self.bin(
                |a, b| (b != 0).then(|| ((a as u32) % (b as u32)) as i32),
                |a, b| (b != 0).then(|| ((a as u64) % (b as u64)) as i64),
                |a, b| Some(a % b),
            ),
            O::And => self.bitwise(|a, b| a & b, |a, b| a & b),
            O::Or => self.bitwise(|a, b| a | b, |a, b| a | b),
            O::Xor => self.bitwise(|a, b| a ^ b, |a, b| a ^ b),
            O::Shl => self.shift(false, false),
            O::Shr => self.shift(true, false),
            O::Shr_Un => self.shift(true, true),
            O::Neg => {
                let v = self.pop();
                self.push(match v {
                    Value::I32(x) => Value::I32(x.wrapping_neg()),
                    Value::I64(x) => Value::I64(x.wrapping_neg()),
                    Value::F64(x, w) => Value::F64(-x, w),
                    _ => Value::Unknown,
                });
            }
            O::Not => {
                let v = self.pop();
                self.push(match v {
                    Value::I32(x) => Value::I32(!x),
                    Value::I64(x) => Value::I64(!x),
                    _ => Value::Unknown,
                });
            }
            O::Conv_I1 => self.conv(Conv::I1),
            O::Conv_Ovf_I1 => self.conv_ovf(Conv::I1, false),
            O::Conv_Ovf_I1_Un => self.conv_ovf(Conv::I1, true),
            O::Conv_U1 => self.conv(Conv::U1),
            O::Conv_Ovf_U1 => self.conv_ovf(Conv::U1, false),
            O::Conv_Ovf_U1_Un => self.conv_ovf(Conv::U1, true),
            O::Conv_I2 => self.conv(Conv::I2),
            O::Conv_Ovf_I2 => self.conv_ovf(Conv::I2, false),
            O::Conv_Ovf_I2_Un => self.conv_ovf(Conv::I2, true),
            O::Conv_U2 => self.conv(Conv::U2),
            O::Conv_Ovf_U2 => self.conv_ovf(Conv::U2, false),
            O::Conv_Ovf_U2_Un => self.conv_ovf(Conv::U2, true),
            // `conv.i`/`conv.u` (native int) are modeled as 32-bit, as elsewhere here.
            O::Conv_I4 | O::Conv_I => self.conv(Conv::I4),
            O::Conv_Ovf_I4 | O::Conv_Ovf_I => self.conv_ovf(Conv::I4, false),
            O::Conv_Ovf_I4_Un | O::Conv_Ovf_I_Un => self.conv_ovf(Conv::I4, true),
            O::Conv_U4 | O::Conv_U => self.conv(Conv::U4),
            O::Conv_Ovf_U4 | O::Conv_Ovf_U => self.conv_ovf(Conv::U4, false),
            O::Conv_Ovf_U4_Un | O::Conv_Ovf_U_Un => self.conv_ovf(Conv::U4, true),
            O::Conv_I8 => self.conv(Conv::I8),
            O::Conv_Ovf_I8 => self.conv_ovf(Conv::I8, false),
            O::Conv_Ovf_I8_Un => self.conv_ovf(Conv::I8, true),
            O::Conv_U8 => self.conv(Conv::U8),
            O::Conv_Ovf_U8 => self.conv_ovf(Conv::U8, false),
            O::Conv_Ovf_U8_Un => self.conv_ovf(Conv::U8, true),
            O::Conv_R4 => self.conv(Conv::R4),
            O::Conv_R8 => self.conv(Conv::R8),
            O::Conv_R_Un => self.conv(Conv::RUn),
            O::Ceq => self.compare(Cmp::Eq, false),
            O::Cgt => self.compare(Cmp::Gt, false),
            O::Cgt_Un => self.compare(Cmp::Gt, true),
            O::Clt => self.compare(Cmp::Lt, false),
            O::Clt_Un => self.compare(Cmp::Lt, true),
            O::Newarr => {
                let len = self.pop();
                let cap = self.max_array_len.unwrap_or(MAX_MODELED_ARRAY_LEN);
                let array = match len.as_i32() {
                    // The length is constant-folded from attacker-controlled IL, so
                    // an outsized `newarr` (e.g. `ldc.i4 0x7FFFFFFF`) would try to
                    // allocate gigabytes and OOM while deobfuscating untrusted input.
                    // Model an over-cap array as `Unknown` instead of allocating;
                    // folding stops there rather than crashing the host.
                    Some(n) if (0..=cap).contains(&n) => {
                        let zero = match &insn.operand {
                            Operand::Token(t) => t
                                .as_type()
                                .map(|ty| crate::value::element_default(&ty))
                                .unwrap_or(Value::Unknown),
                            _ => Value::Unknown,
                        };
                        let elem = match &insn.operand {
                            Operand::Token(t) => {
                                t.as_type().and_then(|ty| crate::value::elem_sig(&ty))
                            }
                            _ => None,
                        };
                        Value::array(elem, vec![zero; n as usize])
                    }
                    // A known length past the cap: record it so the concrete
                    // interpreter can surface a limit error (the abstract path
                    // ignores the flag and just degrades to `Unknown`).
                    Some(n) if n > cap => {
                        self.hit_array_cap = true;
                        Value::Unknown
                    }
                    _ => Value::Unknown,
                };
                self.push(array);
            }
            O::Ldlen => {
                let array = self.pop();
                self.push(match array {
                    Value::Array(a) => Value::I32(a.borrow().len() as i32),
                    _ => Value::Unknown,
                });
            }
            O::Ldelem_I1
            | O::Ldelem_U1
            | O::Ldelem_I2
            | O::Ldelem_U2
            | O::Ldelem_I4
            | O::Ldelem_U4
            | O::Ldelem_I8
            | O::Ldelem_I
            | O::Ldelem_R4
            | O::Ldelem_R8
            | O::Ldelem_Ref
            | O::Ldelem => {
                let index = self.pop().as_i32();
                let array = self.pop();
                self.push(match (array, index) {
                    (Value::Array(a), Some(i)) if i >= 0 => a
                        .borrow()
                        .get(i as usize)
                        .cloned()
                        .unwrap_or(Value::Unknown),
                    _ => Value::Unknown,
                });
            }
            O::Stelem_I1
            | O::Stelem_I2
            | O::Stelem_I4
            | O::Stelem_I8
            | O::Stelem_I
            | O::Stelem_R4
            | O::Stelem_R8
            | O::Stelem_Ref
            | O::Stelem => {
                let value = self.pop().value_copy();
                let index = self.pop().as_i32();
                let array = self.pop();
                if let (Value::Array(a), Some(i)) = (array, index) {
                    if i >= 0 {
                        if let Some(slot) = a.borrow_mut().get_mut(i as usize) {
                            *slot = value;
                        }
                    }
                }
            }
            // `ldelema`: push a managed pointer to the element.
            O::Ldelema => {
                let index = self.pop().as_i32();
                let array = self.pop();
                self.push(match (array, index) {
                    (Value::Array(a), Some(i)) if i >= 0 && (i as usize) < a.borrow().len() => {
                        Value::ElemRef(a, i as usize)
                    }
                    _ => Value::Unknown,
                });
            }
            // `ldind.*`: read through a managed pointer.
            O::Ldind_I1
            | O::Ldind_U1
            | O::Ldind_I2
            | O::Ldind_U2
            | O::Ldind_I4
            | O::Ldind_U4
            | O::Ldind_I8
            | O::Ldind_I
            | O::Ldind_R4
            | O::Ldind_R8
            | O::Ldind_Ref
            | O::Ldobj => {
                let pointer = self.pop();
                let value = self.load_through(&pointer).unwrap_or(Value::Unknown);
                let value = value.value_copy();
                self.push(value);
            }
            // `stind.*`: write through a managed pointer.
            O::Stind_I1
            | O::Stind_I2
            | O::Stind_I4
            | O::Stind_I8
            | O::Stind_I
            | O::Stind_R4
            | O::Stind_R8
            | O::Stind_Ref
            | O::Stobj => {
                let value = self.pop().value_copy();
                let pointer = self.pop();
                // An unresolved pointer's write is dropped here; the
                // interpreter stops before reaching this for one.
                let _ = self.store_through(&pointer, value);
            }
            // `cpobj`: copy the value one pointer refers to into the other.
            O::Cpobj => {
                let source = self.pop();
                let destination = self.pop();
                let value = self.load_through(&source).unwrap_or(Value::Unknown);
                let _ = self.store_through(&destination, value.value_copy());
            }
            // Calls consume their arguments (by signature) and yield an unknown
            // result; everything else uses its static stack behaviour.
            O::Call | O::Callvirt | O::Newobj => {
                let (pop, push) = call_stack_effect(insn);
                for _ in 0..pop {
                    self.pop();
                }
                for _ in 0..push {
                    self.push(Value::Unknown);
                }
            }
            // Done by the interpreter's step (control flow, fields, casts,
            // boxing, raw memory, `jmp`, …), or not modeled yet (varargs,
            // TypedReference): only the stack effect.
            other => self.stack_effect(other),
        }
    }

    /// Arithmetic on an unmanaged pointer into bytes: a pointer plus or minus
    /// an integer moves it, two pointers into one block subtract to their
    /// distance, and a conversion to a native or 64-bit integer keeps it a
    /// pointer (the address of a byte array's element becomes a `byte*`).
    /// `false` when `op` isn't one of these on a pointer.
    fn pointer_arithmetic(&mut self, op: OpCode) -> bool {
        use OpCode as O;
        let integer = |v: &Value| match v {
            Value::I32(n) => Some(*n as i64),
            Value::I64(n) => Some(*n),
            _ => None,
        };
        match op {
            O::Conv_I | O::Conv_U | O::Conv_I8 | O::Conv_U8 => {
                let Some(top) = self.stack.last() else {
                    return false;
                };
                let Some((array, at)) = crate::raw::byte_pointer(top) else {
                    return false;
                };
                *self.stack.last_mut().unwrap() = Value::BytePtr(array, at);
                true
            }
            O::Add | O::Sub => {
                let [a, b] = match self.stack.as_slice() {
                    [.., a, b] => [a, b],
                    _ => return false,
                };
                let moved = match (a, b) {
                    (Value::BytePtr(..), n) if integer(n).is_some() => {
                        let delta = integer(n).unwrap();
                        let delta = if op == O::Sub { -delta } else { delta };
                        crate::raw::offset(a, delta).unwrap_or(Value::Unknown)
                    }
                    (n, Value::BytePtr(..)) if op == O::Add && integer(n).is_some() => {
                        crate::raw::offset(b, integer(n).unwrap()).unwrap_or(Value::Unknown)
                    }
                    (Value::BytePtr(x, i), Value::BytePtr(y, j)) if op == O::Sub => {
                        if std::rc::Rc::ptr_eq(x, y) {
                            Value::I64(*i as i64 - *j as i64)
                        } else {
                            Value::Unknown
                        }
                    }
                    _ => return false,
                };
                self.stack.truncate(self.stack.len() - 2);
                self.push(moved);
                true
            }
            _ => false,
        }
    }

    /// `op`'s static stack effect: its pops, then an `Unknown` per push.
    fn stack_effect(&mut self, op: OpCode) {
        let sb = op.stack_behaviour();
        for _ in 0..sb.pop.unwrap_or(0) {
            self.pop();
        }
        for _ in 0..sb.push.unwrap_or(0) {
            self.push(Value::Unknown);
        }
    }
}

#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Gt,
    Lt,
}

#[derive(Clone, Copy)]
enum Conv {
    I1,
    U1,
    I2,
    U2,
    I4,
    U4,
    I8,
    U8,
    R4,
    R8,
    RUn,
}

/// The inclusive target range of an integer conversion, for `conv.ovf` range
/// checks. `None` for the floating-point targets, which have no integer range.
fn conv_range(kind: Conv) -> Option<(i128, i128)> {
    Some(match kind {
        Conv::I1 => (i8::MIN as i128, i8::MAX as i128),
        Conv::U1 => (0, u8::MAX as i128),
        Conv::I2 => (i16::MIN as i128, i16::MAX as i128),
        Conv::U2 => (0, u16::MAX as i128),
        Conv::I4 => (i32::MIN as i128, i32::MAX as i128),
        Conv::U4 => (0, u32::MAX as i128),
        Conv::I8 => (i64::MIN as i128, i64::MAX as i128),
        Conv::U8 => (0, u64::MAX as i128),
        Conv::R4 | Conv::R8 | Conv::RUn => return None,
    })
}

/// For an integer-target non-`.ovf` `conv.*`, the half-open interval
/// `[min, -min)` as `f64` that a truncated float source must land in to fold —
/// the range of the *signed intermediate* the conversion produces before any
/// narrowing (int32 for the `I32`-yielding conversions, int64 for `i8`/`u8`),
/// not the final small type (whose out-of-range bits are masked, as on the
/// integer path). Both bounds are exact powers of two in `f64`, so an
/// integer-valued truncated source is admitted iff it genuinely fits. `None`
/// for the float targets (`r4`/`r8`/`r.un`), which keep their own handling.
fn conv_float_src_interval(kind: Conv) -> Option<(f64, f64)> {
    let min = match kind {
        Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 | Conv::U4 => i32::MIN as f64,
        Conv::I8 | Conv::U8 => i64::MIN as f64,
        Conv::R4 | Conv::R8 | Conv::RUn => return None,
    };
    Some((min, -min))
}

fn cmp_ints(a: i64, b: i64, op: Cmp, unsigned: bool, bits: u32) -> bool {
    match op {
        Cmp::Eq => a == b,
        Cmp::Gt | Cmp::Lt if unsigned => {
            let (ua, ub) = if bits == 32 {
                (a as u32 as u64, b as u32 as u64)
            } else {
                (a as u64, b as u64)
            };
            match op {
                Cmp::Gt => ua > ub,
                Cmp::Lt => ua < ub,
                Cmp::Eq => unreachable!(),
            }
        }
        Cmp::Gt => a > b,
        Cmp::Lt => a < b,
    }
}

fn operand_index(operand: &Operand) -> usize {
    match operand {
        Operand::Arg(i) | Operand::Local(i) => *i as usize,
        _ => 0,
    }
}

fn call_stack_effect(insn: &Instruction) -> (usize, usize) {
    let Some(pop) = insn.arg_count() else {
        // Unknown signature: assume it leaves one result (over-push is harmless here).
        return (0, 1);
    };
    let push = usize::from(
        insn.opcode == OpCode::Newobj || insn.call_sig().is_some_and(|sig| !sig.ret.is_void()),
    );
    (pop, push)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};

    #[test]
    fn pop_many_returns_values_in_push_order_and_pads_past_the_bottom() {
        let mut emu = Emulator::new(0, 0);
        for n in 1..=3 {
            emu.push(Value::I32(n));
        }
        assert_eq!(emu.pop_many(2), [Value::I32(2), Value::I32(3)]);
        assert_eq!(
            emu.pop_many(3),
            [Value::Unknown, Value::Unknown, Value::I32(1)]
        );
        assert!(emu.stack.is_empty());
    }

    /// Emulate a straight-line body (no branches) and return the final stack top.
    fn eval(args: &[Value], build: impl FnOnce(&mut Emitter)) -> Value {
        let body = Emitter::build(build);
        let mut e =
            Emulator::with_max_stack(args.len(), body.locals.len(), body.max_stack as usize);
        for (i, a) in args.iter().enumerate() {
            e.set_arg(i, a.clone());
        }
        for insn in &body.instructions {
            e.emulate(insn);
        }
        e.peek()
    }

    #[test]
    fn folds_integer_arithmetic() {
        // (3 + 4) * 2 ^ 1
        let top = eval(&[], |e| {
            e.ldc_i4(3);
            e.ldc_i4(4);
            e.op(OpCode::Add);
            e.ldc_i4(2);
            e.op(OpCode::Mul);
            e.ldc_i4(1);
            e.op(OpCode::Xor);
        });
        assert_eq!(top, Value::I32(((3 + 4) * 2) ^ 1));
    }

    #[test]
    fn unknown_arg_poisons_result() {
        // arg0 + 1 with arg0 unknown -> unknown
        let top = eval(&[Value::Unknown], |e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
        });
        assert_eq!(top, Value::Unknown);
    }

    #[test]
    fn known_arg_folds() {
        // arg0 * 10 with arg0 = 5 -> 50
        let top = eval(&[Value::I32(5)], |e| {
            e.ldarg(0);
            e.ldc_i4(10);
            e.op(OpCode::Mul);
        });
        assert_eq!(top, Value::I32(50));
    }

    #[test]
    fn compare_yields_bool() {
        let top = eval(&[], |e| {
            e.ldc_i4(7);
            e.ldc_i4(7);
            e.op(OpCode::Ceq);
        });
        assert_eq!(top, Value::I32(1));
    }

    #[test]
    fn add_ovf_declines_on_overflow_but_folds_in_range() {
        // i32::MAX + 1 overflows -> .NET throws, so we must not fold.
        let overflow = eval(&[], |e| {
            e.ldc_i4(i32::MAX);
            e.ldc_i4(1);
            e.op(OpCode::Add_Ovf);
        });
        assert_eq!(overflow, Value::Unknown);
        // In range still folds normally.
        let ok = eval(&[], |e| {
            e.ldc_i4(2);
            e.ldc_i4(3);
            e.op(OpCode::Add_Ovf);
        });
        assert_eq!(ok, Value::I32(5));
    }

    #[test]
    fn newarr_caps_outsized_length() {
        // `ldc.i4 0x7FFFFFFF; newarr` must not try to allocate ~gigabytes of
        // elements from attacker-controlled IL; over the cap it folds to Unknown.
        let huge = eval(&[], |e| {
            e.ldc_i4(i32::MAX);
            e.op(OpCode::Newarr);
        });
        assert_eq!(huge, Value::Unknown);

        // Exactly at the cap still allocates (and has that length).
        let at_cap = eval(&[], |e| {
            e.ldc_i4(MAX_MODELED_ARRAY_LEN);
            e.op(OpCode::Newarr);
        });
        assert!(matches!(
            at_cap,
            Value::Array(a) if a.borrow().len() == MAX_MODELED_ARRAY_LEN as usize
        ));

        // One past the cap declines.
        let over_cap = eval(&[], |e| {
            e.ldc_i4(MAX_MODELED_ARRAY_LEN + 1);
            e.op(OpCode::Newarr);
        });
        assert_eq!(over_cap, Value::Unknown);

        // A small, ordinary length is unaffected.
        let small = eval(&[], |e| {
            e.ldc_i4(4);
            e.op(OpCode::Newarr);
        });
        assert!(matches!(small, Value::Array(a) if a.borrow().len() == 4));
    }

    #[test]
    fn conv_u8_zero_extends_negative_int() {
        // conv.u8 of int32 -1 is 0x0000_0000_FFFF_FFFF, not -1 (that is conv.i8).
        let top = eval(&[], |e| {
            e.ldc_i4(-1);
            e.op(OpCode::Conv_U8);
        });
        assert_eq!(top, Value::I64(0xFFFF_FFFF));
    }

    #[test]
    fn div_declines_on_min_over_minus_one_but_folds_normally() {
        // i32::MIN / -1 overflows -> .NET throws OverflowException, so decline.
        let overflow = eval(&[], |e| {
            e.ldc_i4(i32::MIN);
            e.ldc_i4(-1);
            e.op(OpCode::Div);
        });
        assert_eq!(overflow, Value::Unknown);
        // i64::MIN / -1 likewise.
        let overflow64 = eval(&[], |e| {
            e.ldc_i8(i64::MIN);
            e.ldc_i8(-1);
            e.op(OpCode::Div);
        });
        assert_eq!(overflow64, Value::Unknown);
        // Division by zero still declines.
        let by_zero = eval(&[], |e| {
            e.ldc_i4(10);
            e.ldc_i4(0);
            e.op(OpCode::Div);
        });
        assert_eq!(by_zero, Value::Unknown);
        // Normal division still folds.
        let ok = eval(&[], |e| {
            e.ldc_i4(20);
            e.ldc_i4(4);
            e.op(OpCode::Div);
        });
        assert_eq!(ok, Value::I32(5));
    }

    #[test]
    fn rem_declines_on_min_over_minus_one_but_folds_normally() {
        // i32::MIN % -1 overflows in .NET (same trap as div), so decline.
        let overflow = eval(&[], |e| {
            e.ldc_i4(i32::MIN);
            e.ldc_i4(-1);
            e.op(OpCode::Rem);
        });
        assert_eq!(overflow, Value::Unknown);
        // i64::MIN % -1 likewise.
        let overflow64 = eval(&[], |e| {
            e.ldc_i8(i64::MIN);
            e.ldc_i8(-1);
            e.op(OpCode::Rem);
        });
        assert_eq!(overflow64, Value::Unknown);
        // Remainder by zero still declines.
        let by_zero = eval(&[], |e| {
            e.ldc_i4(10);
            e.ldc_i4(0);
            e.op(OpCode::Rem);
        });
        assert_eq!(by_zero, Value::Unknown);
        // Normal remainder still folds.
        let ok = eval(&[], |e| {
            e.ldc_i4(23);
            e.ldc_i4(5);
            e.op(OpCode::Rem);
        });
        assert_eq!(ok, Value::I32(3));
    }

    #[test]
    fn float_unordered_compare_with_nan() {
        // `cgt.un`/`clt.un` are unordered: a NaN operand makes them true, while the
        // ordered `cgt`/`clt` stay false on NaN.
        let nan = f64::NAN;
        let cmp = |a: f64, b: f64, op: OpCode| {
            let mut em = Emulator::new(0, 0);
            em.push(Value::F64(a, FloatWidth::R8));
            em.push(Value::F64(b, FloatWidth::R8));
            em.emulate(&Instruction::simple(op));
            em.peek()
        };
        assert_eq!(cmp(nan, 1.0, OpCode::Cgt_Un), Value::I32(1));
        assert_eq!(cmp(nan, 1.0, OpCode::Cgt), Value::I32(0));
        assert_eq!(cmp(1.0, nan, OpCode::Clt_Un), Value::I32(1));
        assert_eq!(cmp(1.0, nan, OpCode::Clt), Value::I32(0));
        // Non-NaN operands are unaffected by the unordered form.
        assert_eq!(cmp(2.0, 1.0, OpCode::Cgt_Un), Value::I32(1));
        assert_eq!(cmp(1.0, 2.0, OpCode::Cgt_Un), Value::I32(0));
    }

    #[test]
    fn conv_r_un_reads_source_as_unsigned() {
        // conv.r.un of int32 -1 reads the bits as unsigned -> 4294967295.0, not the
        // sign-extended -1.0 that the ordinary conv.r (conv.r8) produces.
        let un = eval(&[], |e| {
            e.ldc_i4(-1);
            e.op(OpCode::Conv_R_Un);
        });
        assert_eq!(un, Value::F64(4294967295.0, FloatWidth::R8));

        // The signed form still sign-extends.
        let signed = eval(&[], |e| {
            e.ldc_i4(-1);
            e.op(OpCode::Conv_R8);
        });
        assert_eq!(signed, Value::F64(-1.0, FloatWidth::R8));

        // An int64 source reads as u64 (seeded directly; there is no i64 emitter
        // helper on the test harness).
        let un64 = {
            let mut em = Emulator::new(0, 0);
            em.push(Value::I64(-1));
            em.emulate(&Instruction::simple(OpCode::Conv_R_Un));
            em.peek()
        };
        assert_eq!(un64, Value::F64(18446744073709551615.0, FloatWidth::R8));
    }

    #[test]
    fn conv_ovf_range_checks() {
        // 300 does not fit a signed byte -> would throw -> decline.
        let overflow = eval(&[], |e| {
            e.ldc_i4(300);
            e.op(OpCode::Conv_Ovf_I1);
        });
        assert_eq!(overflow, Value::Unknown);
        // 100 fits -> folds.
        let ok = eval(&[], |e| {
            e.ldc_i4(100);
            e.op(OpCode::Conv_Ovf_I1);
        });
        assert_eq!(ok, Value::I32(100));
    }

    #[test]
    fn float_literals_round_trip_with_their_width() {
        // An `ldc.r4` literal must re-emit as `ldc.r4` (not widen to `ldc.r8`),
        // and `ldc.r8` must stay `ldc.r8`.
        let r4 = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
        });
        assert_eq!(r4, Value::F64(1.5, FloatWidth::R4));
        assert_eq!(
            r4.load_instruction().unwrap(),
            Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5))
        );

        let r8 = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.5)));
        });
        assert_eq!(r8, Value::F64(1.5, FloatWidth::R8));
        assert_eq!(
            r8.load_instruction().unwrap(),
            Instruction::new(OpCode::Ldc_R8, Operand::Float64(1.5))
        );
    }

    #[test]
    fn float_arithmetic_preserves_r4_only_when_both_are_r4() {
        // r4 + r4 stays r4 (re-emits as `ldc.r4`)...
        let r4_sum = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
            e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(2.0)));
            e.op(OpCode::Add);
        });
        assert_eq!(r4_sum, Value::F64(3.5, FloatWidth::R4));
        assert_eq!(r4_sum.load_instruction().unwrap().opcode, OpCode::Ldc_R4);

        // ...but any r8 operand widens the result to r8.
        let mixed = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R4, Operand::Float32(1.5)));
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(2.0)));
            e.op(OpCode::Add);
        });
        assert_eq!(mixed, Value::F64(3.5, FloatWidth::R8));
        assert_eq!(mixed.load_instruction().unwrap().opcode, OpCode::Ldc_R8);
    }

    #[test]
    fn conv_truncates_known_float_toward_zero() {
        // `(int)3.9 == 3` and `(int)-3.9 == -3` — truncation toward zero, not
        // rounding or flooring.
        let pos = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(3.9)));
            e.op(OpCode::Conv_I4);
        });
        assert_eq!(pos, Value::I32(3));

        let neg = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(-3.9)));
            e.op(OpCode::Conv_I4);
        });
        assert_eq!(neg, Value::I32(-3));
    }

    #[test]
    fn conv_u1_of_float_masks_like_the_integer_path() {
        // 300.0 truncates to 300 (in the int32 intermediate), then `conv.u1`
        // narrows to a byte: `300 & 0xFF == 44`, as the integer-source path does.
        let top = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(300.0)));
            e.op(OpCode::Conv_U1);
        });
        assert_eq!(top, Value::I32(44));
    }

    #[test]
    fn conv_of_nan_declines() {
        // NaN -> int is unspecified in .NET `conv.*`, so decline.
        let top = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(f64::NAN)));
            e.op(OpCode::Conv_I4);
        });
        assert_eq!(top, Value::Unknown);
    }

    #[test]
    fn conv_of_out_of_range_float_declines() {
        // A double far outside int32 doesn't fit the intermediate -> unspecified
        // in .NET, so decline rather than emit a wrapped constant.
        let top = eval(&[], |e| {
            e.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(1e30)));
            e.op(OpCode::Conv_I4);
        });
        assert_eq!(top, Value::Unknown);
    }
}
