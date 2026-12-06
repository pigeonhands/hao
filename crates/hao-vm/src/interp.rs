//! A bounded concrete interpreter for side-effect-free methods.
//!
//! Where [`emul`](crate::emul) abstractly interprets one straight-line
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

use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};

use crate::emul::Emulator;
use crate::value::Value;
use crate::{intrinsics, opcodes};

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
            OpCode::Newobj if intrinsics::is_memorystream_ctor(insn) => {
                intrinsics::newobj_stream(insn, &mut emu)?;
                pc + 1
            }
            OpCode::Call | OpCode::Callvirt => {
                if let Some(intr) = intrinsics::recognize(insn) {
                    intrinsics::apply(intr, &mut emu, insn, code, pc)?;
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
            opcodes::is_value(i.opcode)
                || opcodes::is_array(i.opcode)
                || opcodes::is_branch(i.opcode)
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
                || (matches!(i.opcode, OpCode::Call | OpCode::Callvirt)
                    && intrinsics::recognize(i).is_some())
                || (i.opcode == OpCode::Newobj && intrinsics::is_memorystream_ctor(i))
                || opcodes::is_pointer_read(i.opcode)
                || (allow_statics
                    && (matches!(i.opcode, OpCode::Ldsfld | OpCode::Stsfld)
                        || opcodes::is_pointer_write(i.opcode)))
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

/// The in-module method a call token targets, resolving a generic instantiation
/// (`MethodSpec`) to its definition. Type arguments are irrelevant here — the
/// decrypter dispatches on a numeric tag, not `typeof(T)`.
pub fn callee_method(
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
