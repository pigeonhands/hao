//! `callchain!` code generation: the `Emitter::build(..)` a parsed invocation expands to.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Expr, Ident, LitInt};

use super::parse::{CallChain, ChainStmt};
use crate::managed_body::Import;

fn emit_call(callee: &Ident, args: &[Ident]) -> TokenStream {
    let argc = args.len();
    quote! {
        #( __e.ldloc(#args); )*
        __e.ldloc(#callee);
        __e.calli(::hao::dotnet::signature::MethodSig::unmanaged_suppress_gc(
            ::hao::dotnet::signature::TypeSig::INT64,
            ::std::vec![::hao::dotnet::signature::TypeSig::INT64; #argc],
            &__imports.callconv_cdecl,
            &__imports.callconv_suppress_gc,
        ));
    }
}

/// `@addr`: `ldloc(base)` then add the offset when it is non-zero (at runtime).
fn emit_addr(base: &Ident, off: &Expr) -> TokenStream {
    quote! {
        __e.ldloc(#base);
        {
            let __off = (#off) as i32;
            if __off != 0 {
                __e.ldc_i4(__off).op(::hao::dotnet::il::OpCode::Add);
            }
        }
    }
}

fn emit_chain(chain: &[ChainStmt]) -> TokenStream {
    let mut out = TokenStream::new();
    for stmt in chain {
        let piece = match stmt {
            ChainStmt::Read4 { dst, base, off } => {
                let addr = emit_addr(base, off);
                quote! {
                    let #dst: u16 = __e.declare_local(::hao::dotnet::signature::TypeSig::INT64);
                    #addr
                    __e.op(::hao::dotnet::il::OpCode::Ldind_I4)
                        .op(::hao::dotnet::il::OpCode::Conv_I8)
                        .stloc(#dst);
                }
            }
            ChainStmt::Read8 { dst, base, off } => {
                let addr = emit_addr(base, off);
                quote! {
                    let #dst: u16 = __e.declare_local(::hao::dotnet::signature::TypeSig::INT64);
                    #addr
                    __e.op(::hao::dotnet::il::OpCode::Ldind_I8).stloc(#dst);
                }
            }
            ChainStmt::CallLet {
                dst,
                callee,
                args,
                err,
            } => {
                let call = emit_call(callee, args);
                let errbranch = err.as_ref().map(|err| {
                    quote! {
                        __e.ldloc(#dst).branch(::hao::dotnet::il::OpCode::Brfalse, #err);
                    }
                });
                quote! {
                    let #dst: u16 = __e.declare_local(::hao::dotnet::signature::TypeSig::INT64);
                    #call
                    __e.stloc(#dst);
                    #errbranch
                }
            }
            ChainStmt::CallStmt { callee, args } => {
                let call = emit_call(callee, args);
                quote! {
                    #call
                    __e.pop();
                }
            }
            ChainStmt::Raw { binding, body } => quote! {
                {
                    let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e;
                    #body
                }
            },
        };
        out.extend(piece);
    }
    out
}

/// The `let __imports = ..;` binding: the caller's pre-built `ChainImports`
/// (`imports:`), or — with a `module:` — one callchain resolves itself, either
/// the standard three types (`ChainImports::resolve`) or the `import {}`
/// overrides. The resolving forms use `?`, so they live in the fallible closure.
pub(super) fn imports_decl(cc: &CallChain) -> syn::Result<TokenStream> {
    if let Some(imp) = &cc.imports {
        return Ok(quote!(let __imports = #imp;));
    }
    if cc.import_types.is_empty() {
        return Ok(quote!(
            let __imports = ::hao::dotnet::il::ChainImports::resolve(__module)?;
        ));
    }
    let (mut exception, mut cdecl, mut sup): (Option<&Expr>, Option<&Expr>, Option<&Expr>) =
        (None, None, None);
    for im in &cc.import_types {
        match im {
            Import::Type { name, ty, .. } => match name.to_string().as_str() {
                "exception" => exception = Some(ty),
                "callconv_cdecl" | "cdecl" => cdecl = Some(ty),
                "callconv_suppress_gc" | "suppress_gc" => sup = Some(ty),
                other => {
                    return Err(syn::Error::new(
                        name.span(),
                        format!(
                            "unknown callchain import `{other}`; expected `exception`, \
                             `callconv_cdecl` or `callconv_suppress_gc`"
                        ),
                    ))
                }
            },
            Import::Method { name, .. } => {
                return Err(syn::Error::new(
                    name.span(),
                    "callchain `import {}` takes only `type` entries",
                ))
            }
            Import::Group { type_name, .. } => {
                return Err(syn::Error::new(
                    type_name.span(),
                    "callchain `import {}` takes only `type` entries, not a `class {}` group",
                ))
            }
            Import::Bare { name, .. } => {
                return Err(syn::Error::new(
                    name.span(),
                    "callchain `import {}` takes only `type` entries, not a bare `<Path>;`",
                ))
            }
        }
    }
    let need = |o: Option<&Expr>, what: &str| {
        o.cloned().ok_or_else(|| {
            syn::Error::new(
                cc.import_span.unwrap_or_else(Span::call_site),
                format!("callchain `import {{}}` needs `type {what} = ..`"),
            )
        })
    };
    let exception = need(exception, "exception")?;
    let cdecl = need(cdecl, "callconv_cdecl")?;
    let sup = need(sup, "callconv_suppress_gc")?;
    Ok(quote!(let __imports = ::hao::dotnet::il::ChainImports {
        exception: __module.corlib_type(#exception)?,
        callconv_cdecl: __module.corlib_type(#cdecl)?,
        callconv_suppress_gc: __module.corlib_type(#sup)?,
    };))
}

/// The full codegen for a `callchain!` invocation.
pub fn expand(cc: &CallChain) -> TokenStream {
    let imports_decl = match imports_decl(cc) {
        Ok(t) => t,
        Err(e) => return e.to_compile_error(),
    };
    let method_names: Vec<&Ident> = cc.methods.iter().map(|(n, _)| n).collect();
    let method_exprs: Vec<&Expr> = cc.methods.iter().map(|(_, e)| e).collect();
    let const_names: Vec<&Ident> = cc.consts.iter().map(|(n, _)| n).collect();
    let const_exprs: Vec<&Expr> = cc.consts.iter().map(|(_, e)| e).collect();

    // Parameters → locals, by position.
    let params = cc.params.iter().enumerate().map(|(i, (name, kind))| {
        let idx = i as u16;
        let ty = kind.type_sig();
        quote! {
            let #name: u16 = {
                let __local = __e.declare_local(#ty);
                __e.ldarg(#idx).stloc(__local);
                __local
            };
        }
    });

    let error_names: Vec<&Ident> = cc.errors.iter().map(|(n, _)| n).collect();
    let error_codes: Vec<&LitInt> = cc.errors.iter().map(|(_, c)| c).collect();

    let chain = emit_chain(&cc.chain);

    let returns = cc.returns.as_ref().map(|r| {
        let ptr = &r.ptr;
        let ty = &r.ty;
        let fields = r.fields.iter().map(|(field, local)| {
            quote! {
                __e.ldloc(#ptr);
                {
                    let __off = ::core::mem::offset_of!(#ty, #field) as i32;
                    if __off != 0 {
                        __e.ldc_i4(__off).op(::hao::dotnet::il::OpCode::Add);
                    }
                }
                __e.ldloc(#local).op(::hao::dotnet::il::OpCode::Stind_I8);
            }
        });
        let tail = r.tail.as_ref().map(|t| {
            let (src, soff, len, cap, err) = (&t.src, &t.soff, &t.len, &t.cap, &t.err);
            quote! {
                // bounds check: size_of + len <= cap else err
                __e.ldc_i4(::core::mem::size_of::<#ty>() as i32)
                    .op(::hao::dotnet::il::OpCode::Conv_I8)
                    .ldloc(#len)
                    .op(::hao::dotnet::il::OpCode::Add)
                    .ldloc(#cap)
                    .branch(::hao::dotnet::il::OpCode::Bgt, #err);
                // cpblk tail copy
                __e.ldloc(#ptr)
                    .ldc_i4(::core::mem::size_of::<#ty>() as i32)
                    .op(::hao::dotnet::il::OpCode::Add);
                __e.ldloc(#src);
                {
                    let __off = (#soff) as i32;
                    if __off != 0 {
                        __e.ldc_i4(__off).op(::hao::dotnet::il::OpCode::Add);
                    }
                }
                __e.ldloc(#len).op(::hao::dotnet::il::OpCode::Conv_I4);
                __e.op(::hao::dotnet::il::OpCode::Cpblk);
            }
        });
        quote! { #(#fields)* #tail }
    });

    let build_expr = quote! {
        ::hao::dotnet::il::Emitter::build(|__e| {
            // Baked method pointers → NATIVE_INT locals.
            #( let #method_names: u16 = {
                let __ptr = #method_names;
                let __local = __e.declare_local(::hao::dotnet::signature::TypeSig::NATIVE_INT);
                __e.ldc_i8(__ptr as i64)
                    .op(::hao::dotnet::il::OpCode::Conv_I)
                    .stloc(__local);
                __local
            }; )*
            // Baked constants → INT64 locals.
            #( let #const_names: u16 = {
                let __value = #const_names;
                let __local = __e.declare_local(::hao::dotnet::signature::TypeSig::INT64);
                __e.ldc_i8(__value).stloc(__local);
                __local
            }; )*
            #(#params)*
            let __result: u16 = __e.declare_local(::hao::dotnet::signature::TypeSig::INT64);
            __e.ldc_i4(-1)
                .op(::hao::dotnet::il::OpCode::Conv_I8)
                .stloc(__result);
            #( let #error_names = __e.label(); )*
            let __done = __e.label();
            __e.try_catch(
                __imports.exception.clone(),
                |__e| {
                    #chain
                    #returns
                    __e.ldc_i4(0)
                        .op(::hao::dotnet::il::OpCode::Conv_I8)
                        .stloc(__result)
                        .branch(::hao::dotnet::il::OpCode::Leave, __done);
                    #(
                        __e.mark(#error_names);
                        __e.ldc_i4(#error_codes)
                            .op(::hao::dotnet::il::OpCode::Conv_I8)
                            .stloc(__result)
                            .branch(::hao::dotnet::il::OpCode::Leave, __done);
                    )*
                },
                |__e| {
                    __e.pop();
                },
            );
            __e.mark(__done);
            __e.ldloc(__result).ret();
        })
    };

    // The fn-pointer / constant locals, shared by both forms.
    let decls = quote! {
        #imports_decl
        #( let #method_names: usize = #method_exprs; )*
        #( let #const_names: i64 = #const_exprs; )*
    };

    if let Some(module) = &cc.module {
        // Resolving form: fallible, yields `Result<MethodBody>`.
        quote! {{
            (|| -> ::hao::error::Result<::hao::dotnet::il::MethodBody> {
                let __module = #module;
                #decls
                ::core::result::Result::Ok(#build_expr)
            })()
        }}
    } else {
        // Original form: a pre-built `ChainImports`, infallible `MethodBody`.
        quote! {{
            #decls
            #build_expr
        }}
    }
}
