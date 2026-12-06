//! A bounded concrete interpreter for side-effect-free methods.
//!
//! Where [`emul`](crate::engine::emul) abstractly interprets one straight-line
//! run (and bails at the first branch), this executes a whole method with
//! *concrete* arguments, following branches and loops with a program counter
//! until it hits `ret` — bounded by a step budget so it always terminates.
//!
//! It only runs methods that are provably side-effect-free ([`is_interpretable`]):
//! value computation, local/argument traffic, and control flow, with no calls,
//! field/array access or exception handling. That makes it safe to replace a
//! call to such a method with the value it returns, and it is exactly what the
//! numeric constant decoders obfuscators emit (pure integer math, often with a
//! loop) reduce to.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::entries::{MemberRefParent, TypeName};
use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};
use hao::prelude::well_known::{
    SystemIoType, SystemRuntimeCompilerServicesType, SystemTextType, SystemType,
};

use crate::engine::emul::{ByteStream, Emulator, TextEncoding, Value};

/// Instructions executed before giving up — guards loops and non-termination.
pub const DEFAULT_BUDGET: usize = 1 << 20;

/// Interprets `body` with concrete `args`, returning the value it returns, if
/// the method [is interpretable](is_interpretable), terminates within
/// [`DEFAULT_BUDGET`] steps, and returns a known value.
pub fn eval(body: &MethodBody, args: &[Value]) -> Option<Value> {
    eval_with_budget(body, args, DEFAULT_BUDGET)
}

/// [`eval`] with an explicit step budget.
pub fn eval_with_budget(body: &MethodBody, args: &[Value], budget: usize) -> Option<Value> {
    if !is_interpretable(body) {
        return None;
    }
    run(body, args, budget, &mut StaticStore::new(), 0)
}

/// A shared static-field store: `(field, value)` pairs, matched by identity.
/// Threaded across runs so one method's `stsfld` is visible to another's
/// `ldsfld` (a decoder populating a buffer that a decrypter later reads).
pub type StaticStore = Vec<(
    hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
    Value,
)>;

/// Like [`eval`], but sharing `statics` across calls and permitting `ldsfld`/
/// `stsfld` (which stateless [`eval`] rejects, since inlining a method that
/// writes a global would drop the write). Used by the ConfuserEx constants
/// strategy to run a decoder, then its decrypter, against one static store.
pub fn eval_with_statics(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    if !is_interpretable_stateful(body) {
        return None;
    }
    run(body, args, DEFAULT_BUDGET, statics, 0)
}

/// Maximum nested in-module call depth before giving up (guards recursion).
const MAX_CALL_DEPTH: usize = 64;

