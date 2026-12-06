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

/// A shared, mutable single-dimension array of [`Value`]s. Shared (`Rc`) so that
/// `dup`ing an array reference aliases the same storage, as the CLR does.
pub type Array = std::rc::Rc<std::cell::RefCell<Vec<Value>>>;

/// An abstractly-interpreted value. Anything not fully known is [`Unknown`].
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Not statically known.
    Unknown,
    /// A null reference.
    Null,
    /// A known 32-bit integer (also used for `bool`/`char` as `0`/`1`/code unit).
    I32(i32),
    /// A known 64-bit integer.
    I64(i64),
    /// A known floating-point value (`r4` or `r8`).
    F64(f64),
    /// A known string literal.
    Str(String),
    /// A known single-dimension array (its length is known; elements may be
    /// individually `Unknown`).
    Array(Array),
    /// A `System.Text.Encoding` instance, by scheme — the receiver the
    /// interpreter needs to model `Encoding.GetString`.
    Encoding(TextEncoding),
    /// A managed pointer to an array element (`&array[index]`), as produced by
    /// `ldelema` and read/written through `ldind`/`stind`. Shares the array's
    /// storage, so writes are visible through the array.
    ElemRef(Array, usize),
    /// A `MemoryStream` over a known byte buffer, with a read position. Shared,
    /// so reads advance the position seen through every alias.
    Stream(std::rc::Rc<std::cell::RefCell<ByteStream>>),
}

/// The state of a modeled [`MemoryStream`](Value::Stream): its bytes and read
/// position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteStream {
    /// The backing bytes.
    pub bytes: Vec<u8>,
    /// The current read position.
    pub pos: usize,
}

/// The text encodings the interpreter can decode (`Encoding.GetString`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    /// UTF-8.
    Utf8,
    /// UTF-16 little-endian (`System.Text.Encoding.Unicode`).
    Utf16Le,
    /// ASCII.
    Ascii,
}

impl TextEncoding {
    /// Decodes `bytes` to a string (lossily), per the encoding.
    pub fn decode(self, bytes: &[u8]) -> String {
        match self {
            TextEncoding::Utf8 | TextEncoding::Ascii => String::from_utf8_lossy(bytes).into_owned(),
            TextEncoding::Utf16Le => {
                let (pairs, _) = bytes.as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
                String::from_utf16_lossy(&units)
            }
        }
    }
}

impl Value {
    /// The value as an `i32`, if known and integral.
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Value::I32(v) => Some(*v),
            Value::I64(v) => i32::try_from(*v).ok(),
            _ => None,
        }
    }

    /// The value as an `i64`, if known and integral.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I32(v) => Some(*v as i64),
            Value::I64(v) => Some(*v),
            _ => None,
        }
    }

    /// The value as a string, if it is a known literal.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Whether the value is known (not [`Unknown`]).
    pub fn is_known(&self) -> bool {
        !matches!(self, Value::Unknown)
    }

    /// Truthiness for a conditional branch, if statically known.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::I32(v) => Some(*v != 0),
            Value::I64(v) => Some(*v != 0),
            Value::Null => Some(false),
            Value::Str(_) => Some(true),
            _ => None,
        }
    }

    /// The single instruction that pushes this value, if one exists (a scalar,
    /// string or null — not an array or an unknown).
    pub fn load_instruction(&self) -> Option<Instruction> {
        Some(match self {
            Value::Str(s) => Instruction::ldstr(s.clone()),
            Value::I32(n) => Instruction::ldc_i4(*n),
            Value::I64(n) => Instruction::new(OpCode::Ldc_I8, Operand::Int64(*n)),
            Value::F64(n) => Instruction::new(OpCode::Ldc_R8, Operand::Float64(*n)),
            Value::Null => Instruction::simple(OpCode::Ldnull),
            Value::Array(_)
            | Value::Encoding(_)
            | Value::ElemRef(..)
            | Value::Stream(_)
            | Value::Unknown => return None,
        })
    }
}

