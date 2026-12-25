//! Statement lowering: blocks, `let`s, assignments, loops, returns and the other statement forms.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

use super::super::model::{Cond, Stmt, Target};
use super::super::typing::push_operand;
use super::bind::emit_bind;
use super::calls::emit_construct;
use super::cond::{
    cond_label, emit_branch_if_false, emit_composed_if, emit_cond_value, emit_leaf_if,
};
use super::ctx::LowerCtx;
use super::exceptions::{emit_throw, emit_try};
use super::flow::Flow;
use crate::type_token::{Primitive, TypeToken};

/// Declares the local a `let` binds. Emitted right before the store of its
/// value, after the right-hand side, so `let x = x + 1;` reads the shadowed `x`
/// (declaring only reserves a slot; it emits no IL).
pub(super) fn declare_local(dst: &Ident, ty: &TypeToken, ctx: &LowerCtx) -> TokenStream {
    let sig = ctx.type_sig(ty);
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
    }
}

/// Lower one block: a nested scope whose `let`s become visible to the
/// statements after them. `flow` says where the block sits: whether a
/// `return` branches or leaves, and whether a loop's `__continue`/`__break`
/// labels are in reach.
pub(super) fn emit_stmts(stmts: &[Stmt], flow: Flow, ctx: &LowerCtx) -> TokenStream {
    ctx.scope.nested(|| {
        let mut out = TokenStream::new();
        for s in stmts {
            out.extend(emit_stmt(s, flow, ctx));
            // Declared after its right-hand side is lowered, so the RHS still
            // sees a shadowed outer local of the same name.
            if let Some((dst, ty)) = s.declared_local() {
                ctx.scope.declare(dst, ty);
            }
        }
        out
    })
}

