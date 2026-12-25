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

use super::model::{Import, ManagedBody};

mod bind;
mod calls;
mod cond;
mod ctx;
mod decls;
mod exceptions;
mod flow;
mod idents;
mod il_emit;
mod preamble;
mod stmt;

use ctx::{LowerCtx, Needs};
pub(crate) use decls::call_kind;
use decls::{
    emit_catch, emit_import_aliases, emit_import_decls, emit_imported, emit_method_decls,
    emit_params, emit_result_decl, emit_result_ret, emit_type_decls,
};
use flow::Flow;
pub(crate) use idents::group_method_ident;
pub(crate) use il_emit::expand_il_emit;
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
        let stmts = emit_stmts(&mb.body, Flow::body(true), &ctx);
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
        let stmts = emit_stmts(&mb.body, Flow::body(false), &ctx);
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
    if let Some(error) = combined_errors(&needs) {
        return Err(error);
    }

    let aliases = emit_import_aliases(&ctx.import_names);
    let Some(module) = &mb.module else {
        if let Some(error) = module_required(mb, &needs) {
            return Err(error);
        }
        return Ok(quote! {{
            #types
            #methods
            #aliases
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
            #aliases
            #preamble
            ::core::result::Result::Ok(#build)
        })()
    }})
}

/// The recorded errors as one `syn::Error` (several `compile_error!`s), or
/// `None` when the lowering recorded none. Shared by both macros' expansion.
fn combined_errors(needs: &Needs) -> Option<syn::Error> {
    let mut errors = needs.errors.iter();
    let mut combined = errors.next()?.clone();
    for error in errors {
        combined.combine(error.clone());
    }
    Some(combined)
}

/// The error for a body that uses a module-needing form without a `module:`
/// — pointing at the first such form — or `None` when none is used. Shared by
/// both macros' expansion (an `il_emit!` without a module is just as limited).
fn module_required(mb: &ManagedBody, needs: &Needs) -> Option<syn::Error> {
    // The first thing that needs a module: an import, a bound type in the
    // signature, or a form of the body.
    let import_span = mb.imports.first().map(|import| match import {
        Import::Type { name, .. } | Import::Method { name, .. } | Import::Bare { name, .. } => {
            name.span()
        }
        Import::Group { type_name, .. } => type_name.span(),
    });
    let bound_span = mb
        .params
        .iter()
        .map(|(_, ty)| ty)
        .chain(mb.this.iter().map(|this| &this.ty))
        .chain([&mb.result])
        .find_map(|ty| ty.bind_type())
        .map(syn::spanned::Spanned::span);
    import_span.or(bound_span).or(needs.first_use).map(|span| {
        syn::Error::new(
            span,
            "`import { .. }`, `bind(T)` parameters/results, `obj.Field`/`Type::Field` access, \
             `box`/`as`/`as!`/`is`/`array(..)`/`typeof(..)`/`init_array(..)` and `new(..)` \
             require a `module: <expr>` (or a `dotnet_class!` method, which supplies one)",
        )
    })
}
