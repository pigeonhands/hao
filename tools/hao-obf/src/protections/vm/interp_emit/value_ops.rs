//! The polymorphic value helpers: arithmetic, bitwise, comparison and
//! conversion methods that dispatch on each boxed operand's runtime type.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

use super::stack::{pop_object, push_object, stack_params, StackHelpers};
use super::{add_helper, HaoVmType, Imports};

/// Handles to the value-operation helper methods, one per VM opcode family.
pub(super) struct ValueOps {
    pub(super) add_op: Entry<Method>,
    pub(super) sub_op: Entry<Method>,
    pub(super) mul_op: Entry<Method>,
    pub(super) div_op: Entry<Method>,
    pub(super) div_un_op: Entry<Method>,
    pub(super) rem_op: Entry<Method>,
    pub(super) rem_un_op: Entry<Method>,
    pub(super) and_op: Entry<Method>,
    pub(super) or_op: Entry<Method>,
    pub(super) xor_op: Entry<Method>,
    pub(super) shl_op: Entry<Method>,
    pub(super) shr_op: Entry<Method>,
    pub(super) shr_un_op: Entry<Method>,
    pub(super) neg_op: Entry<Method>,
    pub(super) not_op: Entry<Method>,
    pub(super) cmp_eq: Entry<Method>,
    pub(super) cmp_gt: Entry<Method>,
    pub(super) cmp_gt_un: Entry<Method>,
    pub(super) cmp_lt: Entry<Method>,
    pub(super) cmp_lt_un: Entry<Method>,
    pub(super) cmp_ge: Entry<Method>,
    pub(super) cmp_ge_un: Entry<Method>,
    pub(super) cmp_le: Entry<Method>,
    pub(super) cmp_le_un: Entry<Method>,
    pub(super) conv_i4: Entry<Method>,
    pub(super) conv_i8: Entry<Method>,
    pub(super) conv_u4: Entry<Method>,
    pub(super) conv_u8: Entry<Method>,
    pub(super) conv_u1: Entry<Method>,
    pub(super) conv_u2: Entry<Method>,
    pub(super) conv_r4: Entry<Method>,
    pub(super) conv_r8: Entry<Method>,
    pub(super) conv_r_un: Entry<Method>,
}

