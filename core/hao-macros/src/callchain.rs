//! `callchain!` — parse and codegen. Reproduces the former `macro_rules!`
//! expansion (an `Emitter::build(..)` yielding a `MethodBody`) exactly, so the
//! public behaviour is unchanged.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{braced, parenthesized, Block, Expr, Ident, LitInt, Token, Type};

use crate::managed_body::{parse_imports, Import};

mod kw {
    syn::custom_keyword!(module);
    syn::custom_keyword!(import);
    syn::custom_keyword!(imports);
    syn::custom_keyword!(methods);
    syn::custom_keyword!(consts);
    syn::custom_keyword!(params);
    syn::custom_keyword!(errors);
    syn::custom_keyword!(chain);
    syn::custom_keyword!(returns);
    syn::custom_keyword!(within);
    syn::custom_keyword!(copy);
    syn::custom_keyword!(from_class);
    syn::custom_keyword!(raw);
    syn::custom_keyword!(nint);
}

/// A chain parameter's type (`i64` or `nint`).
enum ParamKind {
    I64,
    Nint,
}

impl Parse for ParamKind {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(kw::nint) {
            input.parse::<kw::nint>()?;
            Ok(ParamKind::Nint)
        } else {
            // only `i64` otherwise (a bare ident keyword).
            let id: Ident = input.parse()?;
            if id == "i64" {
                Ok(ParamKind::I64)
            } else {
                Err(syn::Error::new(
                    id.span(),
                    "chain param kind must be i64 or nint",
                ))
            }
        }
    }
}

impl ParamKind {
    fn type_sig(&self) -> TokenStream {
        match self {
            ParamKind::I64 => quote!(::hao::dotnet::signature::TypeSig::INT64),
            ParamKind::Nint => quote!(::hao::dotnet::signature::TypeSig::NATIVE_INT),
        }
    }
}

/// One `chain { .. }` statement.
enum ChainStmt {
    /// `let dst: i32 = *(base + off);` — 4-byte read, widened to i64.
    Read4 { dst: Ident, base: Ident, off: Expr },
    /// `let dst = *(base + off);` — 8-byte read.
    Read8 { dst: Ident, base: Ident, off: Expr },
    /// `let dst = f(args) [else err];`
    CallLet {
        dst: Ident,
        callee: Ident,
        args: Vec<Ident>,
        err: Option<Ident>,
    },
    /// `f(args);` — discard result.
    CallStmt { callee: Ident, args: Vec<Ident> },
    /// `raw |e| { .. }`
    Raw { binding: Ident, body: Block },
}

fn parse_args(input: ParseStream) -> syn::Result<Vec<Ident>> {
    let content;
    parenthesized!(content in input);
    let args: Punctuated<Ident, Token![,]> = content.parse_terminated(Ident::parse, Token![,])?;
    Ok(args.into_iter().collect())
}

impl Parse for ChainStmt {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(kw::raw) {
            input.parse::<kw::raw>()?;
            input.parse::<Token![|]>()?;
            let binding: Ident = input.parse()?;
            input.parse::<Token![|]>()?;
            let body: Block = input.parse()?;
            return Ok(ChainStmt::Raw { binding, body });
        }
        if input.peek(Token![let]) {
            input.parse::<Token![let]>()?;
            let dst: Ident = input.parse()?;
            let typed_i32 = input.peek(Token![:]);
            if typed_i32 {
                input.parse::<Token![:]>()?;
                let ty: Ident = input.parse()?; // only `i32` is valid
                if ty != "i32" {
                    return Err(syn::Error::new(
                        ty.span(),
                        "only `i32` load width is supported",
                    ));
                }
            }
            input.parse::<Token![=]>()?;
            if input.peek(Token![*]) {
                // *(base + off)
                input.parse::<Token![*]>()?;
                let content;
                parenthesized!(content in input);
                let base: Ident = content.parse()?;
                content.parse::<Token![+]>()?;
                let off: Expr = content.parse()?;
                input.parse::<Token![;]>()?;
                return Ok(if typed_i32 {
                    ChainStmt::Read4 { dst, base, off }
                } else {
                    ChainStmt::Read8 { dst, base, off }
                });
            }
            // let dst = f(args) [else err];
            let callee: Ident = input.parse()?;
            let args = parse_args(input)?;
            let err = if input.peek(Token![else]) {
                input.parse::<Token![else]>()?;
                Some(input.parse::<Ident>()?)
            } else {
                None
            };
            input.parse::<Token![;]>()?;
            return Ok(ChainStmt::CallLet {
                dst,
                callee,
                args,
                err,
            });
        }
        // f(args);
        let callee: Ident = input.parse()?;
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        Ok(ChainStmt::CallStmt { callee, args })
    }
}

