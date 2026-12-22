//! Lowering of `try` / `catch` / `finally` / `fault` and `throw`.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::Ident;

use super::super::model::{CatchClause, Cleanup, Stmt, TryStmt};
use super::ctx::LowerCtx;
use super::flow::Flow;
use super::stmt::emit_stmts;

/// `throw x;` loads the local and throws it; `throw;` rethrows the exception
/// the enclosing `catch` block is handling.
pub(super) fn emit_throw(
    value: &Option<Ident>,
    span: Span,
    flow: Flow,
    ctx: &LowerCtx,
) -> TokenStream {
    match value {
        Some(exception) => quote! { #exception.load(__e); __e.throw(); },
        None => {
            if !flow.in_catch() {
                ctx.error(span, "`throw;` is only valid inside a `catch` block");
            }
            quote! { __e.op(::hao::dotnet::il::OpCode::Rethrow); }
        }
    }
}

/// A `try` statement: the `try` block with its `catch` clauses as one region,
/// wrapped in the `finally`/`fault` region when there is one.
pub(super) fn emit_try(statement: &TryStmt, flow: Flow, ctx: &LowerCtx) -> TokenStream {
    let guarded = if statement.catches.is_empty() {
        emit_stmts(&statement.body, flow.try_block(), ctx)
    } else {
        emit_try_catch(&statement.body, &statement.catches, flow, ctx)
    };
    match &statement.cleanup {
        None => guarded,
        Some(Cleanup::Finally(block)) => {
            let cleanup = emit_stmts(block, flow.cleanup_block(), ctx);
            quote! { __e.try_finally(|__e| { #guarded }, |__e| { #cleanup }); }
        }
        Some(Cleanup::Fault(block)) => {
            let cleanup = emit_stmts(block, flow.cleanup_block(), ctx);
            quote! { __e.try_fault(|__e| { #guarded }, |__e| { #cleanup }); }
        }
    }
}

/// `try { body } catch (T) |ex| { .. } ..`: every clause protects the same
/// `try` block, and both the block and the handlers continue after the last
/// handler.
fn emit_try_catch(
    body: &[Stmt],
    catches: &[CatchClause],
    flow: Flow,
    ctx: &LowerCtx,
) -> TokenStream {
    let body = emit_stmts(body, flow.try_block(), ctx);
    let handlers = catches.iter().map(|clause| {
        let exception_type = ctx.type_sig(&clause.ty);
        // The exception object is on the stack when the handler starts.
        let (bind, handler) = match &clause.binding {
            Some(binding) => {
                let handler = ctx.scope.nested(|| {
                    ctx.scope.declare(binding, clause.ty.clone());
                    emit_stmts(&clause.body, flow.catch_block(), ctx)
                });
                let bind = quote! {
                    let #binding: ::hao::dotnet::il::ManagedLocal =
                        ::hao::dotnet::il::ManagedLocal::declare(__e, __exception_type.clone());
                    #binding.store(__e);
                };
                (bind, handler)
            }
            None => (
                quote! { __e.pop(); },
                emit_stmts(&clause.body, flow.catch_block(), ctx),
            ),
        };
        quote! {{
            let __exception_type: ::hao::dotnet::signature::TypeSig = #exception_type;
            let __catch_type = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&__exception_type)
                .expect("a `catch` clause names a class")
                .clone();
            let __handler_start = __e.label();
            let __handler_end = __e.label();
            __e.mark(__handler_start);
            {
                #bind
                #handler
            }
            __e.leave(__after);
            __e.mark(__handler_end);
            __handlers.push((__catch_type, __handler_start, __handler_end));
        }}
    });
    quote! {{
        let __try_start = __e.label();
        let __try_end = __e.label();
        let __after = __e.label();
        let mut __handlers = ::std::vec::Vec::new();
        __e.mark(__try_start);
        { #body }
        __e.leave(__after);
        __e.mark(__try_end);
        #(#handlers)*
        for (__catch_type, __handler_start, __handler_end) in __handlers {
            __e.exception_handler(
                ::core::option::Option::Some(__catch_type),
                __try_start,
                __try_end,
                __handler_start,
                __handler_end,
            );
        }
        __e.mark(__after);
    }}
}