/// Emits the arithmetic, bitwise, comparison and conversion helpers.
pub(super) fn emit_value_ops(vm: &HaoVmType, stack_helpers: &StackHelpers) -> ValueOps {
    let holder = &vm.holder;
    let Imports {
        int,
        long_t,
        single_t,
        double_t,
        ..
    } = &vm.imports;
    let StackHelpers { push, pop, .. } = stack_helpers;
    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        add_helper(holder, name, ret, params, body)
    };

    // Builders for the polymorphic value helpers. Each pops its operand(s) as
    // `object`, tests the boxed runtime type, and runs the int / long / double /
    // single form, so one VM opcode serves every width and the compiler never
    // tracks stack types. Bitwise/shift ops (`bin_body`, `un_body`) are
    // integer-only (2-way); arithmetic/compare/convert also handle floats.

    // A 2-way (int/long) binary helper for the integer-only opcodes (bitwise,
    // shifts, unsigned div/rem). For a shift the count stays `int32` on the long
    // path.
    let bin_body = |op: OpCode, shift: bool| -> MethodBody {
        let (int, long_t, push, pop) = (int.clone(), long_t.clone(), push.clone(), pop.clone());
        Emitter::build(move |e| {
            let a = e.declare_local(TypeSig::OBJECT);
            let b = e.declare_local(TypeSig::OBJECT);
            let long_path = e.label();
            let done = e.label();
            pop_object(e, &pop).stloc(b);
            pop_object(e, &pop).stloc(a);
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_path);
            e.ldloc(a).unbox_any(int.clone());
            e.ldloc(b).unbox_any(int.clone());
            e.op(op).box_(int.clone());
            push_object(e, &push);
            e.branch(OpCode::Br, done);
            e.mark(long_path);
            e.ldloc(a).unbox_any(long_t.clone());
            e.ldloc(b)
                .unbox_any(if shift { int.clone() } else { long_t.clone() });
            e.op(op).box_(long_t.clone());
            push_object(e, &push);
            e.mark(done);
            e.ret();
        })
    };
    // A 2-way (int/long) unary helper — used for `not` (floats never reach it).
    let un_body = |op: OpCode| -> MethodBody {
        let (int, long_t, push, pop) = (int.clone(), long_t.clone(), push.clone(), pop.clone());
        Emitter::build(move |e| {
            let a = e.declare_local(TypeSig::OBJECT);
            let long_path = e.label();
            let done = e.label();
            pop_object(e, &pop).stloc(a);
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_path);
            e.ldloc(a).unbox_any(int.clone()).op(op).box_(int.clone());
            push_object(e, &push);
            e.branch(OpCode::Br, done);
            e.mark(long_path);
            e.ldloc(a)
                .unbox_any(long_t.clone())
                .op(op)
                .box_(long_t.clone());
            push_object(e, &push);
            e.mark(done);
            e.ret();
        })
    };

    // 4-way dispatch on operand `a`'s boxed type (long / double / single / int),
    // emitting `path(e, kind)` for whichever matches and re-joining at `done`.
    // `path` emits the body for that element type (it must not itself branch to
    // `done`).
    #[derive(Clone, Copy)]
    enum Kind {
        Int,
        Long,
        Double,
        Single,
    }
    /// Emits the per-element-type body for one [`Kind`] arm of a `four_way`.
    type KindPath = Box<dyn FnMut(&mut Emitter, Kind)>;
    let four_way = {
        let (long_t, double_t, single_t) = (long_t.clone(), double_t.clone(), single_t.clone());
        move |e: &mut Emitter, a: u16, mut path: KindPath| {
            let long_p = e.label();
            let double_p = e.label();
            let single_p = e.label();
            let done = e.label();
            e.ldloc(a)
                .isinst(long_t.clone())
                .branch(OpCode::Brtrue, long_p);
            e.ldloc(a)
                .isinst(double_t.clone())
                .branch(OpCode::Brtrue, double_p);
            e.ldloc(a)
                .isinst(single_t.clone())
                .branch(OpCode::Brtrue, single_p);
            path(e, Kind::Int);
            e.branch(OpCode::Br, done);
            e.mark(long_p);
            path(e, Kind::Long);
            e.branch(OpCode::Br, done);
            e.mark(double_p);
            path(e, Kind::Double);
            e.branch(OpCode::Br, done);
            e.mark(single_p);
            path(e, Kind::Single);
            e.mark(done);
        }
    };
    let type_of = {
        let (int, long_t, double_t, single_t) = (
            int.clone(),
            long_t.clone(),
            double_t.clone(),
            single_t.clone(),
        );
        move |kind: Kind| match kind {
            Kind::Int => int.clone(),
            Kind::Long => long_t.clone(),
            Kind::Double => double_t.clone(),
            Kind::Single => single_t.clone(),
        }
    };

    // Arithmetic (`add`/`sub`/`mul`/`div`/`rem`): 4-way, same CIL op per path
    // (float div is IEEE; float rem is `fmod`). Result boxed as the operand type.
    let arith_body = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move |op: OpCode| -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                pop_object(e, &pop).stloc(b);
                pop_object(e, &pop).stloc(a);
                let (push, type_of) = (push.clone(), type_of.clone());
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        e.ldloc(a).unbox_any(t.clone());
                        e.ldloc(b).unbox_any(t.clone());
                        e.op(op).box_(t);
                        push_object(e, &push);
                    }),
                );
                e.ret();
            })
        }
    };
    // Negation: 4-way unary arithmetic.
    let neg_body = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move || -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                pop_object(e, &pop).stloc(a);
                let (push, type_of) = (push.clone(), type_of.clone());
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        e.ldloc(a).unbox_any(t.clone()).op(OpCode::Neg).box_(t);
                        push_object(e, &push);
                    }),
                );
                e.ret();
            })
        }
    };
    // A compare returning 0/1, applying `op` directly per type (the CIL compare
    // opcodes carry correct int/long/float semantics themselves). Used for
    // ceq/cgt/clt and their `.un` forms — which need no negation. Unlike the
    // numeric 4-way helpers this also has a reference path: `ceq`/`cgt.un`/
    // `clt.un` compare two object references (or null) directly, so
    // `x == null`, `x != null` and reference equality work. The operand `a` is
    // tested for each boxed numeric type in turn; anything else (a reference or
    // null) takes the reference path, which never unboxes.
    let cmp_body = {
        let (pop, int, long_t, double_t, single_t) = (
            pop.clone(),
            int.clone(),
            long_t.clone(),
            double_t.clone(),
            single_t.clone(),
        );
        move |op: OpCode| -> MethodBody {
            let (pop, int, long_t, double_t, single_t) = (
                pop.clone(),
                int.clone(),
                long_t.clone(),
                double_t.clone(),
                single_t.clone(),
            );
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                let r = e.declare_local(TypeSig::INT32);
                pop_object(e, &pop).stloc(b);
                pop_object(e, &pop).stloc(a);
                let int_p = e.label();
                let long_p = e.label();
                let double_p = e.label();
                let single_p = e.label();
                let done = e.label();
                let cmp = |e: &mut Emitter, t: &TypeDefOrRef| {
                    e.ldloc(a).unbox_any(t.clone());
                    e.ldloc(b).unbox_any(t.clone());
                    e.op(op).stloc(r);
                };
                e.ldloc(a)
                    .isinst(long_t.clone())
                    .branch(OpCode::Brtrue, long_p);
                e.ldloc(a)
                    .isinst(double_t.clone())
                    .branch(OpCode::Brtrue, double_p);
                e.ldloc(a)
                    .isinst(single_t.clone())
                    .branch(OpCode::Brtrue, single_p);
                e.ldloc(a).isinst(int.clone()).branch(OpCode::Brtrue, int_p);
                // Reference / null operands: compare the references directly.
                e.ldloc(a).ldloc(b).op(op).stloc(r);
                e.branch(OpCode::Br, done);
                e.mark(int_p);
                cmp(e, &int);
                e.branch(OpCode::Br, done);
                e.mark(long_p);
                cmp(e, &long_t);
                e.branch(OpCode::Br, done);
                e.mark(double_p);
                cmp(e, &double_t);
                e.branch(OpCode::Br, done);
                e.mark(single_p);
                cmp(e, &single_t);
                e.mark(done);
                e.ldloc(r).ret();
            })
        }
    };
    // A negated compare for `bge`/`ble` (and their `.un` forms), which have no
    // direct CIL opcode. These fork by element kind: integers negate the
    // signedness-matched `int_op`, floats negate `float_op` (the opposite
    // un-ness — ordered `bge` is `!(a <un b)`, unordered `bge.un` is `!(a < b)`).
    let cmp_neg = {
        let (pop, four_way, type_of) = (pop.clone(), four_way.clone(), type_of.clone());
        move |int_op: OpCode, float_op: OpCode| -> MethodBody {
            let (pop, four_way, type_of) = (pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let a = e.declare_local(TypeSig::OBJECT);
                let b = e.declare_local(TypeSig::OBJECT);
                let r = e.declare_local(TypeSig::INT32);
                pop_object(e, &pop).stloc(b);
                pop_object(e, &pop).stloc(a);
                let type_of = type_of.clone();
                four_way(
                    e,
                    a,
                    Box::new(move |e, kind| {
                        let t = type_of(kind);
                        let op = match kind {
                            Kind::Double | Kind::Single => float_op,
                            _ => int_op,
                        };
                        e.ldloc(a).unbox_any(t.clone());
                        e.ldloc(b).unbox_any(t.clone());
                        // r = !(a op b)  ==  (a op b) == 0
                        e.op(op).ldc_i4(0).op(OpCode::Ceq).stloc(r);
                    }),
                );
                e.ldloc(r).ret();
            })
        }
    };
    // Conversion to a target type: pop one value, dispatch on its source type,
    // apply the CIL conversion opcode (polymorphic over the stack type), box the
    // declared target. Covers int/long targets and the float targets r4/r8.
    let conv_to = {
        let (push, pop, four_way, type_of) =
            (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
        move |conv_op: OpCode, target: TypeDefOrRef| -> MethodBody {
            let (push, pop, four_way, type_of) =
                (push.clone(), pop.clone(), four_way.clone(), type_of.clone());
            Emitter::build(move |e| {
                let v = e.declare_local(TypeSig::OBJECT);
                pop_object(e, &pop).stloc(v);
                let (push, type_of, target) = (push.clone(), type_of.clone(), target.clone());
                four_way(
                    e,
                    v,
                    Box::new(move |e, kind| {
                        e.ldloc(v)
                            .unbox_any(type_of(kind))
                            .op(conv_op)
                            .box_(target.clone());
                        push_object(e, &push);
                    }),
                );
                e.ret();
            })
        }
    };

    let add_op = helper(
        "AddOp",
        TypeSig::VOID,
        stack_params(vec![]),
        arith_body(OpCode::Add),
    );
    let sub_op = helper(
        "SubOp",
        TypeSig::VOID,
        stack_params(vec![]),
        arith_body(OpCode::Sub),
    );
    let mul_op = helper(
        "MulOp",
        TypeSig::VOID,
        stack_params(vec![]),
        arith_body(OpCode::Mul),
    );
    let div_op = helper(
        "DivOp",
        TypeSig::VOID,
        stack_params(vec![]),
        arith_body(OpCode::Div),
    );
    let div_un_op = helper(
        "DivUnOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Div_Un, false),
    );
    let rem_op = helper(
        "RemOp",
        TypeSig::VOID,
        stack_params(vec![]),
        arith_body(OpCode::Rem),
    );
    let rem_un_op = helper(
        "RemUnOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Rem_Un, false),
    );
    let and_op = helper(
        "AndOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::And, false),
    );
    let or_op = helper(
        "OrOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Or, false),
    );
    let xor_op = helper(
        "XorOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Xor, false),
    );
    let shl_op = helper(
        "ShlOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Shl, true),
    );
    let shr_op = helper(
        "ShrOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Shr, true),
    );
    let shr_un_op = helper(
        "ShrUnOp",
        TypeSig::VOID,
        stack_params(vec![]),
        bin_body(OpCode::Shr_Un, true),
    );
    let neg_op = helper("NegOp", TypeSig::VOID, stack_params(vec![]), neg_body());
    let not_op = helper(
        "NotOp",
        TypeSig::VOID,
        stack_params(vec![]),
        un_body(OpCode::Not),
    );
    let cmp_eq = helper(
        "CmpEq",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_body(OpCode::Ceq),
    );
    let cmp_gt = helper(
        "CmpGt",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_body(OpCode::Cgt),
    );
    let cmp_gt_un = helper(
        "CmpGtUn",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_body(OpCode::Cgt_Un),
    );
    let cmp_lt = helper(
        "CmpLt",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_body(OpCode::Clt),
    );
    let cmp_lt_un = helper(
        "CmpLtUn",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_body(OpCode::Clt_Un),
    );
    // bge = !(a <un b)[float] / !(a < b)[int];  bge.un = !(a < b)[float] / !(a <un b)[int].
    let cmp_ge = helper(
        "CmpGe",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_neg(OpCode::Clt, OpCode::Clt_Un),
    );
    let cmp_ge_un = helper(
        "CmpGeUn",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_neg(OpCode::Clt_Un, OpCode::Clt),
    );
    let cmp_le = helper(
        "CmpLe",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_neg(OpCode::Cgt, OpCode::Cgt_Un),
    );
    let cmp_le_un = helper(
        "CmpLeUn",
        TypeSig::INT32,
        stack_params(vec![]),
        cmp_neg(OpCode::Cgt_Un, OpCode::Cgt),
    );
    let conv_i4 = helper(
        "ConvI4",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_I4, int.clone()),
    );
    let conv_i8 = helper(
        "ConvI8",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_I8, long_t.clone()),
    );
    let conv_u4 = helper(
        "ConvU4",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_U4, int.clone()),
    );
    let conv_u8 = helper(
        "ConvU8",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_U8, long_t.clone()),
    );
    let conv_u1 = helper(
        "ConvU1",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_U1, int.clone()),
    );
    let conv_u2 = helper(
        "ConvU2",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_U2, int.clone()),
    );
    let conv_r4 = helper(
        "ConvR4",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_R4, single_t.clone()),
    );
    let conv_r8 = helper(
        "ConvR8",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_R8, double_t.clone()),
    );
    let conv_r_un = helper(
        "ConvRUn",
        TypeSig::VOID,
        stack_params(vec![]),
        conv_to(OpCode::Conv_R_Un, double_t.clone()),
    );

    ValueOps {
        add_op,
        sub_op,
        mul_op,
        div_op,
        div_un_op,
        rem_op,
        rem_un_op,
        and_op,
        or_op,
        xor_op,
        shl_op,
        shr_op,
        shr_un_op,
        neg_op,
        not_op,
        cmp_eq,
        cmp_gt,
        cmp_gt_un,
        cmp_lt,
        cmp_lt_un,
        cmp_ge,
        cmp_ge_un,
        cmp_le,
        cmp_le_un,
        conv_i4,
        conv_i8,
        conv_u4,
        conv_u8,
        conv_u1,
        conv_u2,
        conv_r4,
        conv_r8,
        conv_r_un,
    }
}
