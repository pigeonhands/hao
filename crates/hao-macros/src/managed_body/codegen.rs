//! The `emit_*` token builders that [`expand`] composes into the final
//! `Emitter::build(..)` body.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

use super::model::{
    Arg, Catch, IfCond, ManagedBody, MethodDecl, Operand, ResultSource, Stmt, TypeDecl, TypeKind,
    WhileCond,
};
use super::ty::LocalType;

impl Operand {
    pub(super) fn emit_push(&self) -> TokenStream {
        match self {
            Operand::Local(id) => quote!(#id.load(__e);),
            Operand::Int(toks) => quote!(__e.ldc_i4(#toks);),
        }
    }
}

fn call_kind(kind: &Ident) -> syn::Result<TokenStream> {
    Ok(match kind.to_string().as_str() {
        "static" => quote!(::hao::dotnet::il::CallKind::Static),
        "instance" => quote!(::hao::dotnet::il::CallKind::Instance),
        "virtual" => quote!(::hao::dotnet::il::CallKind::Virtual),
        "ctor" => quote!(::hao::dotnet::il::CallKind::Ctor),
        _ => {
            return Err(syn::Error::new(
                kind.span(),
                "call kind must be static/instance/virtual/ctor",
            ))
        }
    })
}

fn emit_args(args: &[Arg]) -> TokenStream {
    let mut out = TokenStream::new();
    for a in args {
        out.extend(match a {
            Arg::Local(id) => quote!(#id.load(__e);),
            Arg::Const(e) => quote!(__e.ldc_i4(#e);),
            Arg::Str(e) => quote!(__e.ldstr(#e);),
        });
    }
    out
}

fn declare_local(dst: &Ident, ty: &LocalType) -> TokenStream {
    let sig = ty.type_sig();
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
    }
}

fn emit_call(m: &Ident) -> TokenStream {
    quote!(#m.emit_call(__e);)
}

/// Push a [`ResultSource`] and store it into the `__result` slot, applying the
/// return type's conversion. Shared by `result = <source>;` (store only) and
/// `return <source>;` (store, then branch to the epilogue).
fn emit_result_store(src: &ResultSource, conv: &TokenStream) -> TokenStream {
    match src {
        ResultSource::Local(s) => quote! { #s.load(__e); #conv __result.store(__e); },
        ResultSource::Const(c) => quote! { __e.ldc_i4(#c); #conv __result.store(__e); },
        ResultSource::RecvCall { recv, m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #recv.load_receiver(__e); #a #call #conv __result.store(__e); }
        }
        ResultSource::Call { m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call #conv __result.store(__e); }
        }
    }
}

fn emit_stmts(stmts: &[Stmt], rty: &LocalType, leave: &TokenStream) -> TokenStream {
    let mut out = TokenStream::new();
    for s in stmts {
        out.extend(emit_stmt(s, rty, leave));
    }
    out
}

fn emit_stmt(s: &Stmt, rty: &LocalType, leave: &TokenStream) -> TokenStream {
    let conv = rty.result_conv();
    match s {
        Stmt::LetStr { dst, ty, s } => {
            let decl = declare_local(dst, ty);
            quote! { #decl __e.ldstr(#s); #dst.store(__e); }
        }
        Stmt::LetLen { dst, arr } => quote! {
            let #dst: ::hao::dotnet::il::ManagedLocal =
                ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
            #arr.load(__e);
            __e.op(::hao::dotnet::il::OpCode::Ldlen).op(::hao::dotnet::il::OpCode::Conv_I4);
            #dst.store(__e);
        },
        Stmt::LetRecvCall {
            dst,
            ty,
            recv,
            m,
            args,
        } => {
            let decl = declare_local(dst, ty);
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #decl #recv.load_receiver(__e); #a #call #dst.store(__e); }
        }
        Stmt::LetCall { dst, ty, m, args } => {
            let decl = declare_local(dst, ty);
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #decl #a #call #dst.store(__e); }
        }
        Stmt::LetRaw {
            dst,
            ty,
            binding,
            body,
        } => {
            let decl = declare_local(dst, ty);
            quote! {
                #decl
                { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
                #dst.store(__e);
            }
        }
        Stmt::LetArrayIndex { dst, ty, arr, idx } => {
            let decl = declare_local(dst, ty);
            let push = idx.emit_push();
            quote! { #decl #arr.load(__e); #push #arr.load_elem(__e); #dst.store(__e); }
        }
        Stmt::LetConst { dst, ty, v } => {
            let decl = declare_local(dst, ty);
            let push = ty.push_lit(v);
            quote! { #decl #push #dst.store(__e); }
        }
        Stmt::LetBinop { dst, ty, a, op, b } => {
            let decl = declare_local(dst, ty);
            let (pa, pb) = (a.emit_push(), b.emit_push());
            quote! { #decl #pa #pb __e.op(::hao::dotnet::il::OpCode::#op); #dst.store(__e); }
        }
        Stmt::SetResult(src) => emit_result_store(src, &conv),
        Stmt::ReturnValue(src) => {
            let store = emit_result_store(src, &conv);
            quote! { #store __e.branch(#leave, __done); }
        }
        Stmt::DiscardRecvCall { recv, m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #recv.load_receiver(__e); #a #call __e.pop(); }
        }
        Stmt::DiscardCall { m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call __e.pop(); }
        }
        Stmt::Return => quote! { __e.branch(#leave, __done); },
        Stmt::For { x, ty, arr, body } => {
            let xdecl = ty.type_sig();
            let b = emit_stmts(body, rty, leave);
            quote! {
                let __idx = ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
                __e.ldc_i4(0);
                __idx.store(__e);
                let #x: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #xdecl);
                __e.while_loop(
                    |__e| {
                        __idx.load(__e);
                        #arr.load(__e);
                        __e.op(::hao::dotnet::il::OpCode::Ldlen)
                            .op(::hao::dotnet::il::OpCode::Conv_I4)
                            .op(::hao::dotnet::il::OpCode::Clt);
                    },
                    |__e| {
                        #arr.load(__e);
                        __idx.load(__e);
                        __e.op(::hao::dotnet::il::OpCode::Ldelem_Ref);
                        #x.store(__e);
                        #b
                        __idx.load(__e);
                        __e.ldc_i4(1).op(::hao::dotnet::il::OpCode::Add);
                        __idx.store(__e);
                    },
                );
            }
        }
        Stmt::Loop { body } => {
            let b = emit_stmts(body, rty, leave);
            quote! {
                __e.while_loop(|__e| { __e.ldc_i4(1); }, |__e| { #b });
            }
        }
        Stmt::While { cond, body } => {
            let b = emit_stmts(body, rty, leave);
            let condtoks = match cond {
                WhileCond::Cmp { a, op, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::#op);
                },
                WhileCond::Truthy(x) => quote!(#x.load(__e);),
            };
            quote! {
                __e.while_loop(|__e| { #condtoks }, |__e| { #b });
            }
        }
        Stmt::Switch {
            idx,
            cases,
            default,
        } => {
            let push = idx.emit_push();
            let labels = cases.iter().map(|_| quote!(__e.label()));
            let dflt = emit_stmts(default, rty, leave);
            let arms = cases.iter().enumerate().map(|(i, case)| {
                let body = emit_stmts(case, rty, leave);
                quote! {
                    __e.mark(__cases[#i]);
                    #body
                    __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                }
            });
            quote! {{
                let __end = __e.label();
                let __cases: ::std::vec::Vec<::hao::dotnet::il::EmitLabel> =
                    ::std::vec![ #(#labels),* ];
                #push
                __e.switch(__cases.clone());
                #dflt
                __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                #(#arms)*
                __e.mark(__end);
            }}
        }
        Stmt::If { cond, then, els } => {
            let t = emit_stmts(then, rty, leave);
            let condtoks = match cond {
                IfCond::Eq { a, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::Ceq);
                },
                IfCond::Cmp { a, op, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::#op);
                },
                IfCond::RecvCall { recv, m, args } => {
                    let a = emit_args(args);
                    let call = emit_call(m);
                    quote! { #recv.load_receiver(__e); #a #call }
                }
                IfCond::Call { m, args } => {
                    let a = emit_args(args);
                    let call = emit_call(m);
                    quote! { #a #call }
                }
                IfCond::Truthy(x) => quote!(#x.load(__e);),
            };
            match els {
                Some(els) => {
                    let e = emit_stmts(els, rty, leave);
                    quote! {
                        #condtoks
                        __e.if_else(|__e| { #t }, |__e| { #e });
                    }
                }
                None => quote! {
                    #condtoks
                    __e.if_then(|__e| { #t });
                },
            }
        }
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
        Stmt::AssignRecvCall { x, recv, m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #recv.load_receiver(__e); #a #call #x.store(__e); }
        }
        Stmt::AssignCall { x, m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call #x.store(__e); }
        }
        Stmt::AssignArrayIndex { x, arr, idx } => {
            let push = idx.emit_push();
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #x.store(__e); }
        }
        Stmt::AssignBinop { x, a, op, b } => {
            let (pa, pb) = (a.emit_push(), b.emit_push());
            quote! { #pa #pb __e.op(::hao::dotnet::il::OpCode::#op); #x.store(__e); }
        }
        Stmt::Compound { x, op, b } => {
            let push = b.emit_push();
            quote! { #x.load(__e); #push __e.op(::hao::dotnet::il::OpCode::#op); #x.store(__e); }
        }
        Stmt::ArrayStore { arr, idx, val } => {
            let (pi, pv) = (idx.emit_push(), val.emit_push());
            quote! { #arr.load(__e); #pi #pv #arr.store_elem(__e); }
        }
        Stmt::VoidRecvCall { recv, m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #recv.load_receiver(__e); #a #call }
        }
        Stmt::VoidCall { m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call }
        }
    }
}

fn emit_type_decls(types: &[TypeDecl]) -> TokenStream {
    let mut out = TokenStream::new();
    for t in types {
        let name = &t.name;
        let expr = &t.expr;
        let sig = match t.kind {
            TypeKind::Class => quote!(::hao::dotnet::signature::TypeSig::class(#expr)),
            TypeKind::ValueType => quote!(::hao::dotnet::signature::TypeSig::value_type(#expr)),
            TypeKind::Array => quote!(::hao::dotnet::signature::TypeSig::sz_array(#expr.clone())),
        };
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #name: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }
    out
}

fn emit_method_decls(methods: &[MethodDecl]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for m in methods {
        let name = &m.name;
        let expr = &m.expr;
        let kind = call_kind(&m.kind)?;
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #name: ::hao::dotnet::il::ManagedMethod =
                ::hao::dotnet::il::ManagedMethod::new(#expr, #kind);
        });
    }
    Ok(out)
}

fn emit_params(params: &[(Ident, LocalType)]) -> TokenStream {
    let mut out = TokenStream::new();
    for (i, (name, ty)) in params.iter().enumerate() {
        let idx = i as u16;
        let sig = ty.type_sig();
        out.extend(quote! {
            let #name: ::hao::dotnet::il::ManagedLocal = {
                let __local = ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldarg(#idx);
                __local.store(__e);
                __local
            };
        });
    }
    out
}

fn emit_result_decl(mb: &ManagedBody) -> TokenStream {
    match (&mb.result, &mb.result_default) {
        (LocalType::Void, _) => quote! {
            let __result: ::hao::dotnet::il::ManagedLocal = ::hao::dotnet::il::ManagedLocal {
                index: 0,
                is_value_type: false,
                elem: ::hao::dotnet::il::ElemKind::None,
            };
            let _ = __result;
        },
        (ty, Some(def)) => {
            let sig = ty.type_sig();
            let conv = ty.result_conv();
            quote! {
                let __result: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldc_i4(#def);
                #conv
                __result.store(__e);
            }
        }
        (ty, None) => {
            let sig = ty.type_sig();
            quote! {
                #[allow(unused_variables)]
                let __result: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
            }
        }
    }
}

fn emit_result_ret(result: &LocalType) -> TokenStream {
    match result {
        LocalType::Void => quote!(__e.ret();),
        _ => quote!(__result.load(__e); __e.ret();),
    }
}

fn emit_catch(catch: &Option<Catch>) -> TokenStream {
    match catch {
        None => quote!(__e.pop();),
        Some(c) => {
            let binding = &c.binding;
            let body = &c.body;
            match &c.result_binding {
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
            }
        }
    }
}

pub(crate) fn expand(mb: &ManagedBody) -> TokenStream {
    let types = emit_type_decls(&mb.types);
    let methods = match emit_method_decls(&mb.methods) {
        Ok(t) => t,
        Err(e) => return e.to_compile_error(),
    };
    let params = emit_params(&mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);

    if let Some(exc) = &mb.exception {
        let leave = quote!(::hao::dotnet::il::OpCode::Leave);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave);
        let catch = emit_catch(&mb.catch);
        quote! {{
            let __exc = #exc;
            #types
            #methods
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                __e.try_catch(
                    __exc,
                    |__e| { #stmts },
                    |__e| { #catch },
                );
                __e.mark(__done);
                #result_ret
            })
        }}
    } else {
        let leave = quote!(::hao::dotnet::il::OpCode::Br);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave);
        quote! {{
            #types
            #methods
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                #stmts
                __e.mark(__done);
                #result_ret
            })
        }}
    }
}