fn emit_stmt(s: &Stmt, flow: Flow, ctx: &LowerCtx) -> TokenStream {
    match s {
        Stmt::Bind { target, rhs } => emit_bind(s, target, rhs, ctx),
        Stmt::InitArray {
            arr,
            type_name,
            field,
        } => {
            let push = push_operand(arr, None);
            let token = ctx.static_field_token(type_name, field);
            ctx.needs_module(type_name.span());
            ctx.needs.borrow_mut().init_array = true;
            quote! {
                #push
                __e.ldtoken(#token);
                __e.call(__init_array.clone());
            }
        }
        Stmt::Construct { dst, ty, value } => emit_construct(s, dst, ty, value, ctx),
        Stmt::Return(value, span) => {
            let store = value
                .as_ref()
                .map(|rhs| emit_bind(s, &Target::Result(*span), rhs, ctx));
            let jump = flow.return_opcode(*span, ctx).map(|opcode| {
                // A `return` reaches the epilogue: `il_emit!` emits one only then.
                ctx.uses_return();
                quote! { __e.branch(#opcode, __done); }
            });
            quote! { #store #jump }
        }
        Stmt::Continue(span) => match flow.loop_opcode("continue", *span, ctx) {
            Some(opcode) => quote! { __e.branch(#opcode, __continue); },
            None => TokenStream::new(),
        },
        Stmt::Break(span) => match flow.loop_opcode("break", *span, ctx) {
            Some(opcode) => quote! { __e.branch(#opcode, __break); },
            None => TokenStream::new(),
        },
        Stmt::Throw { value, span } => emit_throw(value, *span, flow, ctx),
        Stmt::Try(statement) => emit_try(statement, flow, ctx),
        Stmt::For { x, ty, arr, body } => {
            let xdecl = ctx.type_sig(ty);
            let b = ctx.scope.nested(|| {
                ctx.scope.declare(x, ty.clone());
                emit_stmts(body, flow.loop_body(), ctx)
            });
            quote! {{
                let __continue = __e.label();
                let __top = __e.label();
                let __break = __e.label();
                let __idx = ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
                __e.ldc_i4(0);
                __idx.store(__e);
                let #x: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #xdecl);
                __e.mark(__top);
                __idx.load(__e);
                #arr.load(__e);
                __e.op(::hao::dotnet::il::OpCode::Ldlen)
                    .op(::hao::dotnet::il::OpCode::Conv_I4)
                    .op(::hao::dotnet::il::OpCode::Clt);
                __e.branch(::hao::dotnet::il::OpCode::Brfalse, __break);
                #arr.load(__e);
                __idx.load(__e);
                #arr.load_elem(__e);
                #x.store(__e);
                #b
                __e.mark(__continue);
                __idx.load(__e);
                __e.ldc_i4(1).op(::hao::dotnet::il::OpCode::Add);
                __idx.store(__e);
                __e.branch(::hao::dotnet::il::OpCode::Br, __top);
                __e.mark(__break);
            }}
        }
        Stmt::Loop { body } => {
            let b = emit_stmts(body, flow.loop_body(), ctx);
            quote! {{
                let __continue = __e.label();
                let __break = __e.label();
                __e.mark(__continue);
                #b
                __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                __e.mark(__break);
            }}
        }
        Stmt::While { cond, body } => {
            let b = emit_stmts(body, flow.loop_body(), ctx);
            match cond {
                // A single leaf is the loop test itself: `cond; brfalse end`.
                Cond::Leaf(leaf) => {
                    let condtoks = emit_cond_value(leaf, ctx);
                    quote! {{
                        let __continue = __e.label();
                        let __break = __e.label();
                        __e.mark(__continue);
                        #condtoks
                        __e.branch(::hao::dotnet::il::OpCode::Brfalse, __break);
                        #b
                        __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                        __e.mark(__break);
                    }}
                }
                // A composed condition short-circuits to the loop exit when false.
                Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
                    let mut n: u32 = 0;
                    let end = cond_label(&mut n);
                    let bf = emit_branch_if_false(cond, &end, ctx, &mut n);
                    quote! {{
                        let __continue = __e.label();
                        let #end = __e.label();
                        let __break = #end;
                        __e.mark(__continue);
                        #bf
                        #b
                        __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                        __e.mark(#end);
                    }}
                }
            }
        }
        Stmt::Switch {
            idx,
            cases,
            default,
        } => {
            let push = push_operand(idx, Some(Primitive::I32));
            let labels = cases.iter().map(|_| quote!(__e.label()));
            let dflt = emit_stmts(default, flow, ctx);
            let arms: Vec<TokenStream> = cases
                .iter()
                .enumerate()
                .map(|(i, case)| {
                    let body = emit_stmts(case, flow, ctx);
                    quote! {
                        __e.mark(__cases[#i]);
                        { #body }
                        __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                    }
                })
                .collect();
            quote! {{
                let __end = __e.label();
                let __cases: ::std::vec::Vec<::hao::dotnet::il::EmitLabel> =
                    ::std::vec![ #(#labels),* ];
                #push
                __e.switch(__cases.clone());
                { #dflt }
                __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                #(#arms)*
                __e.mark(__end);
            }}
        }
        // A bare leaf (or a negated leaf) pushes its value for
        // `if_then`/`if_else` (or the `brtrue`-skip for `!`); `&&`/`||` build
        // a short-circuit branch chain instead.
        Stmt::If { cond, then, els } => match cond {
            Cond::Leaf(leaf) => emit_leaf_if(leaf, false, then, els, flow, ctx),
            Cond::Not(inner) if matches!(**inner, Cond::Leaf(_)) => {
                let Cond::Leaf(leaf) = &**inner else {
                    unreachable!()
                };
                emit_leaf_if(leaf, true, then, els, flow, ctx)
            }
            Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
                emit_composed_if(cond, then, els, flow, ctx)
            }
        },
        Stmt::Raw {
            binding,
            result_binding,
            body,
        } => match result_binding {
            Some(r) => quote! {
                {
                    let #r: ::hao::dotnet::il::ManagedLocal = __result;
                    let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e;
                    #body
                }
            },
            None => quote! {
                { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
            },
        },
    }
}
