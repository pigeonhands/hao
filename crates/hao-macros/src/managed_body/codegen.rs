//! The `emit_*` token builders that [`expand`] composes into the final
//! `Emitter::build(..)` body.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, Type};

use super::model::{
    Arg, Catch, IfCond, Import, ManagedBody, MethodDecl, Operand, ResultSource, Stmt, TypeDecl,
    TypeKind, WhileCond,
};
use super::ty::LocalType;

/// The preamble `let` binding a bound local's resolved `TypeSig`.
fn boundsig_ident(name: &Ident) -> Ident {
    format_ident!("__boundsig_{}", name)
}

/// The preamble `let` binding a resolved field token for `obj.field`.
fn field_token_ident(obj: &Ident, field: &Ident) -> Ident {
    format_ident!("__field_{}_{}", obj, field)
}

/// The preamble `let`s for a `new(..)` target: its `.ctor` token and the
/// resolved (field token, constant) pairs.
fn construct_ctor_ident(dst: &Ident) -> Ident {
    format_ident!("__ctor_{}", dst)
}
fn construct_fields_ident(dst: &Ident) -> Ident {
    format_ident!("__cfields_{}", dst)
}

/// Every `new(..)` statement (walked into nested bodies).
fn collect_constructs<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Stmt>) {
    for s in stmts {
        match s {
            Stmt::Construct { .. } => out.push(s),
            Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
                collect_constructs(body, out)
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_constructs(c, out);
                }
                collect_constructs(default, out);
            }
            Stmt::If { then, els, .. } => {
                collect_constructs(then, out);
                if let Some(els) = els {
                    collect_constructs(els, out);
                }
            }
            _ => {}
        }
    }
}

/// Every bound local (`bind(T)`): the `params` plus `construct(..)` targets,
/// paired with their Rust type `T` (for resolving `.NET` type/fields).
fn bound_locals(mb: &ManagedBody) -> Vec<(&Ident, &Type, bool)> {
    let mut out: Vec<(&Ident, &Type, bool)> = mb
        .params
        .iter()
        .filter_map(|(n, ty)| ty.bind_type().map(|t| (n, t, ty.is_ensure())))
        .collect();
    let mut constructs = Vec::new();
    collect_constructs(&mb.body, &mut constructs);
    for s in constructs {
        if let Stmt::Construct { dst, ty, .. } = s {
            if let Some(t) = ty.bind_type() {
                out.push((dst, t, ty.is_ensure()));
            }
        }
    }
    out
}

