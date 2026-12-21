//! The dispatcher: `Exec`, the fetch-decode `switch` loop over the blob, and
//! `Run`, which brackets it with the per-thread stack setup and restore.

use hao::dotnet::il::OpCode;
use hao::prelude::*;

use super::reflection::ReflectionHelpers;
use super::stack::StackHelpers;
use super::value_ops::ValueOps;
use super::{HaoVmType, MAX_LOCALS};

/// Emits `Exec` and `Run`, returning the `Run` handle the call stubs target.
pub(super) fn emit_dispatcher(
    vm: &HaoVmType,
    stack_helpers: &StackHelpers,
    value_ops: &ValueOps,
    reflection: &ReflectionHelpers,
    ensure_stack: &Entry<Method>,
) -> Entry<Method> {
    let holder = &vm.holder;
    let object = &vm.imports.object;
    let StackHelpers {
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
    } = stack_helpers;
    let ValueOps {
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
    } = value_ops;
    let ReflectionHelpers {
        invoke,
        load_field,
        load_str,
        load_sfld,
        store_sfld,
        store_field,
    } = reflection;

    // ── the dispatcher worker, Exec(int methodId, object[] args) -> object ──
    // `Run` (below) brackets this with EnsureStack + a try/finally that restores
    // `Sp`, so an exception thrown out of a virtualized method (now unwrapped,
    // see DoNotWrapExceptions) cannot leave the per-thread stack pointer raised.
    let object_for_locals = object.clone();
    let exec_body = hao::managed_body! {
        methods {
            entry_of: static entry_of.clone(),
            read_byte: static read_byte.clone(),
            map_op: static map_op.clone(),
            read_u16: static read_u16.clone(),
            read_i4: static read_i4.clone(),
            read_i8: static read_i8.clone(),
            push: static push.clone(),
            pop: static pop.clone(),
            push_i4: static push_i4.clone(),
            pop_i4: static pop_i4.clone(),
            push_i8: static push_i8.clone(),
            pop_bool: static pop_bool.clone(),
            add_op: static add_op.clone(),
            sub_op: static sub_op.clone(),
            mul_op: static mul_op.clone(),
            div_op: static div_op.clone(),
            div_un_op: static div_un_op.clone(),
            rem_op: static rem_op.clone(),
            rem_un_op: static rem_un_op.clone(),
            and_op: static and_op.clone(),
            or_op: static or_op.clone(),
            xor_op: static xor_op.clone(),
            shl_op: static shl_op.clone(),
            shr_op: static shr_op.clone(),
            shr_un_op: static shr_un_op.clone(),
            neg_op: static neg_op.clone(),
            not_op: static not_op.clone(),
            cmp_eq: static cmp_eq.clone(),
            cmp_gt: static cmp_gt.clone(),
            cmp_gt_un: static cmp_gt_un.clone(),
            cmp_lt: static cmp_lt.clone(),
            cmp_lt_un: static cmp_lt_un.clone(),
            cmp_ge: static cmp_ge.clone(),
            cmp_ge_un: static cmp_ge_un.clone(),
            cmp_le: static cmp_le.clone(),
            cmp_le_un: static cmp_le_un.clone(),
            conv_i4: static conv_i4.clone(),
            conv_i8: static conv_i8.clone(),
            conv_u4: static conv_u4.clone(),
            conv_u8: static conv_u8.clone(),
            conv_u1: static conv_u1.clone(),
            conv_u2: static conv_u2.clone(),
            conv_r4: static conv_r4.clone(),
            conv_r8: static conv_r8.clone(),
            conv_r_un: static conv_r_un.clone(),
            push_r4: static push_r4.clone(),
            push_r8: static push_r8.clone(),
            invoke: static invoke.clone(),
            load_field: static load_field.clone(),
            load_str: static load_str.clone(),
            load_sfld: static load_sfld.clone(),
            store_sfld: static store_sfld.clone(),
            store_field: static store_field.clone(),
        },
        params(method_id: i32, args: [object]),
        result: object,
        body {
            let ip: i32 = entry_of(method_id);
            let locals: [object] = raw |e| {
                e.ldc_i4(MAX_LOCALS);
                e.newarr(object_for_locals.clone());
            };
            loop {
                let raw: i32 = read_byte(ip);
                ip += 1;
                let op: i32 = map_op(raw);
                switch (op) {
                    case { }                                                    // 0  Nop
                    case { _ = pop(); }                                         // 1  Pop
                    case { let v: object = pop(); push(v); push(v); }           // 2  Dup
                    case { let z: object = raw |e| { e.ldnull(); }; push(z); }  // 3  LdNull
                    case { let v: i32 = read_i4(ip); ip += 4; push_i4(v); }     // 4  LdcI4
                    case {                                                      // 5  Ldarg
                        let n: i32 = read_u16(ip); ip += 2;
                        let a: object = args[n]; push(a);
                    }
                    case {                                                      // 6  Starg
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = pop(); args[n] = v;
                    }
                    case {                                                      // 7  Ldloc
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = locals[n]; push(v);
                    }
                    case {                                                      // 8  Stloc
                        let n: i32 = read_u16(ip); ip += 2;
                        let v: object = pop(); locals[n] = v;
                    }
                    case { add_op(); }                                          // 9  Add
                    case { sub_op(); }                                          // 10 Sub
                    case { mul_op(); }                                          // 11 Mul
                    case { div_op(); }                                          // 12 Div
                    case { div_un_op(); }                                       // 13 DivUn
                    case { rem_op(); }                                          // 14 Rem
                    case { rem_un_op(); }                                       // 15 RemUn
                    case { and_op(); }                                          // 16 And
                    case { or_op(); }                                           // 17 Or
                    case { xor_op(); }                                          // 18 Xor
                    case { shl_op(); }                                          // 19 Shl
                    case { shr_op(); }                                          // 20 Shr
                    case { shr_un_op(); }                                       // 21 ShrUn
                    case { neg_op(); }                                          // 22 Neg
                    case { not_op(); }                                          // 23 Not
                    case { let s: i32 = cmp_eq(); push_i4(s); }                 // 24 Ceq
                    case { let s: i32 = cmp_gt(); push_i4(s); }                 // 25 Cgt
                    case { let s: i32 = cmp_gt_un(); push_i4(s); }              // 26 CgtUn
                    case { let s: i32 = cmp_lt(); push_i4(s); }                 // 27 Clt
                    case { let s: i32 = cmp_lt_un(); push_i4(s); }              // 28 CltUn
                    case { ip = read_i4(ip); }                                  // 29 Br
                    case {                                                      // 30 Brtrue
                        let c: i32 = pop_bool();
                        if c { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 31 Brfalse
                        let c: i32 = pop_bool();
                        if c { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 32 Beq
                        let eq: i32 = cmp_eq();
                        if eq { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 33 BneUn
                        let eq: i32 = cmp_eq();
                        if eq { ip += 4; } else { ip = read_i4(ip); }
                    }
                    case {                                                      // 34 Bge
                        let ge: i32 = cmp_ge();
                        if ge { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 35 BgeUn
                        let ge: i32 = cmp_ge_un();
                        if ge { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 36 Bgt
                        let gt: i32 = cmp_gt();
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 37 BgtUn
                        let gt: i32 = cmp_gt_un();
                        if gt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 38 Ble
                        let le: i32 = cmp_le();
                        if le { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 39 BleUn
                        let le: i32 = cmp_le_un();
                        if le { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 40 Blt
                        let lt: i32 = cmp_lt();
                        if lt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 41 BltUn
                        let lt: i32 = cmp_lt_un();
                        if lt { ip = read_i4(ip); } else { ip += 4; }
                    }
                    case {                                                      // 42 Switch
                        let count: i32 = read_i4(ip); ip += 4;
                        let idx: i32 = pop_i4();
                        let inrange: i32 = raw |e| { idx.load(e); count.load(e); e.op(OpCode::Clt_Un); };
                        if inrange {
                            let off: i32 = idx * 4;
                            let tip: i32 = ip + off;
                            ip = read_i4(tip);
                        } else {
                            let skip: i32 = count * 4;
                            ip += skip;
                        }
                    }
                    case {                                                      // 43 Ret
                        let r: object = pop();
                        return r;
                    }
                    case {                                                      // 44 Call
                        let m: i32 = read_u16(ip); ip += 2;
                        let ac: i32 = read_byte(ip); ip += 1;
                        let fl: i32 = read_byte(ip); ip += 1;
                        invoke(m, ac, fl);
                    }
                    case {                                                      // 45 Ldfld
                        let n: i32 = read_u16(ip); ip += 2;
                        load_field(n);
                    }
                    case {                                                      // 46 Ldstr
                        let n: i32 = read_u16(ip); ip += 2;
                        load_str(n);
                    }
                    case {                                                      // 47 Ldsfld
                        let n: i32 = read_u16(ip); ip += 2;
                        load_sfld(n);
                    }
                    case {                                                      // 48 Stsfld
                        let n: i32 = read_u16(ip); ip += 2;
                        store_sfld(n);
                    }
                    case {                                                      // 49 LdcI8
                        let v: i64 = read_i8(ip); ip += 8; push_i8(v);
                    }
                    case { conv_i4(); }                                         // 50 ConvI4
                    case { conv_i8(); }                                         // 51 ConvI8
                    case { conv_u4(); }                                         // 52 ConvU4
                    case { conv_u8(); }                                         // 53 ConvU8
                    case { conv_u1(); }                                         // 54 ConvU1
                    case { conv_u2(); }                                         // 55 ConvU2
                    case {                                                      // 56 Stfld
                        let n: i32 = read_u16(ip); ip += 2;
                        store_field(n);
                    }
                    case {                                                      // 57 LdcR4
                        let bits: i32 = read_i4(ip); ip += 4; push_r4(bits);
                    }
                    case {                                                      // 58 LdcR8
                        let bits: i64 = read_i8(ip); ip += 8; push_r8(bits);
                    }
                    case { conv_r4(); }                                         // 59 ConvR4
                    case { conv_r8(); }                                         // 60 ConvR8
                    case { conv_r_un(); }                                       // 61 ConvRUn
                    default { }                                                 // unreachable (supported gate)
                }
            }
        },
    };
    let run_sig = || {
        MethodSig::new_static(
            TypeSig::OBJECT,
            vec![TypeSig::INT32, TypeSig::sz_array(TypeSig::OBJECT)],
        )
    };
    let exec = holder.add_method(Method::public_static("Exec", run_sig()).with_body(exec_body));

    // Run(methodId, args): ensure this thread's stack, remember `Sp`, run the
    // dispatcher, and restore `Sp` in a finally so that an exception thrown out
    // of a virtualized method does not leak the per-thread stack pointer (which
    // would corrupt every later Run on the thread). On the normal path the
    // finally simply resets `Sp` to where this frame started.
    let run_body = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::OBJECT);
        let base = e.declare_local(TypeSig::INT32);
        e.call(ensure_stack.clone());
        e.call(get_sp.clone()).stloc(base);
        let try_start = e.label();
        let finally_start = e.label();
        let end = e.label();
        e.mark(try_start);
        e.ldarg(0)
            .ldarg(1)
            .call(exec.clone())
            .stloc(result)
            .branch(OpCode::Leave, end);
        e.mark(finally_start);
        e.ldloc(base).call(set_sp.clone()).op(OpCode::Endfinally);
        e.mark(end);
        e.ldloc(result).ret();
        e.exception_handler(None, try_start, finally_start, finally_start, end);
    });
    holder.add_method(Method::public_static("Run", run_sig()).with_body(run_body))
}
