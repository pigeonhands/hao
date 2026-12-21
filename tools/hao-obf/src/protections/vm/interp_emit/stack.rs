//! Operand-stack, stack-pointer and blob-read helper methods of the
//! interpreter.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::*;

use super::{add_helper, HaoVmType, Imports, VmFields, STACK_SIZE};
use crate::protections::vm::isa::OperandCipher;

/// Handles to the stack and blob-read helper methods.
pub(super) struct StackHelpers {
    pub(super) get_sp: Entry<Method>,
    pub(super) set_sp: Entry<Method>,
    pub(super) entry_of: Entry<Method>,
    pub(super) read_byte: Entry<Method>,
    pub(super) map_op: Entry<Method>,
    pub(super) read_u16: Entry<Method>,
    pub(super) read_i4: Entry<Method>,
    pub(super) push: Entry<Method>,
    pub(super) pop: Entry<Method>,
    pub(super) push_i4: Entry<Method>,
    pub(super) pop_i4: Entry<Method>,
    pub(super) read_i8: Entry<Method>,
    pub(super) push_i8: Entry<Method>,
    pub(super) push_r4: Entry<Method>,
    pub(super) push_r8: Entry<Method>,
    pub(super) pop_bool: Entry<Method>,
}

/// Emits the stack-pointer, blob-read and operand-stack helpers, in the order
/// the type declares them.
pub(super) fn emit_stack_helpers(vm: &HaoVmType, cipher: &OperandCipher) -> StackHelpers {
    let HaoVmType {
        holder,
        imports,
        fields,
    } = vm;
    let Imports {
        int,
        long_t,
        single_t,
        double_t,
        bits_to_single,
        bits_to_double,
        ..
    } = imports;
    let VmFields {
        code,
        op_map,
        entries_f,
        stack,
        sp,
        ..
    } = fields;
    // Per-build operand keys, baked as `ldc` literals into the read helpers so
    // each inverts the cipher the compiler applied (XOR is self-inverse). A zero
    // key emits no XOR, so an identity cipher reproduces the pre-cipher IL.
    let (key_u16, key_i32, key_i64) = (cipher.u16_key, cipher.i32_key, cipher.i64_key);

    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        add_helper(holder, name, ret, params, body)
    };

    let int_tok = int.clone();
    let box_int = move |e: &mut Emitter| {
        e.emit(Instruction::new(
            OpCode::Box,
            Operand::Token(int_tok.clone().into()),
        ));
    };
    let int_tok2 = int.clone();
    let unbox_int = move |e: &mut Emitter| {
        e.emit(Instruction::new(
            OpCode::Unbox_Any,
            Operand::Token(int_tok2.clone().into()),
        ));
    };

    // return Sp
    let get_sp = helper(
        "GetSp",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone()).ret();
        }),
    );
    // Sp = v
    let set_sp = helper(
        "SetSp",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldarg(0).stsfld(sp.clone()).ret();
        }),
    );
    // return Entries[id]
    let entry_of = helper(
        "EntryOf",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(entries_f.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_I4)
                .ret();
        }),
    );
    // return Code[ip]  (byte, zero-extended)
    let read_byte = helper(
        "ReadByte",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1).ret();
        }),
    );
    // return OpMap[tag]: the canonical opcode for a (permuted) tag byte.
    let map_op = helper(
        "MapOp",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(op_map.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_U1)
                .ret();
        }),
    );
    // return (Code[ip] | Code[ip+1]<<8) ^ key_u16   (the cipher's inverse)
    let read_u16 = helper(
        "ReadU16",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1);
            e.ldsfld(code.clone())
                .ldarg(0)
                .ldc_i4(1)
                .op(OpCode::Add)
                .op(OpCode::Ldelem_U1)
                .ldc_i4(8)
                .op(OpCode::Shl);
            e.op(OpCode::Or);
            if key_u16 != 0 {
                e.ldc_i4(key_u16 as i32).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // return (Code[ip] | Code[ip+1]<<8 | Code[ip+2]<<16 | Code[ip+3]<<24) ^ key_i32
    let read_i4 = helper(
        "ReadI4",
        TypeSig::INT32,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone()).ldarg(0).op(OpCode::Ldelem_U1);
            for k in 1..4i32 {
                e.ldsfld(code.clone())
                    .ldarg(0)
                    .ldc_i4(k)
                    .op(OpCode::Add)
                    .op(OpCode::Ldelem_U1)
                    .ldc_i4(8 * k)
                    .op(OpCode::Shl)
                    .op(OpCode::Or);
            }
            if key_i32 != 0 {
                e.ldc_i4(key_i32).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // Stack[Sp] = v; Sp = Sp + 1;
    let push = helper(
        "Push",
        TypeSig::VOID,
        vec![TypeSig::OBJECT],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // Sp = Sp - 1; return Stack[Sp];
    let pop = helper(
        "Pop",
        TypeSig::OBJECT,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Sub)
                .stsfld(sp.clone());
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .op(OpCode::Ldelem_Ref)
                .ret();
        }),
    );
    // Stack[Sp] = box v; Sp = Sp + 1;
    let box_int_push = box_int.clone();
    let push_i4 = helper(
        "PushI4",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(stack.clone()).ldsfld(sp.clone()).ldarg(0);
            box_int_push(e);
            e.op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // Sp = Sp - 1; return (int)Stack[Sp];
    let unbox_int_pop = unbox_int.clone();
    let pop_i4 = helper(
        "PopI4",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Sub)
                .stsfld(sp.clone());
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .op(OpCode::Ldelem_Ref);
            unbox_int_pop(e);
            e.ret();
        }),
    );

    // ── i64 support: a polymorphic (int32|int64) value model ──
    //
    // The operand stack boxes both `int` and `long`; these helpers pop their
    // operands as `object`, test the boxed runtime type with `isinst int64`, and
    // run the `int` or `long` form of the operation. One VM opcode therefore
    // serves both widths, so the compiler never has to track stack types.

    // ReadI8(ip): the little-endian int64 at Code[ip..ip+8], XORed by key_i64.
    let read_i8 = helper(
        "ReadI8",
        TypeSig::INT64,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(code.clone())
                .ldarg(0)
                .op(OpCode::Ldelem_U1)
                .op(OpCode::Conv_I8);
            for k in 1..8i32 {
                e.ldsfld(code.clone())
                    .ldarg(0)
                    .ldc_i4(k)
                    .op(OpCode::Add)
                    .op(OpCode::Ldelem_U1)
                    .op(OpCode::Conv_I8)
                    .ldc_i4(8 * k)
                    .op(OpCode::Shl)
                    .op(OpCode::Or);
            }
            if key_i64 != 0 {
                e.ldc_i8(key_i64).op(OpCode::Xor);
            }
            e.ret();
        }),
    );
    // PushI8(v): Stack[Sp] = box v; Sp = Sp + 1;
    let push_i8 = helper(
        "PushI8",
        TypeSig::VOID,
        vec![TypeSig::INT64],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .box_(long_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PushR4(bits): Stack[Sp] = box (Single)BitConverter.Int32BitsToSingle(bits); Sp++;
    let push_r4 = helper(
        "PushR4",
        TypeSig::VOID,
        vec![TypeSig::INT32],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .call(bits_to_single.clone())
                .box_(single_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PushR8(bits): Stack[Sp] = box (Double)BitConverter.Int64BitsToDouble(bits); Sp++;
    let push_r8 = helper(
        "PushR8",
        TypeSig::VOID,
        vec![TypeSig::INT64],
        Emitter::build(|e| {
            e.ldsfld(stack.clone())
                .ldsfld(sp.clone())
                .ldarg(0)
                .call(bits_to_double.clone())
                .box_(double_t.clone())
                .op(OpCode::Stelem_Ref);
            e.ldsfld(sp.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(sp.clone())
                .ret();
        }),
    );
    // PopBool(): pop a value and return 1 if "true" else 0. `brtrue`/`brfalse`
    // accept references as well as integers, so the popped value may be a boxed
    // `int`/`long`, a null reference (false), or any other non-null reference
    // (true). Unboxing a reference as `int` would throw, so references are
    // handled by a null test, never an unbox.
    let pop_bool = helper(
        "PopBool",
        TypeSig::INT32,
        vec![],
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            let is_long = e.label();
            let is_int = e.label();
            let truthy = e.label();
            let falsy = e.label();
            e.call(pop.clone()).stloc(v);
            // null reference → false.
            e.ldloc(v).branch(OpCode::Brfalse, falsy);
            e.ldloc(v)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, is_long);
            e.ldloc(v)
                .isinst(int.clone())
                .branch(OpCode::Brtrue, is_int);
            // A non-null reference that is neither a boxed int nor long is true.
            e.ldc_i4(1).ret();
            e.mark(is_int);
            e.ldloc(v)
                .unbox_any(int.clone())
                .branch(OpCode::Brtrue, truthy);
            e.ldc_i4(0).ret();
            e.mark(is_long);
            e.ldloc(v)
                .unbox_any(long_t.clone())
                .branch(OpCode::Brtrue, truthy);
            e.mark(falsy);
            e.ldc_i4(0).ret();
            e.mark(truthy);
            e.ldc_i4(1).ret();
        }),
    );

    StackHelpers {
        get_sp,
        set_sp,
        entry_of,
        read_byte,
        map_op,
        read_u16,
        read_i4,
        push,
        pop,
        push_i4,
        pop_i4,
        read_i8,
        push_i8,
        push_r4,
        push_r8,
        pop_bool,
    }
}

/// Emits `EnsureStack`, which `Run` calls on entry.
pub(super) fn emit_ensure_stack(vm: &HaoVmType) -> Entry<Method> {
    let holder = &vm.holder;
    let object = &vm.imports.object;
    let stack = &vm.fields.stack;
    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        add_helper(holder, name, ret, params, body)
    };

    // EnsureStack(): lazily allocate this thread's `[ThreadStatic]` stack. A
    // thread-static field can't be initialized by the `.cctor` (that only runs
    // for the thread that triggers it), so `Run` calls this on entry; it is a
    // no-op once the current thread's stack exists. `Sp` defaults to 0 per thread.
    let object_for_ensure = object.clone();
    let stack_for_ensure = stack.clone();
    let ensure_stack = helper(
        "EnsureStack",
        TypeSig::VOID,
        vec![],
        Emitter::build(move |e| {
            let alloc = e.label();
            e.ldsfld(stack_for_ensure.clone())
                .branch(OpCode::Brfalse, alloc);
            e.ret();
            e.mark(alloc);
            e.ldc_i4(STACK_SIZE)
                .newarr(object_for_ensure.clone())
                .stsfld(stack_for_ensure.clone())
                .ret();
        }),
    );
    ensure_stack
}