/// The emulator state: a model evaluation stack plus known argument and local
/// slots. Build one, seed known args/locals, then [`emulate`](Self::emulate)
/// each instruction of a straight-line run.
#[derive(Debug, Clone, Default)]
pub struct Emulator {
    /// The model evaluation stack (public so passes can inspect/seed it).
    pub stack: Vec<Value>,
    args: Vec<Value>,
    locals: Vec<Value>,
}

impl Emulator {
    /// A fresh emulator with `num_args` and `num_locals` unknown slots.
    pub fn new(num_args: usize, num_locals: usize) -> Self {
        Self {
            stack: Vec::new(),
            args: vec![Value::Unknown; num_args],
            locals: vec![Value::Unknown; num_locals],
        }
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

    /// The top of the stack without removing it.
    pub fn peek(&self) -> Value {
        self.stack.last().cloned().unwrap_or(Value::Unknown)
    }

    /// Clears the model stack.
    pub fn clear_stack(&mut self) {
        self.stack.clear();
    }

    fn arg(&self, i: usize) -> Value {
        self.args.get(i).cloned().unwrap_or(Value::Unknown)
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
            (Value::F64(x), Value::F64(y)) => fd(*x, *y).map(Value::F64),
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
            (Value::F64(x), Value::F64(y)) => Some(match op {
                Cmp::Eq => x == y,
                Cmp::Gt => x > y,
                Cmp::Lt => x < y,
            }),
            _ => None,
        };
        self.push(match r {
            Some(b) => Value::I32(b as i32),
            None => Value::Unknown,
        });
    }

    fn conv(&mut self, kind: Conv) {
        let v = self.pop();
        let as_i64 = v.as_i64();
        let as_f = match &v {
            Value::F64(f) => Some(*f),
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
            Conv::U8 => as_i64.map(Value::I64),
            Conv::R => as_f.map(Value::F64),
        };
        self.push(r.unwrap_or(Value::Unknown));
    }