fn run(
    body: &MethodBody,
    args: &[Value],
    budget: usize,
    statics: &mut StaticStore,
    depth: usize,
) -> Option<Value> {
    let code = &body.instructions;
    let mut emu = Emulator::new(args.len(), body.locals.len());
    for (i, a) in args.iter().enumerate() {
        emu.set_arg(i, a.clone());
    }

    let mut pc = 0usize;
    let mut steps = 0usize;
    while pc < code.len() {
        steps += 1;
        if steps > budget {
            return None;
        }
        let insn = &code[pc];
        pc = match insn.opcode {
            OpCode::Ret => {
                let v = emu.peek();
                return v.is_known().then_some(v);
            }
            OpCode::Br | OpCode::Br_S => target(insn)?,
            OpCode::Brtrue | OpCode::Brtrue_S => {
                if emu.pop().as_bool()? {
                    target(insn)?
                } else {
                    pc + 1
                }
            }
            OpCode::Brfalse | OpCode::Brfalse_S => {
                if emu.pop().as_bool()? {
                    pc + 1
                } else {
                    target(insn)?
                }
            }
            OpCode::Beq | OpCode::Beq_S => branch_if(&mut emu, insn, pc, Cmp::Eq, false)?,
            OpCode::Bne_Un | OpCode::Bne_Un_S => branch_if(&mut emu, insn, pc, Cmp::Ne, true)?,
            OpCode::Bge | OpCode::Bge_S => branch_if(&mut emu, insn, pc, Cmp::Ge, false)?,
            OpCode::Bge_Un | OpCode::Bge_Un_S => branch_if(&mut emu, insn, pc, Cmp::Ge, true)?,
            OpCode::Bgt | OpCode::Bgt_S => branch_if(&mut emu, insn, pc, Cmp::Gt, false)?,
            OpCode::Bgt_Un | OpCode::Bgt_Un_S => branch_if(&mut emu, insn, pc, Cmp::Gt, true)?,
            OpCode::Ble | OpCode::Ble_S => branch_if(&mut emu, insn, pc, Cmp::Le, false)?,
            OpCode::Ble_Un | OpCode::Ble_Un_S => branch_if(&mut emu, insn, pc, Cmp::Le, true)?,
            OpCode::Blt | OpCode::Blt_S => branch_if(&mut emu, insn, pc, Cmp::Lt, false)?,
            OpCode::Blt_Un | OpCode::Blt_Un_S => branch_if(&mut emu, insn, pc, Cmp::Lt, true)?,
            OpCode::Switch => {
                let index = emu.pop().as_i32()?;
                let labels = match &insn.operand {
                    Operand::Switch(labels) => labels,
                    _ => return None,
                };
                usize::try_from(index)
                    .ok()
                    .and_then(|i| labels.get(i))
                    .map(|l| l.0)
                    .unwrap_or(pc + 1)
            }
            // A runtime handle we don't model as a value; its only consumer here
            // is `InitializeArray`, which reads the field via the preceding ldtoken.
            OpCode::Ldtoken => {
                emu.push(Value::Unknown);
                pc + 1
            }
            // The address of a local; its only consumers here are `initobj`
            // (default-init, modeled as a no-op since the result is overwritten)
            // — a store through the pointer is rejected by `is_interpretable`.
            OpCode::Ldloca | OpCode::Ldloca_S => {
                emu.push(Value::Unknown);
                pc + 1
            }
            OpCode::Initobj => {
                emu.pop(); // the local address
                pc + 1
            }
            OpCode::Ldsfld => {
                let value = static_get(statics, field_operand(insn)?);
                emu.push(value);
                pc + 1
            }
            OpCode::Stsfld => {
                let value = emu.pop();
                static_set(statics, field_operand(insn)?, value);
                pc + 1
            }
            // `box`/`unbox.any` are identity in our (already-unboxed) value model.
            OpCode::Box | OpCode::Unbox_Any => pc + 1,
            // `sizeof` of a generic/unmodeled type: unknown (used only on paths
            // we don't fold, e.g. the array branch of a generic decrypter).
            OpCode::Sizeof => {
                emu.push(Value::Unknown);
                pc + 1
            }
            // `newobj MemoryStream(byte[])`: wrap the byte buffer in a stream.
            OpCode::Newobj if is_memorystream_ctor(insn) => {
                let argc = member_param_count(insn);
                let mut call_args = vec![Value::Unknown; argc];
                for slot in call_args.iter_mut().rev() {
                    *slot = emu.pop();
                }
                let bytes = call_args.iter().find_map(array_bytes)?;
                emu.push(Value::Stream(Rc::new(RefCell::new(ByteStream {
                    bytes,
                    pos: 0,
                }))));
                pc + 1
            }
            OpCode::Call | OpCode::Callvirt => {
                if let Some(intr) = intrinsic(insn) {
                    match intr {
                        Intrinsic::InitializeArray => {
                            emu.pop(); // the field handle
                            let array = emu.pop();
                            let bytes = field_rva_before(code, pc);
                            if let (Value::Array(a), Some(bytes)) = (array, bytes) {
                                fill_array(&a, &bytes);
                            }
                        }
                        Intrinsic::Encoding(scheme) => emu.push(Value::Encoding(scheme)),
                        // `string.Intern(s)` returns the same string: leave it.
                        Intrinsic::Intern => {}
                        Intrinsic::GetString => {
                            let s = get_string(&mut emu, insn)?;
                            emu.push(Value::Str(s));
                        }
                        Intrinsic::Opaque => {
                            if let Operand::Token(t) = &insn.operand {
                                if let Some(sig) = t.method_sig() {
                                    let pops = sig.params.len() + usize::from(sig.has_this());
                                    for _ in 0..pops {
                                        emu.pop();
                                    }
                                    if !sig.ret.is_void() {
                                        emu.push(Value::Unknown);
                                    }
                                }
                            }
                        }
                        Intrinsic::StreamLength => match emu.pop() {
                            Value::Stream(s) => emu.push(Value::I32(s.borrow().bytes.len() as i32)),
                            _ => return None,
                        },
                        Intrinsic::StreamRead1 => match emu.pop() {
                            Value::Stream(s) => {
                                let mut st = s.borrow_mut();
                                let byte = if st.pos < st.bytes.len() {
                                    let b = st.bytes[st.pos] as i32;
                                    st.pos += 1;
                                    b
                                } else {
                                    -1
                                };
                                emu.push(Value::I32(byte));
                            }
                            _ => return None,
                        },
                        Intrinsic::StreamReadBuf => {
                            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
                            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
                            let (buffer, stream) = (emu.pop(), emu.pop());
                            let (Value::Array(buf), Value::Stream(s)) = (buffer, stream) else {
                                return None;
                            };
                            let mut st = s.borrow_mut();
                            let n = count.min(st.bytes.len().saturating_sub(st.pos));
                            {
                                let mut b = buf.borrow_mut();
                                for k in 0..n {
                                    if let Some(slot) = b.get_mut(offset + k) {
                                        *slot = Value::I32(st.bytes[st.pos + k] as i32);
                                    }
                                }
                            }
                            st.pos += n;
                            emu.push(Value::I32(n as i32));
                        }
                    }
                    pc + 1
                } else {
                    // An in-module static method: interpret it recursively, sharing
                    // the static store (so a cctor can run a decoder, etc.).
                    match execute_call(insn, &mut emu, budget, statics, depth) {
                        CallEval::Value(v) => emu.push(v),
                        CallEval::Void => {}
                        CallEval::Unevaluable => return None,
                    }
                    pc + 1
                }
            }
            _ => {
                emu.emulate(insn);
                pc + 1
            }
        };
    }
    None
}

