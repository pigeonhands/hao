//! `<target> = <rhs>;` lowering: the target contributes what goes around the
//! value (a receiver or array load before it; the store, `pop` or nothing after
//! it), the right-hand side pushes the value itself.

use proc_macro2::TokenStream;
use quote::quote;

use super::super::model::{Rhs, Target};
use super::calls::{emit_args, emit_call, emit_recv_call};
use super::ctx::LowerCtx;
use super::idents::new_obj_ident;
use super::stmt::declare_local;

/// Lower `target = rhs` (statement `s`).
pub(super) fn emit_bind(target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> TokenStream {
    let (before, after) = emit_target(target);
    let value = emit_rhs(rhs, ctx);
    quote! { #before #value #after }
}

/// What a target emits before and after the pushed value.
fn emit_target(target: &Target) -> (TokenStream, TokenStream) {
    match target {
        Target::Let { dst, ty } => {
            let decl = declare_local(dst, ty);
            (TokenStream::new(), quote! { #decl #dst.store(__e); })
        }
        Target::Local(x) => (TokenStream::new(), quote! { #x.store(__e); }),
        Target::Discard => (TokenStream::new(), quote! { __e.pop(); }),
        Target::Effect => (TokenStream::new(), TokenStream::new()),
    }
}

/// Push the value of `rhs`.
fn emit_rhs(rhs: &Rhs, ctx: &LowerCtx) -> TokenStream {
    match rhs {
        Rhs::Call {
            recv: Some(recv),
            m,
            args,
        } => emit_recv_call(recv, m, args, ctx),
        Rhs::Call {
            recv: None,
            m,
            args,
        } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
        Rhs::NewObj { type_name, args } => {
            // `new <Type>(args)` → `newobj` the group's constructor taking that
            // many arguments, resolved in the preamble (see `emit_new_objs`).
            let a = emit_args(args, ctx);
            let entry = (type_name.clone(), args.len());
            let mut needs = ctx.needs.borrow_mut();
            if !needs.new_objs.contains(&entry) {
                needs.new_objs.push(entry);
            }
            let call = emit_call(&new_obj_ident(&type_name.to_string(), args.len()));
            quote! { #a #call }
        }
    }
}