    /// Emulates a single instruction, updating the stack/locals/args.
    pub fn emulate(&mut self, insn: &Instruction) {
        use OpCode as O;
        match insn.opcode {
            O::Nop => {}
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
                Operand::Float32(v) => Value::F64(v as f64),
                _ => Value::Unknown,
            }),
            O::Ldc_R8 => self.push(match insn.operand {
                Operand::Float64(v) => Value::F64(v),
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
                let v = self.pop();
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
                let v = self.pop();
                self.set_local(0, v);
            }
            O::Stloc_1 => {
                let v = self.pop();
                self.set_local(1, v);
            }
            O::Stloc_2 => {
                let v = self.pop();
                self.set_local(2, v);
            }
            O::Stloc_3 => {
                let v = self.pop();
                self.set_local(3, v);
            }
            O::Stloc | O::Stloc_S => {
                let v = self.pop();
                self.set_local(operand_index(&insn.operand), v);
            }
            O::Ldloca | O::Ldloca_S => {
                self.set_local(operand_index(&insn.operand), Value::Unknown);
                self.push(Value::Unknown);
            }
            O::Add | O::Add_Ovf | O::Add_Ovf_Un => self.bin(
                |a, b| Some(a.wrapping_add(b)),
                |a, b| Some(a.wrapping_add(b)),
                |a, b| Some(a + b),
            ),
            O::Sub | O::Sub_Ovf | O::Sub_Ovf_Un => self.bin(
                |a, b| Some(a.wrapping_sub(b)),
                |a, b| Some(a.wrapping_sub(b)),
                |a, b| Some(a - b),
            ),
            O::Mul | O::Mul_Ovf | O::Mul_Ovf_Un => self.bin(
                |a, b| Some(a.wrapping_mul(b)),
                |a, b| Some(a.wrapping_mul(b)),
                |a, b| Some(a * b),
            ),
            O::Div => self.bin(
                |a, b| (b != 0).then(|| a.wrapping_div(b)),
                |a, b| (b != 0).then(|| a.wrapping_div(b)),
                |a, b| Some(a / b),
            ),
            O::Div_Un => self.bin(
                |a, b| (b != 0).then(|| ((a as u32) / (b as u32)) as i32),
                |a, b| (b != 0).then(|| ((a as u64) / (b as u64)) as i64),
                |a, b| Some(a / b),
            ),
            O::Rem => self.bin(
                |a, b| (b != 0).then(|| a.wrapping_rem(b)),
                |a, b| (b != 0).then(|| a.wrapping_rem(b)),
                |a, b| Some(a % b),
            ),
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
                    Value::F64(x) => Value::F64(-x),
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
            O::Conv_I1 | O::Conv_Ovf_I1 | O::Conv_Ovf_I1_Un => self.conv(Conv::I1),
            O::Conv_U1 | O::Conv_Ovf_U1 | O::Conv_Ovf_U1_Un => self.conv(Conv::U1),
            O::Conv_I2 | O::Conv_Ovf_I2 | O::Conv_Ovf_I2_Un => self.conv(Conv::I2),
            O::Conv_U2 | O::Conv_Ovf_U2 | O::Conv_Ovf_U2_Un => self.conv(Conv::U2),
            O::Conv_I4
            | O::Conv_I
            | O::Conv_Ovf_I4
            | O::Conv_Ovf_I4_Un
            | O::Conv_Ovf_I
            | O::Conv_Ovf_I_Un => self.conv(Conv::I4),
            O::Conv_U4
            | O::Conv_U
            | O::Conv_Ovf_U4
            | O::Conv_Ovf_U4_Un
            | O::Conv_Ovf_U
            | O::Conv_Ovf_U_Un => self.conv(Conv::U4),
            O::Conv_I8 | O::Conv_Ovf_I8 | O::Conv_Ovf_I8_Un => self.conv(Conv::I8),
            O::Conv_U8 | O::Conv_Ovf_U8 | O::Conv_Ovf_U8_Un => self.conv(Conv::U8),
            O::Conv_R4 | O::Conv_R8 | O::Conv_R_Un => self.conv(Conv::R),
            O::Ceq => self.compare(Cmp::Eq, false),
            O::Cgt => self.compare(Cmp::Gt, false),
            O::Cgt_Un => self.compare(Cmp::Gt, true),
            O::Clt => self.compare(Cmp::Lt, false),
            O::Clt_Un => self.compare(Cmp::Lt, true),
            O::Newarr => {
                let len = self.pop();
                self.push(match len.as_i32() {
                    Some(n) if n >= 0 => {
                        Value::Array(std::rc::Rc::new(std::cell::RefCell::new(vec![
                            Value::I32(0);
                            n as usize
                        ])))
                    }
                    _ => Value::Unknown,
                });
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
                let value = self.pop();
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
            | O::Ldind_Ref => {
                let pointer = self.pop();
                self.push(match pointer {
                    Value::ElemRef(a, i) => a.borrow().get(i).cloned().unwrap_or(Value::Unknown),
                    _ => Value::Unknown,
                });
            }
            // `stind.*`: write through a managed pointer.
            O::Stind_I1
            | O::Stind_I2
            | O::Stind_I4
            | O::Stind_I8
            | O::Stind_I
            | O::Stind_R4
            | O::Stind_R8
            | O::Stind_Ref => {
                let value = self.pop();
                if let Value::ElemRef(a, i) = self.pop() {
                    if let Some(slot) = a.borrow_mut().get_mut(i) {
                        *slot = value;
                    }
                }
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
            other => {
                let sb = other.stack_behaviour();
                for _ in 0..sb.pop.unwrap_or(0) {
                    self.pop();
                }
                for _ in 0..sb.push.unwrap_or(0) {
                    self.push(Value::Unknown);
                }
            }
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
    R,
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
    if let Operand::Token(token) = &insn.operand {
        if let Some(sig) = token.method_sig() {
            let mut pop = sig.params.len();
            if insn.opcode != OpCode::Newobj && sig.has_this() {
                pop += 1;
            }
            let push = usize::from(insn.opcode == OpCode::Newobj || !sig.ret.is_void());
            return (pop, push);
        }
    }
    // Unknown signature: assume it leaves one result (over-push is harmless here).
    (0, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};

    /// Emulate a straight-line body (no branches) and return the final stack top.
    fn eval(args: &[Value], build: impl FnOnce(&mut Emitter)) -> Value {
        let body = Emitter::build(build);
        let mut e = Emulator::new(args.len(), body.locals.len());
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
}
