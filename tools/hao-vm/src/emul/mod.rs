//! A small abstract-interpretation emulator for IL.
//!
//! It evaluates instructions over a model stack/locals/args, tracking a value
//! only when it is fully known and otherwise [`Value::Unknown`]. It never calls
//! methods or touches the heap (loads and calls yield `Unknown`), so it always
//! terminates and never runs the target — it exists to fold constant arithmetic
//! so branch conditions and decrypter arguments collapse to literals.
//!
//! A value is all-known or wholly unknown, which is conservative (never wrong,
//! only less precise) and enough for the fully-concrete argument chains
//! obfuscators produce after folding.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use crate::value::{FloatWidth, Value};

mod arith;
mod array;
mod escape;
mod pointers;
#[cfg(test)]
mod tests;

pub use arith::Fault;
use arith::{Cmp, Conv, Widen};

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
    /// Set by the concrete interpreter, which follows calls and fields
    /// itself; the abstract emulator forgets an array that escapes to them.
    pub(crate) concrete: bool,
    /// How many more bytes of heap storage this frame may allocate before
    /// the run's heap budget is spent (unbounded for an abstract run). The
    /// interpreter refills it from the run's total before each instruction.
    pub(crate) heap_left: usize,
    /// Heap bytes allocated since the interpreter last collected them.
    pub(crate) heap_spent: usize,
    /// Set when an allocation was refused for want of budget.
    pub(crate) heap_exhausted: bool,
    /// Work a single instruction did beyond one step (an intrinsic scanning
    /// or building a large collection or string), in steps, charged to the
    /// run's step budget once the instruction is done.
    pub(crate) work: usize,
    /// Bit `n` is set when argument `n` is known to be passed by value, so
    /// loading a struct from it copies the struct. The interpreter sets it
    /// from the method's signature; arguments past the 64th are never
    /// copied.
    pub(crate) by_value_args: u64,
}

/// The heap bytes one modeled array element is charged: what holding a
/// [`Value`] costs the host.
pub(crate) const ELEMENT_BYTES: usize = std::mem::size_of::<Value>();