#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Evaluates a two-operand comparison branch and returns the next pc.
fn branch_if(
    emu: &mut Emulator,
    insn: &Instruction,
    pc: usize,
    cmp: Cmp,
    unsigned: bool,
) -> Option<usize> {
    let b = emu.pop();
    let a = emu.pop();
    Some(if compare(&a, &b, cmp, unsigned)? {
        target(insn)?
    } else {
        pc + 1
    })
}

fn compare(a: &Value, b: &Value, cmp: Cmp, unsigned: bool) -> Option<bool> {
    match (a, b) {
        (Value::I32(x), Value::I32(y)) => Some(cmp_int(*x as i64, *y as i64, cmp, unsigned, 32)),
        (Value::I64(x), Value::I64(y)) => Some(cmp_int(*x, *y, cmp, unsigned, 64)),
        (Value::I32(x), Value::I64(y)) => Some(cmp_int(*x as i64, *y, cmp, unsigned, 64)),
        (Value::I64(x), Value::I32(y)) => Some(cmp_int(*x, *y as i64, cmp, unsigned, 64)),
        (Value::F64(x), Value::F64(y)) => Some(match cmp {
            Cmp::Eq => x == y,
            Cmp::Ne => x != y,
            Cmp::Lt => x < y,
            Cmp::Le => x <= y,
            Cmp::Gt => x > y,
            Cmp::Ge => x >= y,
        }),
        _ => None,
    }
}

