//! `il_emit!` codegen: the same statement lowering as [`expand`](super::expand),
//! but emitting into a caller-supplied `&mut Emitter` rather than building a
//! fresh `MethodBody`. There is no `Emitter::build` wrapper and no automatic
//! `ret`; a `return` turns into a jump to a return epilogue emitted only when
//! something reaches it.

use proc_macro2::TokenStream;
use quote::quote;

use super::super::model::IlEmit;
use super::{
    combined_errors, emit_import_aliases, emit_import_decls, emit_imported, emit_method_decls,
    emit_params, emit_preamble, emit_result_decl, emit_result_ret, emit_stmts, emit_type_decls,
    module_required, Flow, LowerCtx,
};

pub(crate) fn expand_il_emit(ie: &IlEmit) -> TokenStream {
    match expand_il_emit_inner(ie) {
        Ok(t) => t,
        // A block keeps several `compile_error!`s one expression. Unlike
        // `managed_body!` it need not diverge: the macro's value is `()`
        // (or `Result<()>`), which a block already is.
        Err(e) => {
            let errors = e.to_compile_error();
            quote!({ #errors })
        }
    }
}

fn expand_il_emit_inner(ie: &IlEmit) -> syn::Result<TokenStream> {
    let mb = &ie.body;
    // The whole-body try/catch sugar has no place here: a fragment spliced into
    // a method can't own the method's exception table. Use a `try { .. } catch
    // (..) { .. }` statement inside `body` instead.
    if let Some(exception) = &mb.exception {
        return Err(syn::Error::new_spanned(
            exception,
            "`il_emit!` has no `exception:` clause; use a `try { .. } catch (..) { .. }` \
             statement in `body`",
        ));
    }
    if let Some(catch) = &mb.catch {
        return Err(syn::Error::new(
            catch.binding.span(),
            "`il_emit!` has no trailing `catch`; use a `try { .. } catch (..) { .. }` \
             statement in `body`",
        ));
    }

    let ctx = LowerCtx::new(mb);
    let types = emit_type_decls(&mb.types);
    let methods = emit_method_decls(&mb.methods)?;
    let params = emit_params(mb.this.as_ref(), &mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);
    // il_emit! is never itself inside a protected region: a `return` leaves the
    // whole method with `br`/`ret`, not `leave`.
    let stmts = emit_stmts(&mb.body, Flow::body(false), &ctx);

    let needs = ctx.needs.take();
    if let Some(error) = combined_errors(&needs) {
        return Err(error);
    }

    // The statements, plus — only when a `return` reaches it — the epilogue that
    // leaves the method: fall-through skips it, a `return` jumps into it.
    let body = if needs.has_return {
        quote! {
            let __done = __e.label();
            #stmts
            let __end = __e.label();
            __e.branch(::hao::dotnet::il::OpCode::Br, __end);
            __e.mark(__done);
            #result_ret
            __e.mark(__end);
        }
    } else {
        stmts
    };

    let aliases = emit_import_aliases(&ctx.import_names);
    let emitter = &ie.emitter;
    let Some(module) = &mb.module else {
        if let Some(error) = module_required(mb, &needs) {
            return Err(error);
        }
        return Ok(quote! {{
            let __e: &mut ::hao::dotnet::il::Emitter = #emitter;
            #types
            #methods
            #aliases
            #params
            #result_decl
            #body
        }});
    };

    // Module present → the import/bind resolution is fallible, so the whole
    // thing is a `Result<()>`. Everything that can fail runs before any IL is
    // emitted into the caller's emitter, so a failure leaves it untouched.
    let preamble = emit_preamble(mb, &needs, &ctx)?;
    let import_decls = emit_import_decls(&mb.imports)?;
    let imported = emit_imported(&mb.imported);
    Ok(quote! {{
        (|| -> ::hao::error::Result<()> {
            let __module = #module;
            #import_decls
            #imported
            #types
            #methods
            #aliases
            #preamble
            let __e: &mut ::hao::dotnet::il::Emitter = #emitter;
            #params
            #result_decl
            #body
            ::core::result::Result::Ok(())
        })()
    }})
}
