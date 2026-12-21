//! The `emit_*` token builders that [`expand`] composes into the final
//! `Emitter::build(..)` body.
//!
//! Lowering walks the statements in order with a lexical [`Scope`](super::typing::Scope), so every
//! form sees the declared type of the locals it names (for literal widths,
//! unsigned opcodes, boxing and receiver dispatch). While emitting, it records
//! what the fallible preamble must resolve against the module ([`Needs`](ctx::Needs)); the
//! preamble is generated from that record afterwards.

use proc_macro2::TokenStream;
use quote::quote;

use super::model::ManagedBody;

mod bind;
mod calls;
mod cond;
mod ctx;
mod decls;
mod idents;
mod preamble;
mod stmt;

use ctx::LowerCtx;
pub(crate) use decls::call_kind;
use decls::{
    emit_catch, emit_import_decls, emit_imported, emit_method_decls, emit_params, emit_result_decl,
    emit_result_ret, emit_type_decls,
};
pub(crate) use idents::group_method_ident;
use preamble::emit_preamble;
use stmt::emit_stmts;

pub(crate) fn expand(mb: &ManagedBody) -> TokenStream {
    match expand_inner(mb) {
        Ok(t) => t,
        // Several errors expand to several `compile_error!`s; a block keeps them
        // one expression (diverging, so it fits any expected type).
        Err(e) => {
            let errors = e.to_compile_error();
            quote!({ #errors ::core::unreachable!() })
        }
    }
}

fn expand_inner(mb: &ManagedBody) -> syn::Result<TokenStream> {
    if let (Some(catch), None) = (&mb.catch, &mb.exception) {
        return Err(syn::Error::new(
            catch.binding.span(),
            "a `catch` handler needs an `exception: <type>` to catch",
        ));
    }
    let ctx = LowerCtx::new(mb);
    let types = emit_type_decls(&mb.types);
    let methods = emit_method_decls(&mb.methods)?;
    let params = emit_params(mb.this.as_ref(), &mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);

    // The `Emitter::build(..)` expression (the body itself). Lowering records
    // what the preamble must resolve.
    let build = if let Some(exc) = &mb.exception {
        let leave = quote!(::hao::dotnet::il::OpCode::Leave);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave, false, &ctx);
        let catch = emit_catch(&mb.catch);
        quote! {{
            let __exc = #exc;
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                __e.try_catch(__exc, |__e| { #stmts }, |__e| { #catch });
                __e.mark(__done);
                #result_ret
            })
        }}
    } else {
        let leave = quote!(::hao::dotnet::il::OpCode::Br);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave, false, &ctx);
        quote! {
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                #stmts
                __e.mark(__done);
                #result_ret
            })
        }
    };

    let needs = ctx.needs.take();
    if let Some(first) = needs.errors.first() {
        let mut combined = first.clone();
        for e in &needs.errors[1..] {
            combined.combine(e.clone());
        }
        return Err(combined);
    }

    let uses_bind = mb.params.iter().any(|(_, t)| t.bind_type().is_some())
        || mb.result.bind_type().is_some()
        || mb
            .this
            .as_ref()
            .is_some_and(|this| this.ty.bind_type().is_some());
    let Some(module) = &mb.module else {
        if uses_bind || needs.any() || !mb.imports.is_empty() {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "`import { .. }`, `bind(T)` parameters/results, `obj.Field`/`Type::Field` access, \
                 `box`/`as`/`as!`/`is`/`array(..)`/`typeof(..)`/`init_array(..)` and `new(..)` \
                 require a `module: <expr>` (or a `dotnet_class!` method, which supplies one)",
            ));
        }
        return Ok(quote! {{
            #types
            #methods
            #build
        }});
    };

    // Module present → resolve bound tokens in a fallible preamble, so the whole
    // expansion is `Result<MethodBody>`.
    let preamble = emit_preamble(mb, &needs, &ctx)?;
    let import_decls = emit_import_decls(&mb.imports)?;
    let imported = emit_imported(&mb.imported);
    Ok(quote! {{
        (|| -> ::hao::error::Result<::hao::dotnet::il::MethodBody> {
            let __module = #module;
            #import_decls
            #imported
            #types
            #methods
            #preamble
            ::core::result::Result::Ok(#build)
        })()
    }})
}
