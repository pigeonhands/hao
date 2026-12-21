//! Operand-stack and blob-read helper methods of the interpreter.
//!
//! The operand stack is an `object[]` local of the dispatcher and its pointer an
//! `int` one: every helper that touches them takes the pair as `(object[] stack,
//! ref int sp)` — its first two parameters, except in the `Push*` family, whose
//! value comes first so that a call follows straight after computing it.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

use super::{add_helper, HaoVmType, Imports, VmFields};
use crate::protections::vm::isa::OperandCipher;

/// Handles to the stack and blob-read helper methods.
pub(super) struct StackHelpers {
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

/// The parameter list of a helper that works on the operand stack: the stack
/// and its pointer, then `rest`.
pub(super) fn stack_params(rest: Vec<TypeSig>) -> Vec<TypeSig> {
    let mut params = vec![
        TypeSig::sz_array(TypeSig::OBJECT),
        TypeSig::ByRef(Box::new(TypeSig::INT32)),
    ];
    params.extend(rest);
    params
}

/// Pops an `object` through `pop` in a helper with [`stack_params`].
pub(super) fn pop_object<'e>(e: &'e mut Emitter, pop: &Entry<Method>) -> &'e mut Emitter {
    e.ldarg(0).ldarg(1).call(pop.clone())
}

/// Pushes the `object` on the evaluation stack through `push` in a helper with
/// [`stack_params`].
pub(super) fn push_object<'e>(e: &'e mut Emitter, push: &Entry<Method>) -> &'e mut Emitter {
    e.ldarg(0).ldarg(1).call(push.clone())
}

/// A `Push*(value, object[] stack, ref int sp)` body: `stack[sp] = value; sp++`,
/// where `load_boxed` loads the value as an `object`.
fn push_body(load_boxed: impl FnOnce(&mut Emitter)) -> MethodBody {
    Emitter::build(|e| {
        e.ldarg(1).ldarg(2).op(OpCode::Ldind_I4);
        load_boxed(e);
        e.op(OpCode::Stelem_Ref);
        e.ldarg(2)
            .ldarg(2)
            .op(OpCode::Ldind_I4)
            .ldc_i4(1)
            .op(OpCode::Add)
            .op(OpCode::Stind_I4)
            .ret();
    })
}

/// A `Pop*(object[] stack, ref int sp)` body: `sp--; return stack[sp]`, passing
/// the popped `object` through `convert`.
fn pop_body(convert: impl FnOnce(&mut Emitter)) -> MethodBody {
    Emitter::build(|e| {
        e.ldarg(1)
            .ldarg(1)
            .op(OpCode::Ldind_I4)
            .ldc_i4(1)
            .op(OpCode::Sub)
            .op(OpCode::Stind_I4);
        e.ldarg(0)
            .ldarg(1)
            .op(OpCode::Ldind_I4)
            .op(OpCode::Ldelem_Ref);
        convert(e);
        e.ret();
    })
}

/// Emits the blob-read and operand-stack helpers, in the order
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
        ..
    } = fields;
    // Per-build operand keys, baked as `ldc` literals into the read helpers so
    // each inverts the cipher the compiler applied (XOR is self-inverse). A zero
    // key emits no XOR, so an identity cipher reproduces the pre-cipher IL.
    let (key_u16, key_i32, key_i64) = (cipher.u16_key, cipher.i32_key, cipher.i64_key);

    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        add_helper(holder, name, ret, params, body)
    };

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
    let push_params = |value: TypeSig| {
        let mut params = vec![value];
        params.extend(stack_params(vec![]));
        params
    };
    let push = helper(
        "Push",
        TypeSig::VOID,
        push_params(TypeSig::OBJECT),
        push_body(|e| {
            e.ldarg(0);
        }),
    );
    let pop = helper(
        "Pop",
        TypeSig::OBJECT,
        stack_params(vec![]),
        pop_body(|_| {}),
    );
    let push_i4 = helper(
        "PushI4",
        TypeSig::VOID,
        push_params(TypeSig::INT32),
        push_body(|e| {
            e.ldarg(0).box_(int.clone());
        }),
    );
    let pop_i4 = helper(
        "PopI4",
        TypeSig::INT32,
        stack_params(vec![]),
        pop_body(|e| {
            e.unbox_any(int.clone());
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
    let push_i8 = helper(
        "PushI8",
        TypeSig::VOID,
        push_params(TypeSig::INT64),
        push_body(|e| {
            e.ldarg(0).box_(long_t.clone());
        }),
    );
    // The float pushes take the literal's raw bits.
    let push_r4 = helper(
        "PushR4",
        TypeSig::VOID,
        push_params(TypeSig::INT32),
        push_body(|e| {
            e.ldarg(0)
                .call(bits_to_single.clone())
                .box_(single_t.clone());
        }),
    );
    let push_r8 = helper(
        "PushR8",
        TypeSig::VOID,
        push_params(TypeSig::INT64),
        push_body(|e| {
            e.ldarg(0)
                .call(bits_to_double.clone())
                .box_(double_t.clone());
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
        stack_params(vec![]),
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            let is_long = e.label();
            let is_int = e.label();
            let truthy = e.label();
            let falsy = e.label();
            pop_object(e, &pop);
            e.stloc(v);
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