fn cmp_int(a: i64, b: i64, cmp: Cmp, unsigned: bool, bits: u32) -> bool {
    if unsigned {
        let (ua, ub) = if bits == 32 {
            (a as u32 as u64, b as u32 as u64)
        } else {
            (a as u64, b as u64)
        };
        match cmp {
            Cmp::Eq => ua == ub,
            Cmp::Ne => ua != ub,
            Cmp::Lt => ua < ub,
            Cmp::Le => ua <= ub,
            Cmp::Gt => ua > ub,
            Cmp::Ge => ua >= ub,
        }
    } else {
        match cmp {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

/// The absolute instruction index a single-target branch jumps to.
fn target(insn: &Instruction) -> Option<usize> {
    match &insn.operand {
        Operand::Target(label) => Some(label.0),
        _ => None,
    }
}

/// Whether `body` contains only opcodes the stateless interpreter can execute
/// with no observable side effects: value computation, local arrays, control
/// flow, `ret`, `ldtoken`, and calls to recognized pure [intrinsics](Intrinsic).
pub fn is_interpretable(body: &MethodBody) -> bool {
    interpretable(body, false)
}

/// Like [`is_interpretable`] but also admitting static-field reads/writes
/// (`ldsfld`/`stsfld`), for [`eval_with_statics`].
fn is_interpretable_stateful(body: &MethodBody) -> bool {
    interpretable(body, true)
}

fn interpretable(body: &MethodBody, allow_statics: bool) -> bool {
    body.exception_handlers.is_empty()
        && body.instructions.iter().all(|i| {
            is_value_opcode(i.opcode)
                || is_array_opcode(i.opcode)
                || is_branch_opcode(i.opcode)
                || i.opcode == OpCode::Ret
                || i.opcode == OpCode::Ldtoken
                || matches!(
                    i.opcode,
                    OpCode::Box
                        | OpCode::Unbox_Any
                        | OpCode::Ldloca
                        | OpCode::Ldloca_S
                        | OpCode::Initobj
                        | OpCode::Sizeof
                )
                || (matches!(i.opcode, OpCode::Call | OpCode::Callvirt) && intrinsic(i).is_some())
                || (i.opcode == OpCode::Newobj && is_memorystream_ctor(i))
                || is_pointer_read_opcode(i.opcode)
                || (allow_statics
                    && (matches!(i.opcode, OpCode::Ldsfld | OpCode::Stsfld)
                        || is_pointer_write_opcode(i.opcode)))
                // An in-module static call (incl. a generic instantiation); its
                // interpretability is checked when executed (failure abandons
                // the whole evaluation).
                || (allow_statics
                    && i.opcode == OpCode::Call
                    && matches!(&i.operand, Operand::Token(t) if callee_method(t).is_some()))
        })
}

/// The field a `ldsfld`/`stsfld` operand refers to.
fn field_operand(
    insn: &Instruction,
) -> Option<&hao::dotnet::entries::Entry<hao::dotnet::entries::Field>> {
    match &insn.operand {
        Operand::Token(MemberToken::Field(f)) => Some(f),
        _ => None,
    }
}

/// Reads a static's value from the store (`Unknown` if never written).
fn static_get(
    statics: &StaticStore,
    field: &hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
) -> Value {
    statics
        .iter()
        .find(|(f, _)| f.ptr_eq(field))
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Unknown)
}

/// Writes a static's value into the store.
fn static_set(
    statics: &mut StaticStore,
    field: &hao::dotnet::entries::Entry<hao::dotnet::entries::Field>,
    value: Value,
) {
    match statics.iter_mut().find(|(f, _)| f.ptr_eq(field)) {
        Some(slot) => slot.1 = value,
        None => statics.push((field.clone(), value)),
    }
}

/// A BCL call the interpreter models directly (rather than executing its body).
/// All are side-effect-free, so admitting them keeps inlining sound.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Intrinsic {
    /// `RuntimeHelpers.InitializeArray(array, fieldHandle)` — fill `array` from
    /// the FieldRVA bytes of the field named by the preceding `ldtoken`.
    InitializeArray,
    /// An `Encoding` property getter (`get_UTF8`/`get_Unicode`/`get_ASCII`).
    Encoding(TextEncoding),
    /// `Encoding.GetString(byte[])` or `GetString(byte[], int, int)`.
    GetString,
    /// `string.Intern(string)` — identity.
    Intern,
    /// A pure BCL call whose result we don't model (e.g. `Buffer.BlockCopy`,
    /// `Array.CreateInstance`, the `Type` reflection helpers): consumes its
    /// arguments and yields `Unknown`. Admitting it lets a method interpret even
    /// when an unreachable branch uses it; the reachable path either never calls
    /// it or sees `Unknown` and bails.
    Opaque,
    /// `Stream.get_Length` on a modeled `MemoryStream`.
    StreamLength,
    /// `Stream.ReadByte` — read one byte and advance (or -1 at end).
    StreamRead1,
    /// `Stream.Read(byte[], int, int)` — read into a buffer and advance.
    StreamReadBuf,
}

/// The intrinsic a call targets, matched by its WellKnown declaring type and
/// method name. Anchoring to the type avoids colliding with same-named methods
/// on other types (e.g. an in-module `Read`).
fn intrinsic(insn: &Instruction) -> Option<Intrinsic> {
    Some(
        if calls_method(
            insn,
            SystemRuntimeCompilerServicesType::RuntimeHelpers,
            "InitializeArray",
        ) {
            Intrinsic::InitializeArray
        } else if calls_method(insn, SystemTextType::Encoding, "get_UTF8") {
            Intrinsic::Encoding(TextEncoding::Utf8)
        } else if calls_method(insn, SystemTextType::Encoding, "get_Unicode") {
            Intrinsic::Encoding(TextEncoding::Utf16Le)
        } else if calls_method(insn, SystemTextType::Encoding, "get_ASCII") {
            Intrinsic::Encoding(TextEncoding::Ascii)
        } else if calls_method(insn, SystemTextType::Encoding, "GetString") {
            Intrinsic::GetString
        } else if calls_method(insn, SystemType::String, "Intern") {
            Intrinsic::Intern
        } else if calls_method(insn, SystemType::Buffer, "BlockCopy")
            || calls_method(insn, SystemType::Array, "CreateInstance")
            || calls_method(insn, SystemType::Type, "GetTypeFromHandle")
            || calls_method(insn, SystemType::Type, "GetElementType")
            || calls_method(insn, SystemType::Object, "GetType")
        {
            Intrinsic::Opaque
        } else if calls_method(insn, SystemIoType::Stream, "get_Length") {
            Intrinsic::StreamLength
        } else if calls_method(insn, SystemIoType::Stream, "ReadByte") {
            Intrinsic::StreamRead1
        } else if calls_method(insn, SystemIoType::Stream, "Read") {
            Intrinsic::StreamReadBuf
        } else {
            return None;
        },
    )
}

/// Evaluates an `Encoding.GetString` call: pops the (optional) `count`/`start`,
/// the byte array, and the `Encoding` receiver, and decodes the slice.
fn get_string(emu: &mut Emulator, insn: &Instruction) -> Option<String> {
    let has_range = member_param_count(insn) >= 3;
    let (start, count) = if has_range {
        let count = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (start, Some(count))
    } else {
        (0, None)
    };
    let array = emu.pop();
    let scheme = match emu.pop() {
        Value::Encoding(e) => e,
        _ => return None,
    };
    let bytes = array_bytes(&array)?;
    let start = usize::try_from(start).ok()?;
    let slice = match count {
        Some(c) => bytes.get(start..start + usize::try_from(c).ok()?)?,
        None => bytes.get(start..)?,
    };
    Some(scheme.decode(slice))
}

/// The low byte of each element of a byte array value.
fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}