/// The `register(T)` ensure step: create `T`'s .NET type if the module lacks it.
fn ensure_registered(t: &Type, is_ensure: bool) -> TokenStream {
    if !is_ensure {
        return TokenStream::new();
    }
    quote! {
        if __module
            .find_type_by_full_name(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
            .is_none()
        {
            <#t>::register(__module)?;
        }
    }
}

impl Operand {
    pub(super) fn emit_push(&self) -> TokenStream {
        match self {
            Operand::Local(id) => quote!(#id.load(__e);),
            Operand::Int(toks) => quote!(__e.ldc_i4(#toks);),
        }
    }
}

pub(crate) fn call_kind(kind: &Ident) -> syn::Result<TokenStream> {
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
fn emit_result_store(src: &ResultSource, conv: &TokenStream, ctx: &GroupCtx) -> TokenStream {
    match src {
        ResultSource::Local(s) => quote! { #s.load(__e); #conv __result.store(__e); },
        ResultSource::Const(c) => quote! { __e.ldc_i4(#c); #conv __result.store(__e); },
        ResultSource::RecvCall { recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #conv __result.store(__e); }
        }
        ResultSource::Call { m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call #conv __result.store(__e); }
        }
    }
}

/// `in_loop` is true when these statements are (transitively) inside a `for`/
/// `while`/`loop` body, so `continue;` has a `__continue` label to branch to.
fn emit_stmts(
    stmts: &[Stmt],
    rty: &LocalType,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &GroupCtx,
) -> TokenStream {
    let mut out = TokenStream::new();
    for s in stmts {
        out.extend(emit_stmt(s, rty, leave, in_loop, ctx));
    }
    out
}

fn emit_stmt(
    s: &Stmt,
    rty: &LocalType,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &GroupCtx,
) -> TokenStream {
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
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #decl #call #dst.store(__e); }
        }
        Stmt::LetCall { dst, ty, m, args } => {
            let decl = declare_local(dst, ty);
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #decl #a #call #dst.store(__e); }
        }
        Stmt::LetNewObj {
            dst,
            ty,
            type_name,
            args,
        } => match ctx.ctors.get(&type_name.to_string()) {
            // `new <Type>(args)` → `newobj` the group's `ctor` member (bound as a
            // `Ctor`-kind `ManagedMethod`, so `emit_call` lowers it to `newobj`).
            Some(ctor) => {
                let decl = declare_local(dst, ty);
                let a = emit_args(args);
                let call = emit_call(&group_method_ident(&type_name.to_string(), ctor));
                quote! { #decl #a #call #dst.store(__e); }
            }
            None => {
                let msg = format!(
                    "`new {0}(..)` needs a `ctor` member in the `{0}` group import",
                    type_name
                );
                quote! { ::core::compile_error!(#msg); }
            }
        },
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
        Stmt::LetField {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = field_token_ident(obj, field);
            quote! { #decl #obj.load(__e); __e.ldfld(#token.clone()); #dst.store(__e); }
        }
        Stmt::FieldStore { obj, field, val } => {
            let token = field_token_ident(obj, field);
            let push = val.emit_push();
            quote! { #obj.load(__e); #push __e.stfld(#token.clone()); }
        }
        Stmt::FieldStoreBinop {
            obj,
            field,
            a,
            op,
            b,
        } => {
            let token = field_token_ident(obj, field);
            let (pa, pb) = (a.emit_push(), b.emit_push());
            quote! {
                #obj.load(__e);
                #pa #pb __e.op(::hao::dotnet::il::OpCode::#op);
                __e.stfld(#token.clone());
            }
        }
        Stmt::Construct { dst, .. } => {
            let boundsig = boundsig_ident(dst);
            let ctor = construct_ctor_ident(dst);
            let cfields = construct_fields_ident(dst);
            quote! {
                #[allow(non_snake_case)]
                let #dst: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #boundsig.clone());
                __e.newobj(#ctor.clone());
                #dst.store(__e);
                for (__f, __c) in &#cfields {
                    #dst.load(__e);
                    __e.load_const(__c);
                    __e.stfld(__f.clone());
                }
            }
        }
        Stmt::SetResult(src) => emit_result_store(src, &conv, ctx),
        Stmt::ReturnValue(src) => {
            let store = emit_result_store(src, &conv, ctx);
            quote! { #store __e.branch(#leave, __done); }
        }
        Stmt::DiscardRecvCall { recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call __e.pop(); }
        }
        Stmt::DiscardCall { m, args } => {
            let a = emit_args(args);
            let call = emit_call(m);
            quote! { #a #call __e.pop(); }
        }
        Stmt::Return => quote! { __e.branch(#leave, __done); },
        Stmt::Continue => {
            if in_loop {
                quote! { __e.branch(::hao::dotnet::il::OpCode::Br, __continue); }
            } else {
                quote! { ::core::compile_error!("`continue;` is only valid inside a loop"); }
            }
        }
        Stmt::Assign { x, src } => {
            let push = src.emit_push();
            quote! { #push #x.store(__e); }
        }
        // Loops are emitted manually (not via `Emitter::while_loop`) so each has a
        // `__continue` label a nested `continue;` can branch to. Block-scoped, so
        // nested loops' `__continue`/`__idx` shadow correctly. A `for`'s
        // `__continue` precedes the index bump, so `continue;` still advances.
        Stmt::For { x, ty, arr, body } => {
            let xdecl = ty.type_sig();
            let b = emit_stmts(body, rty, leave, true, ctx);
            quote! {{
                let __continue = __e.label();
                let __top = __e.label();
                let __end = __e.label();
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
                __e.branch(::hao::dotnet::il::OpCode::Brfalse, __end);
                #arr.load(__e);
                __idx.load(__e);
                __e.op(::hao::dotnet::il::OpCode::Ldelem_Ref);
                #x.store(__e);
                #b
                __e.mark(__continue);
                __idx.load(__e);
                __e.ldc_i4(1).op(::hao::dotnet::il::OpCode::Add);
                __idx.store(__e);
                __e.branch(::hao::dotnet::il::OpCode::Br, __top);
                __e.mark(__end);
            }}
        }
        Stmt::Loop { body } => {
            let b = emit_stmts(body, rty, leave, true, ctx);
            quote! {{
                let __continue = __e.label();
                __e.mark(__continue);
                #b
                __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
            }}
        }
        Stmt::While { cond, body } => {
            let b = emit_stmts(body, rty, leave, true, ctx);
            let condtoks = match cond {
                WhileCond::Cmp { a, op, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::#op);
                },
                WhileCond::RecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
                WhileCond::Call { m, args } => {
                    let a = emit_args(args);
                    let call = emit_call(m);
                    quote!(#a #call)
                }
                WhileCond::Truthy(x) => quote!(#x.load(__e);),
            };
            quote! {{
                let __continue = __e.label();
                let __end = __e.label();
                __e.mark(__continue);
                #condtoks
                __e.branch(::hao::dotnet::il::OpCode::Brfalse, __end);
                #b
                __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                __e.mark(__end);
            }}
        }
        Stmt::Switch {
            idx,
            cases,
            default,
        } => {
            let push = idx.emit_push();
            let labels = cases.iter().map(|_| quote!(__e.label()));
            let dflt = emit_stmts(default, rty, leave, in_loop, ctx);
            let arms = cases.iter().enumerate().map(|(i, case)| {
                let body = emit_stmts(case, rty, leave, in_loop, ctx);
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
        Stmt::If {
            not,
            cond,
            then,
            els,
        } => {
            let t = emit_stmts(then, rty, leave, in_loop, ctx);
            let condtoks = match cond {
                IfCond::Eq { a, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::Ceq);
                },
                IfCond::Ne { a, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::Ceq);
                    __e.ldc_i4(0); __e.op(::hao::dotnet::il::OpCode::Ceq);
                },
                IfCond::Cmp { a, op, b } => quote! {
                    #a.load(__e); #b.load(__e); __e.op(::hao::dotnet::il::OpCode::#op);
                },
                IfCond::RecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
                IfCond::Call { m, args } => {
                    let a = emit_args(args);
                    let call = emit_call(m);
                    quote! { #a #call }
                }
                IfCond::Truthy(x) => quote!(#x.load(__e);),
            };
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
                // `if !cond { t }` — run `t` when the condition is false (brtrue
                // skips it when true/non-null), the mirror of `if_then`'s brfalse.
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
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #x.store(__e); }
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
        Stmt::VoidRecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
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
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }
    out
}

/// Lowers an `import { .. }` block: each entry is resolved against `__module`
/// (fallible, so it lives in the module-present closure) and bound to a local of
/// the same shape the `types {}` / `methods {}` blocks produce — a `TypeSig` for
/// a type, a `ManagedMethod` for a method — so the body references it identically.
fn emit_import_decls(imports: &[Import]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for im in imports {
        match im {
            Import::Type {
                name,
                value_type,
                ty,
            } => {
                let sig = if *value_type {
                    quote!(::hao::dotnet::signature::TypeSig::value_type(__module.corlib_type(#ty)?))
                } else {
                    quote!(::hao::dotnet::signature::TypeSig::class(__module.corlib_type(#ty)?))
                };
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name: ::hao::dotnet::signature::TypeSig = #sig;
                });
            }
            Import::Method { name, kind, wk } => {
                out.extend(emit_wk_method(name, kind, &quote!(#wk))?);
            }
            // `class Type { [kind] M, .. }`: the type (usable in sigs) + its
            // methods, each bound as `__g_Type_M` (mangled by type so same-named
            // methods of different groups coexist). The call *form* is decided at
            // the call site — `Type.M(..)` is a no-receiver group call, `recv.M(..)`
            // a grouped instance call resolved by the receiver's type — so no kind
            // is needed here.
            Import::Group {
                type_name,
                ty,
                type_args,
                methods,
            } => {
                // Bind the (open, for a generic group) type as a `TypeSig`, usable in
                // signatures and as the open of a `Name<Args>` local type.
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #type_name: ::hao::dotnet::signature::TypeSig =
                        ::hao::dotnet::signature::TypeSig::class(__module.corlib_type(#ty)?);
                });
                let arg_sigs: Vec<TokenStream> = type_args.iter().map(|a| a.type_sig()).collect();
                for (m, kind, wk) in methods {
                    let gid = group_method_ident(&type_name.to_string(), &m.to_string());
                    if arg_sigs.is_empty() {
                        out.extend(emit_wk_method(&gid, kind, &quote!(#wk))?);
                    } else {
                        // A generic-instance group: each method is imported
                        // instantiated for the group's type arguments.
                        out.extend(emit_wk_method_generic(&gid, kind, &quote!(#wk), &arg_sigs)?);
                    }
                }
            }
            // `<Path>;` — bound via `RegistryImport`; a registry type yields a
            // `TypeSig`, a registry method a `ManagedMethod` (its Rust type picks
            // the impl). Used identically to a `type`/`class` or flat-method import.
            Import::Bare { name, path } => {
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                        #path, __module,
                    )?;
                });
            }
        }
    }
    Ok(out)
}

/// `let name = ManagedMethod::new(import_well_known_method(wk)?, kind)` where
/// `kind` is the explicit `CallKind` or — when omitted — derived from the catalog:
/// a static method → `Static`; an instance method → `Instance` (`call`) when its
/// declaring type is a value type (callvirt is illegal on a value-type receiver),
/// else `Virtual` (`callvirt`).
fn emit_wk_method(
    name: &Ident,
    kind: &Option<Ident>,
    wk: &TokenStream,
) -> syn::Result<TokenStream> {
    let kind_toks = match kind {
        Some(k) => {
            let ck = call_kind(k)?;
            quote!(#ck)
        }
        None => quote!(
            ::hao::dotnet::entries::well_known::WellKnownMethod::from(__wk).default_call_kind()
        ),
    };
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name: ::hao::dotnet::il::ManagedMethod = {
            let __wk = #wk;
            ::hao::dotnet::il::ManagedMethod::new(
                __module.import_well_known_method(__wk)?,
                #kind_toks,
            )
        };
    })
}

/// Like [`emit_wk_method`], but for a method of a *generic instance*: the method is
/// imported instantiated for `type_arg_sigs` via `import_well_known_method_generic`
/// (a `MemberRef`/`MethodSpec` on the constructed type).
fn emit_wk_method_generic(
    name: &Ident,
    kind: &Option<Ident>,
    wk: &TokenStream,
    type_arg_sigs: &[TokenStream],
) -> syn::Result<TokenStream> {
    let kind_toks = match kind {
        Some(k) => {
            let ck = call_kind(k)?;
            quote!(#ck)
        }
        None => quote!(
            ::hao::dotnet::entries::well_known::WellKnownMethod::from(__wk).default_call_kind()
        ),
    };
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name: ::hao::dotnet::il::ManagedMethod = {
            let __wk = #wk;
            ::hao::dotnet::il::ManagedMethod::new(
                __module.import_well_known_method_generic(
                    __wk,
                    &[ #(#type_arg_sigs),* ],
                    &[],
                )?,
                #kind_toks,
            )
        };
    })
}

/// Binds each pre-built import method forwarded by `dotnet_class!`: `let name = expr;`.
fn emit_imported(imported: &[(Ident, syn::Expr)]) -> TokenStream {
    let mut out = TokenStream::new();
    for (name, expr) in imported {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name = #expr;
        });
    }
    out
}

/// Grouped-call resolution: the `(type, method)` name pairs of every grouped
/// method, plus each local/param's declared (`Named`) type. `Type.M(..)` resolves
/// to the group's method with no receiver; `recv.M(..)` resolves to the group
/// method of `recv`'s *own declared type* (an instance call); anything else is a
/// flat method call on the receiver.
pub(crate) struct GroupCtx {
    groups: std::collections::HashSet<(String, String)>,
    local_types: std::collections::HashMap<String, String>,
    /// type name → its ctor member name, so `new <Type>(..)` finds the ctor.
    ctors: std::collections::HashMap<String, String>,
}

impl GroupCtx {
    fn new(mb: &ManagedBody) -> Self {
        let mut groups = std::collections::HashSet::new();
        let mut ctors = std::collections::HashMap::new();
        for im in &mb.imports {
            if let Import::Group {
                type_name, methods, ..
            } = im
            {
                for (m, kind, _) in methods {
                    groups.insert((type_name.to_string(), m.to_string()));
                    if kind.as_ref().is_some_and(|k| k == "ctor") {
                        ctors.insert(type_name.to_string(), m.to_string());
                    }
                }
            }
        }
        for (t, m) in &mb.bridged_groups {
            groups.insert((t.to_string(), m.to_string()));
        }
        for (t, m) in &mb.bridged_ctors {
            ctors.insert(t.to_string(), m.to_string());
        }
        let mut local_types = std::collections::HashMap::new();
        for (name, ty) in &mb.params {
            note_named(name, ty, &mut local_types);
        }
        collect_stmts_local_types(&mb.body, &mut local_types);
        Self {
            groups,
            local_types,
            ctors,
        }
    }
}

/// Records `dst: T` when `T` is a `types`/`import`-declared (`Named`) type.
fn note_named(dst: &Ident, ty: &LocalType, map: &mut std::collections::HashMap<String, String>) {
    match ty {
        LocalType::Named(t) => {
            map.insert(dst.to_string(), t.to_string());
        }
        // A generic-instance local (`list: List<object>`) resolves receiver calls
        // through its open type's group (keyed by the open name, e.g. `List`).
        LocalType::Generic { open, .. } => {
            map.insert(dst.to_string(), open.to_string());
        }
        _ => {}
    }
}

/// Walks every `let`/`for` declaration (including nested loop/if/switch bodies)
/// collecting each local's declared `Named` type, so a grouped instance call can
/// be resolved by its receiver's type.
fn collect_stmts_local_types(stmts: &[Stmt], map: &mut std::collections::HashMap<String, String>) {
    for s in stmts {
        match s {
            Stmt::LetStr { dst, ty, .. }
            | Stmt::LetRecvCall { dst, ty, .. }
            | Stmt::LetCall { dst, ty, .. }
            | Stmt::LetRaw { dst, ty, .. }
            | Stmt::LetArrayIndex { dst, ty, .. }
            | Stmt::LetConst { dst, ty, .. }
            | Stmt::LetBinop { dst, ty, .. }
            | Stmt::LetField { dst, ty, .. }
            | Stmt::Construct { dst, ty, .. }
            | Stmt::LetNewObj { dst, ty, .. } => note_named(dst, ty, map),
            Stmt::For { x, ty, body, .. } => {
                note_named(x, ty, map);
                collect_stmts_local_types(body, map);
            }
            Stmt::Loop { body } | Stmt::While { body, .. } => collect_stmts_local_types(body, map),
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_stmts_local_types(c, map);
                }
                collect_stmts_local_types(default, map);
            }
            Stmt::If { then, els, .. } => {
                collect_stmts_local_types(then, map);
                if let Some(e) = els {
                    collect_stmts_local_types(e, map);
                }
            }
            _ => {}
        }
    }
}

/// The local bound for a grouped method: `__g_<Type>_<M>`, mangled by type so that
/// same-named methods of different grouped types (e.g. three `GetName`s) coexist.
/// Shared with `dotnet_class!`'s bridge so the forwarded name matches the body's.
pub(crate) fn group_method_ident(type_name: &str, m: &str) -> Ident {
    format_ident!("__g_{}_{}", type_name, m)
}

/// A receiver-method call, resolved three ways:
/// - `(recv, m)` is a grouped `(type, method)` → `recv` names the type; emit the
///   grouped method `__g_recv_m` with no receiver (a type-qualified static call).
/// - else `recv`'s declared type `T` has a grouped method `m` → emit `__g_T_m` and
///   load the receiver (a grouped instance call, resolved by the receiver's type).
/// - else → the flat method `m`, receiver loaded (a non-group / inherited call).
fn emit_recv_call(recv: &Ident, m: &Ident, args: &[Arg], ctx: &GroupCtx) -> TokenStream {
    let a = emit_args(args);
    let (recv_s, m_s) = (recv.to_string(), m.to_string());
    if ctx.groups.contains(&(recv_s.clone(), m_s.clone())) {
        let call = emit_call(&group_method_ident(&recv_s, &m_s));
        return quote! { #a #call };
    }
    if let Some(t) = ctx.local_types.get(&recv_s) {
        if ctx.groups.contains(&(t.clone(), m_s.clone())) {
            let call = emit_call(&group_method_ident(t, &m_s));
            return quote! { #recv.load_receiver(__e); #a #call };
        }
    }
    let call = emit_call(m);
    quote! { #recv.load_receiver(__e); #a #call }
}

fn emit_method_decls(methods: &[MethodDecl]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for m in methods {
        let name = &m.name;
        let expr = &m.expr;
        let kind = call_kind(&m.kind)?;
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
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
        // A `bind(T)`/`register(T)` param's TypeSig is resolved in the preamble;
        // others inline.
        let sig = if ty.bind_type().is_some() {
            let b = boundsig_ident(name);
            quote!(#b.clone())
        } else {
            ty.type_sig()
        };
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
    if let LocalType::Void = mb.result {
        return quote! {
            let __result: ::hao::dotnet::il::ManagedLocal = ::hao::dotnet::il::ManagedLocal {
                index: 0,
                is_value_type: false,
                elem: ::hao::dotnet::il::ElemKind::None,
            };
            let _ = __result;
        };
    }
    // A `bind(T)` result reuses the module-resolved sig from the preamble.
    let sig = if mb.result.bind_type().is_some() {
        quote!(__boundsig_result.clone())
    } else {
        mb.result.type_sig()
    };
    match &mb.result_default {
        Some(def) => {
            let conv = mb.result.result_conv();
            quote! {
                let __result: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldc_i4(#def);
                #conv
                __result.store(__e);
            }
        }
        None => quote! {
            #[allow(unused_variables)]
            let __result: ::hao::dotnet::il::ManagedLocal =
                ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
        },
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

/// Collect every `obj.Field` read/write, so the preamble can pre-resolve each
/// field token against the module.
fn collect_field_refs<'a>(stmts: &'a [Stmt], out: &mut Vec<(&'a Ident, &'a Ident)>) {
    for s in stmts {
        match s {
            Stmt::LetField { obj, field, .. }
            | Stmt::FieldStore { obj, field, .. }
            | Stmt::FieldStoreBinop { obj, field, .. } => {
                out.push((obj, field));
            }
            Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
                collect_field_refs(body, out);
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_field_refs(c, out);
                }
                collect_field_refs(default, out);
            }
            Stmt::If { then, els, .. } => {
                collect_field_refs(then, out);
                if let Some(els) = els {
                    collect_field_refs(els, out);
                }
            }
            _ => {}
        }
    }
}

/// The preamble that resolves bound locals' type signatures, `construct(..)`
/// ctors/fields, and `obj.Field` tokens against `__module` (fallible — `?`).
fn emit_preamble(mb: &ManagedBody) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    let bound = bound_locals(mb);

    // Every bound local (param or `construct` target) → a resolved `TypeSig`,
    // first registering the type (register(T)) if the module lacks it.
    for (name, t, is_ensure) in &bound {
        let b = boundsig_ident(name);
        let ensure = ensure_registered(t, *is_ensure);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let #b: ::hao::dotnet::signature::TypeSig = ::hao::dotnet::signature::TypeSig::class(
                __module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?,
            );
        });
    }

    // A `bind(T)`/`register(T)` result type → a resolved `TypeSig` for the slot.
    if let Some(t) = mb.result.bind_type() {
        let ensure = ensure_registered(t, mb.result.is_ensure());
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let __boundsig_result: ::hao::dotnet::signature::TypeSig =
                ::hao::dotnet::signature::TypeSig::class(
                    __module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?,
                );
        });
    }

    // Each `construct(dst)`: its `.ctor` token + (field token, constant) pairs
    // from `value.dotnet_object()`.
    let mut constructs = Vec::new();
    collect_constructs(&mb.body, &mut constructs);
    for s in constructs {
        let Stmt::Construct { dst, ty, value } = s else {
            continue;
        };
        let t = ty.bind_type().ok_or_else(|| {
            syn::Error::new(
                dst.span(),
                "`construct(..)` requires a `bind(T)` target type",
            )
        })?;
        let ctor = construct_ctor_ident(dst);
        let cfields = construct_fields_ident(dst);
        let name = quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME);
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #ctor: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Method> =
                __module.find_method(#name, ".ctor").ok_or_else(|| {
                    ::hao::error::HaoError::NotFound(::std::format!("parameterless `.ctor` on `{}`", #name))
                })?;
            #[allow(non_snake_case)]
            let #cfields: ::std::vec::Vec<(
                ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field>,
                ::hao::dotnet::il::Const,
            )> = {
                let mut __v = ::std::vec::Vec::new();
                for (__name, __val) in ::hao::dotnet::bind::DotnetObject::dotnet_object(#value).fields {
                    let __c = match __val {
                        ::hao::dotnet::bind::DotnetValue::Const(c) => c,
                        _ => return ::core::result::Result::Err(::hao::error::HaoError::NotFound(
                            ::std::format!(
                                "construct: field `{}` of `{}` is not a constant (nested objects/arrays are a follow-up)",
                                __name, #name,
                            ),
                        )),
                    };
                    let __f = __module.find_field(#name, &__name).ok_or_else(|| {
                        ::hao::error::HaoError::NotFound(::std::format!("field `{}` on `{}`", __name, #name))
                    })?;
                    __v.push((__f, __c));
                }
                __v
            };
        });
    }

    // Field tokens for every `obj.Field` access, resolved on the obj's bound type.
    let mut refs = Vec::new();
    collect_field_refs(&mb.body, &mut refs);
    let mut seen = std::collections::HashSet::new();
    for (obj, field) in refs {
        if !seen.insert((obj.to_string(), field.to_string())) {
            continue;
        }
        let t = bound
            .iter()
            .find_map(|(n, t, _)| (*n == obj).then_some(*t))
            .ok_or_else(|| {
                syn::Error::new(
                    obj.span(),
                    format!(
                        "field access `{obj}.{field}` requires `{obj}` to be a `bind(T)` local"
                    ),
                )
            })?;
        let token = field_token_ident(obj, field);
        let field_str = field.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field> =
                __module.find_field(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME, #field_str)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "field `{}` on `{}`",
                        #field_str,
                        <#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME,
                    )))?;
        });
    }

    Ok(out)
}

pub(crate) fn expand(mb: &ManagedBody) -> TokenStream {
    match expand_inner(mb) {
        Ok(t) => t,
        Err(e) => e.to_compile_error(),
    }
}

fn expand_inner(mb: &ManagedBody) -> syn::Result<TokenStream> {
    let module_present = mb.module.is_some();

    // `bind(T)` params, field access and `construct(..)` need a module.
    let uses_bind = mb.params.iter().any(|(_, t)| t.bind_type().is_some());
    let mut refs = Vec::new();
    collect_field_refs(&mb.body, &mut refs);
    let mut constructs = Vec::new();
    collect_constructs(&mb.body, &mut constructs);
    let result_bind = mb.result.bind_type().is_some();
    if !module_present
        && (uses_bind
            || result_bind
            || !refs.is_empty()
            || !constructs.is_empty()
            || !mb.imports.is_empty())
    {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "`import { .. }`, `bind(T)` parameters/results, `obj.Field` access and \
             `construct(..)` require a `module: <expr>` (or a `dotnet_class!` method, which \
             supplies one)",
        ));
    }

    let types = emit_type_decls(&mb.types);
    let methods = emit_method_decls(&mb.methods)?;
    let params = emit_params(&mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);

    // Grouped-call resolution (`Type.M(..)` / `recv.M(..)` by the receiver's type).
    let ctx = GroupCtx::new(mb);

    // The `Emitter::build(..)` expression (the body itself).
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

    if let Some(module) = &mb.module {
        // Module present → resolve bound tokens in a fallible preamble, so the
        // whole expansion is `Result<MethodBody>`.
        let preamble = emit_preamble(mb)?;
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
    } else {
        Ok(quote! {{
            #types
            #methods
            #build
        }})
    }
}