/// The optional `returns ptr: Ty { field: local, .., ..copy(..) within .. else .. }`.
struct Returns {
    ptr: Ident,
    ty: Type,
    fields: Vec<(Ident, Ident)>,
    tail: Option<Tail>,
}

struct Tail {
    src: Ident,
    soff: Expr,
    len: Ident,
    cap: Ident,
    err: Ident,
}

/// The whole `callchain!` invocation.
pub struct CallChain {
    /// A `&mut Module` to resolve `ChainImports` against (makes the expansion
    /// fallible). Mutually exclusive with a pre-built `imports:`.
    module: Option<Expr>,
    /// A pre-built `ChainImports` expression (the original form).
    imports: Option<Expr>,
    /// `import { type exception/callconv_cdecl/callconv_suppress_gc = <TypeName> }`
    /// overriding the default `ChainImports` types (requires `module:`).
    import_types: Vec<Import>,
    methods: Vec<(Ident, Expr)>,
    consts: Vec<(Ident, Expr)>,
    params: Vec<(Ident, ParamKind)>,
    errors: Vec<(Ident, LitInt)>,
    chain: Vec<ChainStmt>,
    returns: Option<Returns>,
}

fn parse_named_block<T: Parse>(input: ParseStream) -> syn::Result<Vec<(Ident, T)>> {
    // `{ name : <T>, .. }` with `:`-separated pairs.
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let value: T = content.parse()?;
        out.push((name, value));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

fn parse_params(input: ParseStream) -> syn::Result<Vec<(Ident, ParamKind)>> {
    // `( name : kind, .. )`
    let content;
    parenthesized!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind: ParamKind = content.parse()?;
        out.push((name, kind));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

impl Parse for CallChain {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // Optional `@from_class params(..),` prefix used by dotnet_class! during
        // the transition (the class owns the parameter list).
        let mut params = Vec::new();
        let mut from_class = false;
        if input.peek(Token![@]) {
            input.parse::<Token![@]>()?;
            input.parse::<kw::from_class>()?;
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            input.parse::<Token![,]>()?;
            from_class = true;
        }

        // Optional `module: <&mut Module>,` — callchain resolves `ChainImports`
        // itself (fallible), instead of the caller passing a pre-built one.
        let mut module: Option<Expr> = None;
        if !from_class && input.peek(kw::module) {
            input.parse::<kw::module>()?;
            input.parse::<Token![:]>()?;
            module = Some(input.parse()?);
            input.parse::<Token![,]>()?;
        }

        // Optional `import { type <role> = <TypeName>; .. }` overriding the
        // default ChainImports types (needs a module).
        let mut import_types = Vec::new();
        if input.peek(kw::import) {
            input.parse::<kw::import>()?;
            import_types = parse_imports(input)?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        // `imports: <ChainImports>` — the original form; optional when a module
        // is given.
        let imports = if input.peek(kw::imports) {
            input.parse::<kw::imports>()?;
            input.parse::<Token![:]>()?;
            let e: Expr = input.parse()?;
            input.parse::<Token![,]>()?;
            Some(e)
        } else {
            None
        };

        if imports.is_none() && module.is_none() {
            return Err(syn::Error::new(
                Span::call_site(),
                "callchain! needs either `imports: <ChainImports>` or `module: <&mut Module>`",
            ));
        }
        if imports.is_some() && module.is_some() {
            return Err(syn::Error::new(
                Span::call_site(),
                "provide `imports:` or `module:` (which resolves ChainImports itself), not both",
            ));
        }
        if !import_types.is_empty() && module.is_none() {
            return Err(syn::Error::new(
                Span::call_site(),
                "callchain `import {}` overrides ChainImports types and requires a `module:`",
            ));
        }

        let mut methods = Vec::new();
        if input.peek(kw::methods) {
            input.parse::<kw::methods>()?;
            methods = parse_named_block::<Expr>(input)?;
            input.parse::<Token![,]>()?;
        }
        let mut consts = Vec::new();
        if input.peek(kw::consts) {
            input.parse::<kw::consts>()?;
            consts = parse_named_block::<Expr>(input)?;
            input.parse::<Token![,]>()?;
        }
        if !from_class && input.peek(kw::params) {
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            input.parse::<Token![,]>()?;
        }

        input.parse::<kw::errors>()?;
        let errors = {
            let content;
            braced!(content in input);
            let mut out = Vec::new();
            while !content.is_empty() {
                let name: Ident = content.parse()?;
                content.parse::<Token![=]>()?;
                let code: LitInt = content.parse()?;
                out.push((name, code));
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            out
        };
        input.parse::<Token![,]>()?;

        input.parse::<kw::chain>()?;
        let chain = {
            let content;
            braced!(content in input);
            let mut out = Vec::new();
            while !content.is_empty() {
                out.push(content.parse::<ChainStmt>()?);
            }
            out
        };

        let returns = if input.peek(Token![,]) && input.peek2(kw::returns) {
            input.parse::<Token![,]>()?;
            input.parse::<kw::returns>()?;
            let ptr: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            let ty: Type = input.parse()?;
            let content;
            braced!(content in input);
            let mut fields = Vec::new();
            let mut tail = None;
            while !content.is_empty() {
                if content.peek(Token![..]) {
                    content.parse::<Token![..]>()?;
                    content.parse::<kw::copy>()?;
                    let inner;
                    parenthesized!(inner in content);
                    let src: Ident = inner.parse()?;
                    inner.parse::<Token![+]>()?;
                    let soff: Expr = inner.parse()?;
                    inner.parse::<Token![,]>()?;
                    let len: Ident = inner.parse()?;
                    content.parse::<kw::within>()?;
                    let cap: Ident = content.parse()?;
                    content.parse::<Token![else]>()?;
                    let err: Ident = content.parse()?;
                    tail = Some(Tail {
                        src,
                        soff,
                        len,
                        cap,
                        err,
                    });
                } else {
                    let field: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    let local: Ident = content.parse()?;
                    fields.push((field, local));
                }
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            Some(Returns {
                ptr,
                ty,
                fields,
                tail,
            })
        } else {
            None
        };

        // trailing comma(s).
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
        Ok(CallChain {
            module,
            imports,
            import_types,
            methods,
            consts,
            params,
            errors,
            chain,
            returns,
        })
    }
}

/// `@call`: push args, push the fn-pointer local, `calli` the suppress-GC sig.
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

/// The full codegen for a `callchain!` invocation.
/// The `let __imports = ..;` binding: the caller's pre-built `ChainImports`
/// (`imports:`), or — with a `module:` — one callchain resolves itself, either
/// the standard three types (`ChainImports::resolve`) or the `import {}`
/// overrides. The resolving forms use `?`, so they live in the fallible closure.
fn imports_decl(cc: &CallChain) -> syn::Result<TokenStream> {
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
                Span::call_site(),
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