/// The declared parameter count (excluding `this`) of a call's target.
fn member_param_count(insn: &Instruction) -> usize {
    match &insn.operand {
        Operand::Token(token) => token.method_sig().map_or(0, |s| s.params.len()),
        _ => 0,
    }
}

/// The in-module method a call token targets, resolving a generic instantiation
/// (`MethodSpec`) to its definition. Type arguments are irrelevant here — the
/// decrypter dispatches on a numeric tag, not `typeof(T)`.
pub(crate) fn callee_method(
    token: &MemberToken,
) -> Option<hao::dotnet::entries::Entry<hao::dotnet::entries::Method>> {
    use hao::dotnet::entries::MethodDefOrRef;
    match token {
        MemberToken::Method(m) => Some(m.clone()),
        MemberToken::MethodSpec(ms) => match &ms.get().method {
            MethodDefOrRef::Method(m) => Some(m.clone()),
            MethodDefOrRef::MemberRef(_) => None,
        },
        _ => None,
    }
}

/// Outcome of trying to interpret a `call` to an in-module method.
enum CallEval {
    /// The callee returned this value.
    Value(Value),
    /// The callee returned void (ran for its effect on the static store).
    Void,
    /// The callee can't be interpreted — abandon the whole evaluation.
    Unevaluable,
}

/// Interprets a `call` to an in-module static method: pops its arguments, runs
/// its body recursively against the shared static store, and reports the result.
fn execute_call(
    insn: &Instruction,
    emu: &mut Emulator,
    budget: usize,
    statics: &mut StaticStore,
    depth: usize,
) -> CallEval {
    if depth >= MAX_CALL_DEPTH {
        return CallEval::Unevaluable;
    }
    let token = match &insn.operand {
        Operand::Token(t) => t,
        _ => return CallEval::Unevaluable,
    };
    let (body, argc, returns_value) = match callee_method(token) {
        Some(method_entry) => {
            let method = method_entry.get();
            if !method.is_static() {
                return CallEval::Unevaluable;
            }
            let body = match &method.body {
                Some(b) => b.clone(),
                None => return CallEval::Unevaluable,
            };
            (
                body,
                method.signature.params.len(),
                !method.signature.ret.is_void(),
            )
        }
        None => return CallEval::Unevaluable,
    };
    let mut call_args = vec![Value::Unknown; argc];
    for slot in call_args.iter_mut().rev() {
        *slot = emu.pop();
    }
    match run(&body, &call_args, budget, statics, depth + 1) {
        Some(v) if returns_value => CallEval::Value(v),
        None if returns_value => CallEval::Unevaluable,
        _ => CallEval::Void,
    }
}