/// How many elements an intrinsic visits (scanning, copying or building) for
/// one step of the step budget.
pub(crate) const ELEMENTS_PER_STEP: usize = 64;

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
            concrete: false,
            heap_left: usize::MAX,
            heap_spent: 0,
            heap_exhausted: false,
            work: 0,
            by_value_args: 0,
        }
    }

    /// A frame's emulator: `args` as its arguments, `num_locals` unknown
    /// locals, and the model stack reserved to `max_stack`.
    pub(crate) fn with_frame(args: Vec<Value>, num_locals: usize, max_stack: usize) -> Self {
        let mut emulator = Self::with_max_stack(0, num_locals, max_stack);
        emulator.args = args;
        emulator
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

    /// Charges `bytes` of new heap storage to the run's heap budget
    /// ([`VmLimits::heap_bytes`](crate::VmLimits::heap_bytes)). `None` when
    /// the budget can't cover it: nothing is charged, and the run stops on
    /// the limit once the current instruction is done.
    pub(crate) fn allocate(&mut self, bytes: usize) -> Option<()> {
        if bytes > self.heap_left {
            self.heap_exhausted = true;
            return None;
        }
        self.heap_left -= bytes;
        self.heap_spent += bytes;
        Some(())
    }

    /// Whether the heap budget could cover `bytes` more, without charging
    /// them: a check before building something charged once it is made.
    /// `None` (and the run stopped on the limit) when it couldn't.
    pub(crate) fn can_allocate(&mut self, bytes: usize) -> Option<()> {
        if bytes > self.heap_left {
            self.heap_exhausted = true;
            return None;
        }
        Some(())
    }

    /// Charges `steps` of extra work to the run's step budget.
    pub(crate) fn charge_work(&mut self, steps: usize) {
        self.work = self.work.saturating_add(steps);
    }

    /// Charges the work of visiting `elements` elements of a collection,
    /// array or string: one step for every [`ELEMENTS_PER_STEP`].
    pub(crate) fn charge_elements(&mut self, elements: usize) {
        self.charge_work(elements / ELEMENTS_PER_STEP);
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
    #[inline]
    pub fn push(&mut self, value: Value) {
        self.stack.push(value);
    }

    /// Pops a value; an empty stack yields [`Value::Unknown`].
    #[inline]
    pub fn pop(&mut self) -> Value {
        match self.stack.pop() {
            Some(value) => value,
            None => Value::Unknown,
        }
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
        match self.stack.last() {
            Some(value) => value.clone(),
            None => Value::Unknown,
        }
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
        match self.args.get(i) {
            Some(value) => value.clone(),
            None => Value::Unknown,
        }
    }

    /// The current value of local `index` (`Unknown` if out of range).
    pub fn local(&self, index: usize) -> Value {
        match self.locals.get(index) {
            Some(value) => value.clone(),
            None => Value::Unknown,
        }
    }

    /// Emulates a single instruction, updating the stack/locals/args. An
    /// operation that would fault on its known operands (a division by zero,
    /// a checked overflow, an unspecified conversion) is declined: it pushes
    /// [`Value::Unknown`]. See [`try_emulate`](Self::try_emulate) for the fault.
    pub fn emulate(&mut self, insn: &Instruction) {
        if self.try_emulate(insn).is_err() {
            self.push(Value::Unknown);
        }
    }

    /// Emulates a single instruction like [`emulate`](Self::emulate), but
    /// returns the [`Fault`] an operation raises on its known operands
    /// instead of declining it. On a fault the operands have been popped and
    /// nothing is pushed.
    pub fn try_emulate(&mut self, insn: &Instruction) -> Result<(), Fault> {
        use OpCode as O;
        if self.pointer_arithmetic(insn.opcode) {
            return Ok(());
        }
        if let Some((access, index)) = insn.local_access() {
            self.access_local(access, index as usize);
            return Ok(());
        }
        if let Some((access, index)) = insn.arg_access() {
            self.access_arg(access, index as usize);
            return Ok(());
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
                self.push(match &insn.operand {
                    Operand::String(text) => Value::Str(text.into()),
                    // A literal that isn't valid UTF-16, such as an unpaired
                    // surrogate.
                    Operand::RawString(units) => {
                        Value::Str(crate::VmString::from_units(units.clone()))
                    }
                    _ => Value::Unknown,
                });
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
            // The `.ovf` forms trap on overflow and the integer divisions on
            // a zero divisor or `MIN / -1`: a `Fault` the caller declines or
            // throws, never a wrapped value.
            O::Add => self.binary(
                Widen::Signed,
                |a, b| Ok(a.wrapping_add(b)),
                |a, b| Ok(a.wrapping_add(b)),
                |a, b| Ok(a + b),
            )?,
            O::Add_Ovf => self.binary(
                Widen::Signed,
                |a, b| a.checked_add(b).ok_or(Fault::Overflow),
                |a, b| a.checked_add(b).ok_or(Fault::Overflow),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Add_Ovf_Un => self.binary(
                Widen::Unsigned,
                |a, b| unsigned32(a, b, u32::checked_add),
                |a, b| unsigned64(a, b, u64::checked_add),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Sub => self.binary(
                Widen::Signed,
                |a, b| Ok(a.wrapping_sub(b)),
                |a, b| Ok(a.wrapping_sub(b)),
                |a, b| Ok(a - b),
            )?,
            O::Sub_Ovf => self.binary(
                Widen::Signed,
                |a, b| a.checked_sub(b).ok_or(Fault::Overflow),
                |a, b| a.checked_sub(b).ok_or(Fault::Overflow),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Sub_Ovf_Un => self.binary(
                Widen::Unsigned,
                |a, b| unsigned32(a, b, u32::checked_sub),
                |a, b| unsigned64(a, b, u64::checked_sub),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Mul => self.binary(
                Widen::Signed,
                |a, b| Ok(a.wrapping_mul(b)),
                |a, b| Ok(a.wrapping_mul(b)),
                |a, b| Ok(a * b),
            )?,
            O::Mul_Ovf => self.binary(
                Widen::Signed,
                |a, b| a.checked_mul(b).ok_or(Fault::Overflow),
                |a, b| a.checked_mul(b).ok_or(Fault::Overflow),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Mul_Ovf_Un => self.binary(
                Widen::Unsigned,
                |a, b| unsigned32(a, b, u32::checked_mul),
                |a, b| unsigned64(a, b, u64::checked_mul),
                |_, _| Err(Fault::Unspecified),
            )?,
            O::Div => self.binary(
                Widen::Signed,
                |a, b| divide(a, b, i32::checked_div),
                |a, b| divide(a, b, i64::checked_div),
                |a, b| Ok(a / b),
            )?,
            O::Div_Un => self.binary(
                Widen::Unsigned,
                |a, b| divide(a as u32, b as u32, u32::checked_div).map(|v| v as i32),
                |a, b| divide(a as u64, b as u64, u64::checked_div).map(|v| v as i64),
                |a, b| Ok(a / b),
            )?,
            O::Rem => self.binary(
                Widen::Signed,
                |a, b| divide(a, b, i32::checked_rem),
                |a, b| divide(a, b, i64::checked_rem),
                |a, b| Ok(a % b),
            )?,
            O::Rem_Un => self.binary(
                Widen::Unsigned,
                |a, b| divide(a as u32, b as u32, u32::checked_rem).map(|v| v as i32),
                |a, b| divide(a as u64, b as u64, u64::checked_rem).map(|v| v as i64),
                |a, b| Ok(a % b),
            )?,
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
            O::Conv_I1 => self.conv(Conv::I1)?,
            O::Conv_Ovf_I1 => self.conv_ovf(Conv::I1, false)?,
            O::Conv_Ovf_I1_Un => self.conv_ovf(Conv::I1, true)?,
            O::Conv_U1 => self.conv(Conv::U1)?,
            O::Conv_Ovf_U1 => self.conv_ovf(Conv::U1, false)?,
            O::Conv_Ovf_U1_Un => self.conv_ovf(Conv::U1, true)?,
            O::Conv_I2 => self.conv(Conv::I2)?,
            O::Conv_Ovf_I2 => self.conv_ovf(Conv::I2, false)?,
            O::Conv_Ovf_I2_Un => self.conv_ovf(Conv::I2, true)?,
            O::Conv_U2 => self.conv(Conv::U2)?,
            O::Conv_Ovf_U2 => self.conv_ovf(Conv::U2, false)?,
            O::Conv_Ovf_U2_Un => self.conv_ovf(Conv::U2, true)?,
            O::Conv_I4 => self.conv(Conv::I4)?,
            O::Conv_Ovf_I4 => self.conv_ovf(Conv::I4, false)?,
            O::Conv_Ovf_I4_Un => self.conv_ovf(Conv::I4, true)?,
            O::Conv_U4 => self.conv(Conv::U4)?,
            O::Conv_Ovf_U4 => self.conv_ovf(Conv::U4, false)?,
            O::Conv_Ovf_U4_Un => self.conv_ovf(Conv::U4, true)?,
            // Native integers are 64-bit: `conv.i`/`conv.u` are `conv.i8`/`conv.u8`.
            O::Conv_I8 | O::Conv_I => self.conv(Conv::I8)?,
            O::Conv_Ovf_I8 | O::Conv_Ovf_I => self.conv_ovf(Conv::I8, false)?,
            O::Conv_Ovf_I8_Un | O::Conv_Ovf_I_Un => self.conv_ovf(Conv::I8, true)?,
            O::Conv_U8 | O::Conv_U => self.conv(Conv::U8)?,
            O::Conv_Ovf_U8 | O::Conv_Ovf_U => self.conv_ovf(Conv::U8, false)?,
            O::Conv_Ovf_U8_Un | O::Conv_Ovf_U_Un => self.conv_ovf(Conv::U8, true)?,
            O::Conv_R4 => self.conv(Conv::R4)?,
            O::Conv_R8 => self.conv(Conv::R8)?,
            O::Conv_R_Un => self.conv(Conv::RUn)?,
            O::Ceq => self.compare(Cmp::Eq, false),
            O::Cgt => self.compare(Cmp::Gt, false),
            O::Cgt_Un => self.compare(Cmp::Gt, true),
            O::Clt => self.compare(Cmp::Lt, false),
            O::Clt_Un => self.compare(Cmp::Lt, true),
            O::Newarr => self.newarr(insn),
            O::Ldlen => self.ldlen(),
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
            | O::Ldelem => self.load_element(insn),
            O::Stelem_I1
            | O::Stelem_I2
            | O::Stelem_I4
            | O::Stelem_I8
            | O::Stelem_I
            | O::Stelem_R4
            | O::Stelem_R8
            | O::Stelem_Ref
            | O::Stelem => self.store_element(insn),
            O::Ldelema => self.element_address(),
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
            | O::Ldobj => self.load_indirect(insn),
            O::Stind_I1
            | O::Stind_I2
            | O::Stind_I4
            | O::Stind_I8
            | O::Stind_I
            | O::Stind_R4
            | O::Stind_R8
            | O::Stind_Ref
            | O::Stobj => self.store_indirect(insn),
            O::Cpobj => self.copy_object(),
            // Calls consume their arguments (by signature) and yield an unknown
            // result; everything else uses its static stack behaviour.
            // The callee may keep or change any array it is handed.
            O::Call | O::Callvirt | O::Newobj => {
                let (pop, push) = call_stack_effect(insn);
                for argument in self.pop_many(pop) {
                    self.escape(&argument);
                }
                for _ in 0..push {
                    self.push(Value::Unknown);
                }
            }
            // A value stored to a field is reachable from code the run
            // doesn't follow. (The interpreter runs these itself.)
            O::Stfld | O::Stsfld => {
                let value = self.pop();
                self.escape(&value);
                if insn.opcode == O::Stfld {
                    self.pop();
                }
            }
            // Done by the interpreter's step (control flow, fields, casts,
            // boxing, raw memory, `jmp`, …), or not modeled yet (varargs,
            // TypedReference): only the stack effect.
            other => self.stack_effect(other),
        }
        Ok(())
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

/// An unsigned checked operation on two `int32`s' bits.
fn unsigned32(a: i32, b: i32, op: impl Fn(u32, u32) -> Option<u32>) -> Result<i32, Fault> {
    op(a as u32, b as u32)
        .map(|v| v as i32)
        .ok_or(Fault::Overflow)
}

/// An unsigned checked operation on two `int64`s' bits.
fn unsigned64(a: i64, b: i64, op: impl Fn(u64, u64) -> Option<u64>) -> Result<i64, Fault> {
    op(a as u64, b as u64)
        .map(|v| v as i64)
        .ok_or(Fault::Overflow)
}

/// An integer division or remainder: a zero divisor faults with
/// [`Fault::DivideByZero`], and the only other failure, `MIN / -1`, with
/// [`Fault::Overflow`].
fn divide<T: Default + PartialEq>(a: T, b: T, op: impl Fn(T, T) -> Option<T>) -> Result<T, Fault> {
    if b == T::default() {
        return Err(Fault::DivideByZero);
    }
    op(a, b).ok_or(Fault::Overflow)
}

/// The type an instruction's type token names (`ldelem T`, `stobj T`).
fn operand_type_sig(insn: &Instruction) -> Option<TypeSig> {
    match &insn.operand {
        Operand::Token(token) => crate::value::elem_sig(&token.as_type()?),
        _ => None,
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
