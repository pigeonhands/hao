//! Condition lowering: leaf truth values, `if` forms and short-circuit branch chains.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

use super::super::model::{Cond, IfCond, Stmt};
use super::super::typing::binop_opcodes;
use super::calls::{emit_args, emit_call, emit_recv_call};
use super::ctx::LowerCtx;
use super::stmt::emit_stmts;
use crate::type_token::TypeToken;

/// Emit the IL that pushes a leaf condition's truth value onto the stack (an
/// `i4` 0/1 for a comparison, or the raw call/local result for a truthiness
/// test). Shared by the single-condition lowering and the short-circuit chains.
pub(super) fn emit_cond_value(cond: &IfCond, ctx: &LowerCtx) -> TokenStream {
    match cond {
        IfCond::Cmp { a, op, b } => {
            let ty = ctx.scope.primitive(a).or_else(|| ctx.scope.primitive(b));
            let code = binop_opcodes(*op, ty);
            quote! { #a.load(__e); #b.load(__e); #code }
        }
        IfCond::RecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
        IfCond::Call { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
        IfCond::IsInst { x, ty } => {
            let tok = ctx.type_token(ty.as_ref());
            quote! { #x.load(__e); __e.isinst(#tok); }
        }
        IfCond::Truthy(x) => quote!(#x.load(__e);),
    }
}

/// The former single-condition `if` lowering: a leaf (optionally negated by a
/// single `!`) via `if_then`/`if_else`, with `if !cond { t }` emitting the
/// `brtrue`-skip. Kept verbatim so a plain `if`/`else` emits identical IL.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_leaf_if(
    leaf: &IfCond,
    not: bool,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let condtoks = emit_cond_value(leaf, ctx);
    let t = emit_stmts(then, rty, leave, in_loop, ctx);
    match (not, els) {
        // `if cond { t } else { e }`
        (false, Some(els)) => {
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! { #condtoks __e.if_else(|__e| { #t }, |__e| { #e }); }
        }
        (false, None) => quote! { #condtoks __e.if_then(|__e| { #t }); },
        // `if !cond { t } else { e }` ≡ `if cond { e } else { t }`.
        (true, Some(els)) => {
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! { #condtoks __e.if_else(|__e| { #e }, |__e| { #t }); }
        }
        // `if !cond { t }` — run `t` when the condition is false (brtrue skips it
        // when true/non-null), the mirror of `if_then`'s brfalse.
        (true, None) => quote! {
            #condtoks
            {
                let __skip = __e.label();
                __e.branch(::hao::dotnet::il::OpCode::Brtrue, __skip);
                #t
                __e.mark(__skip);
            }
        },
    }
}

/// A fresh label ident for a short-circuit branch chain (`__cc_<n>`); unique per
/// `if`/`while`, so nested chains in the same block never collide.
pub(super) fn cond_label(n: &mut u32) -> Ident {
    let id = format_ident!("__cc_{}", *n);
    *n += 1;
    id
}

/// Emit code that evaluates `cond` with short-circuit semantics and branches to
/// `target` when the whole condition is **false** (falling through when true).
pub(super) fn emit_branch_if_false(
    cond: &Cond,
    target: &Ident,
    ctx: &LowerCtx,
    n: &mut u32,
) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brfalse, #target); }
        }
        Cond::Not(inner) => emit_branch_if_true(inner, target, ctx, n),
        // `l && r` false ⇐ either operand false: short-circuit on the first.
        Cond::And(l, r) => {
            let a = emit_branch_if_false(l, target, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l || r` false ⇐ both false: if `l` is true, skip past `r` (fall through
        // to the true continuation); otherwise test `r`.
        Cond::Or(l, r) => {
            let keep = cond_label(n);
            let a = emit_branch_if_true(l, &keep, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! {
                let #keep = __e.label();
                #a
                #b
                __e.mark(#keep);
            }
        }
    }
}

/// The dual of [`emit_branch_if_false`]: branch to `target` when `cond` is
/// **true**, falling through when false.
fn emit_branch_if_true(cond: &Cond, target: &Ident, ctx: &LowerCtx, n: &mut u32) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brtrue, #target); }
        }
        Cond::Not(inner) => emit_branch_if_false(inner, target, ctx, n),
        // `l || r` true ⇐ either operand true: short-circuit on the first.
        Cond::Or(l, r) => {
            let a = emit_branch_if_true(l, target, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l && r` true ⇐ both true: if `l` is false, skip past `r`; else test `r`.
        Cond::And(l, r) => {
            let skip = cond_label(n);
            let a = emit_branch_if_false(l, &skip, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! {
                let #skip = __e.label();
                #a
                #b
                __e.mark(#skip);
            }
        }
    }
}

/// A composed `if` (`&&`/`||`/`!`/parentheses): evaluate the condition with
/// short-circuit branches to an `else`/skip label, then the arm bodies.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_composed_if(
    cond: &Cond,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let mut n: u32 = 0;
    let elsel = cond_label(&mut n);
    match els {
        None => {
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            let t = emit_stmts(then, rty, leave, in_loop, ctx);
            quote! {{
                let #elsel = __e.label();
                #bf
                #t
                __e.mark(#elsel);
            }}
        }
        Some(els) => {
            let endl = cond_label(&mut n);
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            let t = emit_stmts(then, rty, leave, in_loop, ctx);
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! {{
                let #elsel = __e.label();
                let #endl = __e.label();
                #bf
                #t
                __e.branch(::hao::dotnet::il::OpCode::Br, #endl);
                __e.mark(#elsel);
                #e
                __e.mark(#endl);
            }}
        }
    }
}