/// Whether `insn` calls a method named `name` declared on the well-known type
/// `declaring` (a `MemberRef`; in-module methods never match a BCL type).
fn calls_method(insn: &Instruction, declaring: impl TypeName, name: &str) -> bool {
    match &insn.operand {
        Operand::Token(MemberToken::MemberRef(m)) => {
            let m = m.get();
            m.name == name && declaring_is(&m.parent, declaring)
        }
        _ => false,
    }
}

/// Whether a member-ref parent is the well-known type `ty`.
fn declaring_is(parent: &MemberRefParent, ty: impl TypeName) -> bool {
    match parent {
        MemberRefParent::TypeRef(t) => t.get().full_name_is(ty),
        MemberRefParent::TypeDef(t) => t.get().full_name_is(ty),
        _ => false,
    }
}

/// Whether `insn` is `newobj MemoryStream(..)`. The opcode implies a constructor,
/// so only the declaring type is checked.
fn is_memorystream_ctor(insn: &Instruction) -> bool {
    match &insn.operand {
        Operand::Token(MemberToken::MemberRef(m)) => {
            declaring_is(&m.get().parent, SystemIoType::MemoryStream)
        }
        _ => false,
    }
}

/// The FieldRVA bytes of the field in the `ldtoken` immediately before `pc`.
fn field_rva_before(code: &[Instruction], pc: usize) -> Option<Vec<u8>> {
    let prev = code.get(pc.checked_sub(1)?)?;
    if prev.opcode != OpCode::Ldtoken {
        return None;
    }
    match &prev.operand {
        Operand::Token(MemberToken::Field(f)) => f.get().initial_value.clone(),
        _ => None,
    }
}

/// Fills `array` with `bytes`, unpacking little-endian per the element width
/// implied by `bytes.len() / array.len()` (1/2/4 → i32, 8 → i64).
fn fill_array(array: &Rc<RefCell<Vec<Value>>>, bytes: &[u8]) {
    let mut a = array.borrow_mut();
    if a.is_empty() {
        return;
    }
    let width = bytes.len() / a.len();
    for (i, slot) in a.iter_mut().enumerate() {
        let start = i * width;
        let chunk = match bytes.get(start..start + width) {
            Some(c) => c,
            None => break,
        };
        *slot = match width {
            1 => Value::I32(chunk[0] as i32),
            2 => Value::I32(u16::from_le_bytes([chunk[0], chunk[1]]) as i32),
            4 => Value::I32(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])),
            8 => Value::I64(i64::from_le_bytes(chunk.try_into().unwrap())),
            _ => Value::Unknown,
        };
    }
}

/// Managed-pointer reads: `ldelema` (take an element's address) and the `ldind`
/// family (read through it). Side-effect-free, so allowed in both modes.
fn is_pointer_read_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldelema
            | Ldind_I1
            | Ldind_U1
            | Ldind_I2
            | Ldind_U2
            | Ldind_I4
            | Ldind_U4
            | Ldind_I8
            | Ldind_I
            | Ldind_R4
            | Ldind_R8
            | Ldind_Ref
    )
}

/// Managed-pointer writes (`stind`): allowed only in the stateful mode, since a
/// `stind` into an array taken from a static mutates global state.
fn is_pointer_write_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Stind_I1 | Stind_I2 | Stind_I4 | Stind_I8 | Stind_I | Stind_R4 | Stind_R8 | Stind_Ref
    )
}

/// Array opcodes the emulator models concretely. `ldelema` is a pointer read
/// (see [`is_pointer_read_opcode`]), handled separately.
fn is_array_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Newarr
            | Ldlen
            | Ldelem_I1
            | Ldelem_U1
            | Ldelem_I2
            | Ldelem_U2
            | Ldelem_I4
            | Ldelem_U4
            | Ldelem_I8
            | Ldelem_I
            | Ldelem_R4
            | Ldelem_R8
            | Ldelem_Ref
            | Ldelem
            | Stelem_I1
            | Stelem_I2
            | Stelem_I4
            | Stelem_I8
            | Stelem_I
            | Stelem_R4
            | Stelem_R8
            | Stelem_Ref
            | Stelem
    )
}

/// Whether `op` pushes/combines values with no side effect or control flow.
pub fn is_value_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Nop | Dup
            | Pop
            | Ldnull
            | Ldc_I4_M1
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_S
            | Ldc_I4
            | Ldc_I8
            | Ldc_R4
            | Ldc_R8
            | Ldstr
            | Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
            | Stloc_0
            | Stloc_1
            | Stloc_2
            | Stloc_3
            | Stloc
            | Stloc_S
            | Add
            | Sub
            | Mul
            | Div
            | Div_Un
            | Rem
            | Rem_Un
            | And
            | Or
            | Xor
            | Shl
            | Shr
            | Shr_Un
            | Neg
            | Not
            | Add_Ovf
            | Add_Ovf_Un
            | Sub_Ovf
            | Sub_Ovf_Un
            | Mul_Ovf
            | Mul_Ovf_Un
            | Conv_I1
            | Conv_U1
            | Conv_I2
            | Conv_U2
            | Conv_I4
            | Conv_U4
            | Conv_I8
            | Conv_U8
            | Conv_I
            | Conv_U
            | Conv_R4
            | Conv_R8
            | Conv_R_Un
            | Ceq
            | Cgt
            | Cgt_Un
            | Clt
            | Clt_Un
    )
}

fn is_branch_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Br | Br_S
            | Brtrue
            | Brtrue_S
            | Brfalse
            | Brfalse_S
            | Beq
            | Beq_S
            | Bne_Un
            | Bne_Un_S
            | Bge
            | Bge_S
            | Bge_Un
            | Bge_Un_S
            | Bgt
            | Bgt_S
            | Bgt_Un
            | Bgt_Un_S
            | Ble
            | Ble_S
            | Ble_Un
            | Ble_Un_S
            | Blt
            | Blt_S
            | Blt_Un
            | Blt_Un_S
            | Switch
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn evaluates_straight_line() {
        // return 6 * 7;
        let body = Emitter::build(|e| {
            e.ldc_i4(6);
            e.ldc_i4(7);
            e.op(OpCode::Mul);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_loop() {
        // int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;  (n = arg0)
        let body = Emitter::build(|e| {
            let sum = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let head = e.label();
            let body_l = e.label();
            e.ldc_i4(0);
            e.stloc(sum);
            e.ldc_i4(0);
            e.stloc(i);
            e.branch(OpCode::Br, head);
            e.mark(body_l);
            e.ldloc(sum);
            e.ldloc(i);
            e.op(OpCode::Add);
            e.stloc(sum);
            e.ldloc(i);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.stloc(i);
            e.mark(head);
            e.ldloc(i);
            e.ldarg(0);
            e.branch(OpCode::Blt, body_l);
            e.ldloc(sum);
            e.ret();
        });
        // sum of 0..5 = 10
        assert_eq!(eval(&body, &[Value::I32(5)]), Some(Value::I32(10)));
    }

    #[test]
    fn rejects_unknown_argument() {
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(eval(&body, &[Value::Unknown]), None);
    }

    #[test]
    fn budget_stops_infinite_loop() {
        // for (;;) {}  — never returns
        let body = Emitter::build(|e| {
            let head = e.label();
            e.mark(head);
            e.branch(OpCode::Br, head);
        });
        assert_eq!(eval_with_budget(&body, &[], 10_000), None);
    }

    #[test]
    fn evaluates_array() {
        use hao::dotnet::il::{Instruction, MethodBody};
        use OpCode::*;
        // int[] a = new int[2]; a[0] = 40; a[1] = 2; return a[0] + a[1];  == 42
        // Built by hand because hao has no `newarr` emitter helper; the type-token
        // operand is irrelevant to evaluation, so `simple` (no operand) suffices.
        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(2),
                Instruction::simple(Newarr),
                Instruction::simple(Stloc_0),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::ldc_i4(40),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::ldc_i4(2),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Add),
                Instruction::simple(Ret),
            ],
            locals: vec![TypeSig::INT32],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_initialize_array_from_field_rva() {
        // int[] a = new int[4] {10,20,30,42}; return a[3];  — the array is filled
        // from a FieldRVA blob via RuntimeHelpers.InitializeArray, as ConfuserEx
        // loads its constant buffer.
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::{RuntimeHelpersMethod, SystemType};
        use hao::prelude::*;

        let mut module = Module::new("Init", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let init_array = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        let holder = module.add_static_class("Init", "Holder").unwrap();
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
            "Data",
            FieldSig { ty: TypeSig::INT32 },
        );
        field.initial_value = Some(
            [10i32, 20, 30, 42]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        );
        let data = holder.add_field(field);

        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(4),
                Instruction::newarr(int32),
                Instruction::simple(OpCode::Dup),
                Instruction::ldtoken(data),
                Instruction::call(init_array),
                Instruction::ldc_i4(3),
                Instruction::simple(OpCode::Ldelem_I4),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_encoding_getstring() {
        // return Encoding.UTF8.GetString(new byte[]{'h','i'});  — the array comes
        // from FieldRVA, as a ConfuserEx string decrypter finalizes.
        use hao::dotnet::il::{Instruction, MethodBody, OpCode};
        use hao::prelude::well_known::{EncodingMethod, RuntimeHelpersMethod, SystemType};
        use hao::prelude::*;

        let mut module = Module::new("Enc", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
        let init_array = module
            .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
            .unwrap();
        let get_utf8 = module
            .import_well_known_method(EncodingMethod::GetUtf8)
            .unwrap();
        let get_string = module
            .import_well_known_method(EncodingMethod::GetString)
            .unwrap();
        let holder = module.add_static_class("Enc", "Holder").unwrap();
        let mut field = Field::new(
            FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
            "Data",
            FieldSig { ty: TypeSig::INT32 },
        );
        field.initial_value = Some(b"hi".to_vec());
        let data = holder.add_field(field);

        let body = MethodBody {
            instructions: vec![
                Instruction::call(get_utf8), // [Encoding]
                Instruction::ldc_i4(2),
                Instruction::newarr(byte_ty),     // [Encoding, array]
                Instruction::simple(OpCode::Dup), // [Encoding, array, array]
                Instruction::ldtoken(data),
                Instruction::call(init_array), // fills array -> [Encoding, array]
                Instruction::callvirt(get_string), // GetString(byte[]) -> [string]
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::Str("hi".into())));
    }

    #[test]
    fn static_fields_shared_across_runs() {
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::*;

        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("St", "Holder").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "S",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let tok = || Operand::Token(field.clone().into());

        // writer: S = 42;
        let writer = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(42),
                Instruction::new(OpCode::Stsfld, tok()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // reader: return S + 1;
        let reader = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldsfld, tok()),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };

        let mut statics = StaticStore::new();
        // The general (stateless) path rejects a body touching statics.
        assert_eq!(eval(&reader, &[]), None);
        // Before the writer runs, the static is unknown.
        assert_eq!(eval_with_statics(&reader, &[], &mut statics), None);
        // Run the writer, then the reader sees 42 and folds to 43.
        eval_with_statics(&writer, &[], &mut statics);
        assert_eq!(
            eval_with_statics(&reader, &[], &mut statics),
            Some(Value::I32(43))
        );
    }

    #[test]
    fn executes_in_module_static_call() {
        // caller: return Helper(10) + 2;  Helper(x) = x * 4;  => 42
        use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
        use hao::prelude::*;

        let mut module = Module::new("Calls", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Calls", "Holder").unwrap();
        let helper = holder.add_method(
            Method::public_static(
                "Helper",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldc_i4(4);
                e.op(OpCode::Mul);
                e.ret();
            })),
        );

        let caller = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(10),
                Instruction::call(helper),
                Instruction::ldc_i4(2),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        };
        // Static calls are only followed in the stateful mode.
        assert_eq!(eval(&caller, &[]), None);
        assert_eq!(
            eval_with_statics(&caller, &[], &mut StaticStore::new()),
            Some(Value::I32(42))
        );
    }

    #[test]
    fn handles_ldloca_initobj_sizeof() {
        // int x; x = default(int); _ = sizeof(int); x = 7; return x;  => 7
        // (default-init + sizeof are the ceremony a generic decrypter carries;
        //  they must not break interpretation.)
        use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;

        let mut module = Module::new("G", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let body = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
                Instruction::new(OpCode::Initobj, Operand::Token(int32.clone().into())),
                Instruction::new(OpCode::Sizeof, Operand::Token(int32.into())),
                Instruction::simple(OpCode::Pop),
                Instruction::ldc_i4(7),
                Instruction::simple(OpCode::Stloc_0),
                Instruction::simple(OpCode::Ldloc_0),
                Instruction::simple(OpCode::Ret),
            ],
            locals: vec![TypeSig::INT32],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
    }
}
