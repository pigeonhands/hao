//! The `emit_*` token builders that [`expand`] composes into the final
//! `Emitter::build(..)` body.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, Type};

use super::model::{
    Arg, Catch, Cond, IfCond, Import, ManagedBody, MethodDecl, Operand, ResultSource, Stmt,
    TypeDecl, TypeKind,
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

/// The preamble `let` binding a resolved static field token for `Type::field`.
fn static_field_token_ident(type_name: &Ident, field: &Ident) -> Ident {
    format_ident!("__sfield_{}_{}", type_name, field)
}

/// A stable key for a [`LocalType`] usable as a type-token preamble binding name;
/// `None` for the shapes whose token this macro does not resolve (arrays,
/// generics, `bind(T)`, verbatim `{ .. }`).
fn type_token_key(ty: &LocalType) -> Option<String> {
    Some(match ty {
        LocalType::I32 => "i32".into(),
        LocalType::I64 => "i64".into(),
        LocalType::Nint => "nint".into(),
        LocalType::U8 => "u8".into(),
        LocalType::U32 => "u32".into(),
        LocalType::Char => "char".into(),
        LocalType::F32 => "f32".into(),
        LocalType::F64 => "f64".into(),
        LocalType::Bool => "bool".into(),
        LocalType::String => "string".into(),
        LocalType::Object => "object".into(),
        LocalType::Named(id) => format!("named_{id}"),
        _ => return None,
    })
}

/// The preamble `let` binding a resolved type token (`box`/`newarr`/cast target).
fn type_token_ident(key: &str) -> Ident {
    format_ident!("__tt_{}", key)
}

/// `#__tt_<key>.clone()` — a reference to the preamble-resolved type token.
fn type_token_ref(ty: &LocalType) -> TokenStream {
    let key = type_token_key(ty).expect("type_token_ref on an unsupported type");
    let id = type_token_ident(&key);
    quote!(#id.clone())
}

/// The fallible preamble expression resolving `ty` to a [`MemberToken`] type token:
/// a corlib type for a primitive, or the `TypeDefOrRef` of a `types`/`import`-bound
/// `TypeSig` for a `Named` one. `None` for unsupported shapes.
fn type_token_resolve(ty: &LocalType) -> Option<TokenStream> {
    let sys = |name: &str| {
        let id = format_ident!("{}", name);
        quote!(::hao::dotnet::il::MemberToken::from(
            __module.corlib_type(::hao::dotnet::entries::well_known::SystemType::#id)?,
        ))
    };
    Some(match ty {
        LocalType::I32 => sys("Int32"),
        LocalType::I64 => sys("Int64"),
        LocalType::Nint => sys("IntPtr"),
        LocalType::U8 => sys("Byte"),
        LocalType::U32 => sys("UInt32"),
        LocalType::Char => sys("Char"),
        LocalType::F32 => sys("Single"),
        LocalType::F64 => sys("Double"),
        LocalType::Bool => sys("Boolean"),
        LocalType::String => sys("String"),
        LocalType::Object => sys("Object"),
        LocalType::Named(id) => quote!(::hao::dotnet::il::MemberToken::from(
            ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#id)
                .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                    "`{}` is not a class/value type", ::core::stringify!(#id),
                )))?
                .clone(),
        )),
        _ => return None,
    })
}

/// Whether a `box x` on a local of this type emits a `box` (a value type) rather
/// than loading a reference as-is. A `Named` type is assumed to be a value type
/// (the user asked to box it).
fn boxes_as_value(ty: &LocalType) -> bool {
    matches!(
        ty,
        LocalType::I32
            | LocalType::I64
            | LocalType::Nint
            | LocalType::U8
            | LocalType::U32
            | LocalType::Char
            | LocalType::F32
            | LocalType::F64
            | LocalType::Bool
            | LocalType::Named(_)
    )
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
    collect_matching(stmts, |s| matches!(s, Stmt::Construct { .. }), out);
}

/// Every `let dst: ty = new <Type>(args);`, at any depth.
fn collect_new_objs<'a>(stmts: &'a [Stmt], out: &mut Vec<&'a Stmt>) {
    collect_matching(stmts, |s| matches!(s, Stmt::LetNewObj { .. }), out);
}

/// Every statement `keep` accepts, walking into loop, `switch` and `if` bodies.
fn collect_matching<'a>(stmts: &'a [Stmt], keep: fn(&Stmt) -> bool, out: &mut Vec<&'a Stmt>) {
    for s in stmts {
        if keep(s) {
            out.push(s);
            continue;
        }
        match s {
            Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
                collect_matching(body, keep, out)
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_matching(c, keep, out);
                }
                collect_matching(default, keep, out);
            }
            Stmt::If { then, els, .. } => {
                collect_matching(then, keep, out);
                if let Some(els) = els {
                    collect_matching(els, keep, out);
                }
            }
            _ => {}
        }
    }
}

/// The preamble binding for `new <Type>(..)` with `arity` arguments: the
/// group's constructor taking that many, picked by its catalog call kind.
fn new_obj_ident(type_name: &str, arity: usize) -> Ident {
    format_ident!("__new_{}_{}", type_name, arity)
}

/// For each `new <Type>(..)` arity used, the group's constructor to `newobj`:
/// the member whose call kind (from the catalog, or a `ctor` keyword) is
/// [`Ctor`](hao::dotnet::il::CallKind::Ctor) and whose signature takes that
/// many parameters (the first imported, among several). The kind is the
/// catalog's, known only once the members are imported, so the choice is made
/// here rather than at expansion.
fn emit_new_objs(mb: &ManagedBody, ctx: &GroupCtx) -> syn::Result<TokenStream> {
    let mut news = Vec::new();
    collect_new_objs(&mb.body, &mut news);
    let mut seen = std::collections::HashSet::new();
    let mut out = TokenStream::new();
    for s in news {
        let Stmt::LetNewObj {
            type_name, args, ..
        } = s
        else {
            continue;
        };
        let (t, arity) = (type_name.to_string(), args.len());
        if !seen.insert((t.clone(), arity)) {
            continue;
        }
        let Some(members) = ctx.members.get(&t) else {
            return Err(syn::Error::new(
                type_name.span(),
                format!("`new {t}(..)` needs a `{t}` group in `import {{ .. }}`"),
            ));
        };
        let candidates = members.iter().map(|m| group_method_ident(&t, m));
        let name = new_obj_ident(&t, arity);
        let missing = format!(
            "`new {t}(..)`: the `{t}` group imports no constructor taking {arity} argument(s)"
        );
        out.extend(quote! {
            #[allow(non_snake_case)]
            // A member is a `ManagedMethod`, or a reference to one when
            // `dotnet_class!` forwards it; the typed `let` derefs either.
            let #name: ::hao::dotnet::il::ManagedMethod = [#({
                let __c: &::hao::dotnet::il::ManagedMethod = &#candidates;
                __c
            }),*]
                .into_iter()
                .find(|__m| {
                    __m.kind == ::hao::dotnet::il::CallKind::Ctor
                        && __m.token.method_sig().is_some_and(|__s| __s.params.len() == #arity)
                })
                .cloned()
                .ok_or_else(|| ::hao::error::HaoError::NotFound(#missing.to_owned()))?;
        });
    }
    Ok(out)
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
            // `const <expr>`: a Rust-evaluated constant, pushed with `ldc.i4`
            // (identical to the `const` call argument / result-source lowering).
            Operand::Const(e) => quote!(__e.ldc_i4(#e);),
            // A float operand pushes an `r8` constant; the stack's unified `F`
            // type lets it mix with `r4`/`r8` locals in arithmetic.
            Operand::Float(toks) => {
                quote!(__e.load_const(&::hao::dotnet::il::Const::R8(#toks as f64));)
            }
            Operand::Null => quote!(__e.ldnull();),
        }
    }
}

/// Push a bare numeric constant into a local of declared type `ty`: an `r4`/`r8`
/// load for a float target, `ldc.i8`/`ldc.i4` for an integer one. The operand is
/// a literal (never a local — the parser guarantees it for a bare constant).
fn emit_const(ty: &LocalType, v: &Operand) -> TokenStream {
    let toks = match v {
        Operand::Int(toks) | Operand::Float(toks) => toks,
        // `let x: object = null;` — a null reference, independent of the type.
        Operand::Null => return quote!(__e.ldnull();),
        // A bare `let` RHS is a literal; a local or `const <expr>` never reaches
        // here (both are parsed only at the operand sites that accept them).
        Operand::Local(_) | Operand::Const(_) => {
            return quote!(::core::compile_error!("a bare constant is a literal");)
        }
    };
    match (ty, v) {
        (LocalType::F32, _) => {
            quote!(__e.load_const(&::hao::dotnet::il::Const::R4(#toks as f32));)
        }
        (LocalType::F64, _) => {
            quote!(__e.load_const(&::hao::dotnet::il::Const::R8(#toks as f64));)
        }
        // A float literal with an integer target still narrows through the `as`.
        (LocalType::I64, Operand::Int(_)) => quote!(__e.ldc_i8(#toks);),
        (_, Operand::Int(_)) => quote!(__e.ldc_i4(#toks);),
        // A float literal assigned to an integer local: push `r8` (user error is
        // caught by the verifier rather than silently truncated here).
        (_, Operand::Float(_)) => {
            quote!(__e.load_const(&::hao::dotnet::il::Const::R8(#toks as f64));)
        }
        (_, Operand::Local(_) | Operand::Null | Operand::Const(_)) => unreachable!(),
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

fn emit_args(args: &[Arg], ctx: &GroupCtx) -> TokenStream {
    let mut out = TokenStream::new();
    for a in args {
        out.extend(match a {
            Arg::Local(id) => quote!(#id.load(__e);),
            Arg::Const(e) => quote!(__e.ldc_i4(#e);),
            Arg::Str(e) => quote!(__e.ldstr(#e);),
            Arg::Ref(id) => quote!(__e.ldloca(#id.index);),
            Arg::Null => quote!(__e.ldnull();),
            // `box x`: load the local, and `box` it when it is a value type (a
            // reference-typed local is already an `object`, so load it as-is).
            Arg::Box(id) => match ctx.box_type(id) {
                Some(t) => {
                    let tok = type_token_ref(t);
                    quote! { #id.load(__e); __e.box_(#tok); }
                }
                None => quote!(#id.load(__e);),
            },
            // `typeof(T)`: `ldtoken T; call Type.GetTypeFromHandle`.
            Arg::Typeof(t) => {
                let tok = type_token_ref(t.as_ref());
                quote! { __e.ldtoken(#tok); __e.call(__gettypefromhandle.clone()); }
            }
            // `boxed_params()`: the object[] of boxed params, left on the stack.
            Arg::BoxedParams => emit_boxed_params(ctx),
        });
    }
    out
}

/// Declares the local a `let` binds. Emitted right before the store of its
/// value, after the right-hand side, so `let x = x + 1;` reads the shadowed `x`
/// (declaring only reserves a slot; it emits no IL).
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
        ResultSource::Null => quote! { __e.ldnull(); __result.store(__e); },
        ResultSource::RecvCall { recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #conv __result.store(__e); }
        }
        ResultSource::Call { m, args } => {
            let a = emit_args(args, ctx);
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
            quote! { __e.ldstr(#s); #decl #dst.store(__e); }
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
            quote! { #call #decl #dst.store(__e); }
        }
        Stmt::LetCall { dst, ty, m, args } => {
            let decl = declare_local(dst, ty);
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call #decl #dst.store(__e); }
        }
        Stmt::LetNewObj {
            dst,
            ty,
            type_name,
            args,
        } => {
            // `new <Type>(args)` → `newobj` the group's constructor taking that
            // many arguments, resolved in the preamble (see `emit_new_objs`).
            let decl = declare_local(dst, ty);
            let a = emit_args(args, ctx);
            let call = emit_call(&new_obj_ident(&type_name.to_string(), args.len()));
            quote! { #a #call #decl #dst.store(__e); }
        }
        Stmt::LetRaw {
            dst,
            ty,
            binding,
            body,
        } => {
            let decl = declare_local(dst, ty);
            quote! {
                { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
                #decl #dst.store(__e);
            }
        }
        Stmt::LetArrayIndex { dst, ty, arr, idx } => {
            let decl = declare_local(dst, ty);
            let push = idx.emit_push();
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #decl #dst.store(__e); }
        }
        Stmt::LetArrayAlloc { dst, ty, n } => {
            let LocalType::Array(elem) = ty else {
                return quote! {
                    ::core::compile_error!("`array(n)` requires an array (`[T]`) local type");
                };
            };
            let decl = declare_local(dst, ty);
            let push = n.emit_push();
            let tok = type_token_ref(elem);
            quote! { #push __e.newarr(#tok); #decl #dst.store(__e); }
        }
        Stmt::LetBox { dst, ty, src } => {
            let decl = declare_local(dst, ty);
            let push = match ctx.box_type(src) {
                Some(t) => {
                    let tok = type_token_ref(t);
                    quote! { #src.load(__e); __e.box_(#tok); }
                }
                None => quote!(#src.load(__e);),
            };
            quote! { #push #decl #dst.store(__e); }
        }
        Stmt::LetCast {
            dst,
            ty,
            src,
            target,
            unbox,
        } => {
            let decl = declare_local(dst, ty);
            let tok = type_token_ref(target);
            let cast = if *unbox {
                quote!(__e.unbox_any(#tok);)
            } else {
                quote!(__e.castclass(#tok);)
            };
            quote! { #src.load(__e); #cast #decl #dst.store(__e); }
        }
        Stmt::LetTypeof { dst, ty, target } => {
            let decl = declare_local(dst, ty);
            let tok = type_token_ref(target);
            quote! {
                __e.ldtoken(#tok);
                __e.call(__gettypefromhandle.clone());
                #decl #dst.store(__e);
            }
        }
        Stmt::LetBoxedParams { dst, ty } => {
            let decl = declare_local(dst, ty);
            let seq = emit_boxed_params(ctx);
            quote! { #seq #decl #dst.store(__e); }
        }
        Stmt::InitArray {
            arr,
            type_name,
            field,
        } => {
            let push = arr.emit_push();
            let token = static_field_token_ident(type_name, field);
            quote! {
                #push
                __e.ldtoken(#token.clone());
                __e.call(__init_array.clone());
            }
        }
        Stmt::LetConst { dst, ty, v } => {
            let decl = declare_local(dst, ty);
            let push = emit_const(ty, v);
            quote! { #push #decl #dst.store(__e); }
        }
        Stmt::LetBinop { dst, ty, a, op, b } => {
            let decl = declare_local(dst, ty);
            let (pa, pb) = (a.emit_push(), b.emit_push());
            quote! { #pa #pb __e.op(::hao::dotnet::il::OpCode::#op); #decl #dst.store(__e); }
        }
        Stmt::LetField {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = field_token_ident(obj, field);
            quote! { #obj.load(__e); __e.ldfld(#token.clone()); #decl #dst.store(__e); }
        }
        Stmt::LetFieldAddr {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = field_token_ident(obj, field);
            quote! { #obj.load(__e); __e.ldflda(#token.clone()); #decl #dst.store(__e); }
        }
        Stmt::LetStaticField {
            dst,
            ty,
            type_name,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = static_field_token_ident(type_name, field);
            quote! { __e.ldsfld(#token.clone()); #decl #dst.store(__e); }
        }
        Stmt::StaticFieldStore {
            type_name,
            field,
            val,
        } => {
            let token = static_field_token_ident(type_name, field);
            let push = val.emit_push();
            quote! { #push __e.stsfld(#token.clone()); }
        }
        Stmt::StaticFieldStoreBinop {
            type_name,
            field,
            a,
            op,
            b,
        } => {
            let token = static_field_token_ident(type_name, field);
            let (pa, pb) = (a.emit_push(), b.emit_push());
            quote! {
                #pa #pb __e.op(::hao::dotnet::il::OpCode::#op);
                __e.stsfld(#token.clone());
            }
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
            let a = emit_args(args, ctx);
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
            match cond {
                // A single (possibly-negated-leaf lowers verbatim as the former
                // single-condition loop test: `cond; brfalse end`.
                Cond::Leaf(leaf) => {
                    let condtoks = emit_cond_value(leaf, ctx);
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
                // A composed condition short-circuits to the loop exit when false.
                _ => {
                    let mut n: u32 = 0;
                    let end = cond_label(&mut n);
                    let bf = emit_branch_if_false(cond, &end, ctx, &mut n);
                    quote! {{
                        let __continue = __e.label();
                        let #end = __e.label();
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
        // A bare leaf (or a negated leaf) keeps the former single-condition
        // lowering verbatim (`if_then`/`if_else`, or the `brtrue`-skip for `!`);
        // `&&`/`||` build a short-circuit branch chain instead.
        Stmt::If { cond, then, els } => match cond {
            Cond::Leaf(leaf) => emit_leaf_if(leaf, false, then, els, rty, leave, in_loop, ctx),
            Cond::Not(inner) if matches!(**inner, Cond::Leaf(_)) => {
                let Cond::Leaf(leaf) = &**inner else {
                    unreachable!()
                };
                emit_leaf_if(leaf, true, then, els, rty, leave, in_loop, ctx)
            }
            _ => emit_composed_if(cond, then, els, rty, leave, in_loop, ctx),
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
        Stmt::AssignRecvCall { x, recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #x.store(__e); }
        }
        Stmt::AssignCall { x, m, args } => {
            let a = emit_args(args, ctx);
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
            let boxing = autobox_for_object_array(arr, val, ctx);
            quote! { #arr.load(__e); #pi #pv #boxing #arr.store_elem(__e); }
        }
        Stmt::VoidRecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
        Stmt::VoidCall { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
    }
}

/// Emit the IL that pushes a leaf condition's truth value onto the stack (an
/// `i4` 0/1 for a comparison, or the raw call/local result for a truthiness
/// test). Shared by the single-condition lowering and the short-circuit chains.
fn emit_cond_value(cond: &IfCond, ctx: &GroupCtx) -> TokenStream {
    match cond {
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
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
        IfCond::IsInst { x, ty } => {
            let tok = type_token_ref(ty.as_ref());
            quote! { #x.load(__e); __e.isinst(#tok); }
        }
        IfCond::Truthy(x) => quote!(#x.load(__e);),
    }
}

/// The `box` to insert before a `store_elem` when storing into an `[object]`
/// array (`T == object`): the array holds references, so a value-type element is
/// boxed first. Empty for non-object arrays and reference/null values.
fn autobox_for_object_array(arr: &Ident, val: &Operand, ctx: &GroupCtx) -> TokenStream {
    let is_object_array = matches!(
        ctx.full_types.get(&arr.to_string()),
        Some(Some(LocalType::Array(inner))) if matches!(**inner, LocalType::Object)
    );
    if !is_object_array {
        return TokenStream::new();
    }
    let ty = match val {
        // A value-type local is boxed; a reference/ambiguous local is not.
        Operand::Local(x) => match ctx.box_type(x) {
            Some(t) => t.clone(),
            None => return TokenStream::new(),
        },
        Operand::Int(_) | Operand::Const(_) => LocalType::I32,
        Operand::Float(_) => LocalType::F64,
        Operand::Null => return TokenStream::new(),
    };
    let tok = type_token_ref(&ty);
    quote!(__e.box_(#tok);)
}

/// The former single-condition `if` lowering: a leaf (optionally negated by a
/// single `!`) via `if_then`/`if_else`, with `if !cond { t }` emitting the
/// `brtrue`-skip. Kept verbatim so a plain `if`/`else` emits identical IL.
#[allow(clippy::too_many_arguments)]
fn emit_leaf_if(
    leaf: &IfCond,
    not: bool,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &LocalType,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &GroupCtx,
) -> TokenStream {
    let t = emit_stmts(then, rty, leave, in_loop, ctx);
    let condtoks = emit_cond_value(leaf, ctx);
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
        // `if !cond { t }` — run `t` when the condition is false (brtrue skips it
        // when true/non-null), the mirror of `if_then`'s brfalse.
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

/// A fresh label ident for a short-circuit branch chain (`__cc_<n>`); unique per
/// `if`/`while`, so nested chains in the same block never collide.
fn cond_label(n: &mut u32) -> Ident {
    let id = format_ident!("__cc_{}", *n);
    *n += 1;
    id
}

/// Emit code that evaluates `cond` with short-circuit semantics and branches to
/// `target` when the whole condition is **false** (falling through when true).
fn emit_branch_if_false(cond: &Cond, target: &Ident, ctx: &GroupCtx, n: &mut u32) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brfalse, #target); }
        }
        Cond::Not(inner) => emit_branch_if_true(inner, target, ctx, n),
        // `l && r` false ⇐ either operand false: short-circuit on the first.
        Cond::And(l, r) => {
            let a = emit_branch_if_false(l, target, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l || r` false ⇐ both false: if `l` is true, skip past `r` (fall through
        // to the true continuation); otherwise test `r`.
        Cond::Or(l, r) => {
            let keep = cond_label(n);
            let a = emit_branch_if_true(l, &keep, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! {
                let #keep = __e.label();
                #a
                #b
                __e.mark(#keep);
            }
        }
    }
}

/// The dual of [`emit_branch_if_false`]: branch to `target` when `cond` is
/// **true**, falling through when false.
fn emit_branch_if_true(cond: &Cond, target: &Ident, ctx: &GroupCtx, n: &mut u32) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brtrue, #target); }
        }
        Cond::Not(inner) => emit_branch_if_false(inner, target, ctx, n),
        // `l || r` true ⇐ either operand true: short-circuit on the first.
        Cond::Or(l, r) => {
            let a = emit_branch_if_true(l, target, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l && r` true ⇐ both true: if `l` is false, skip past `r`; else test `r`.
        Cond::And(l, r) => {
            let skip = cond_label(n);
            let a = emit_branch_if_false(l, &skip, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! {
                let #skip = __e.label();
                #a
                #b
                __e.mark(#skip);
            }
        }
    }
}

/// A composed `if` (`&&`/`||`/`!`/parentheses): evaluate the condition with
/// short-circuit branches to an `else`/skip label, then the arm bodies.
#[allow(clippy::too_many_arguments)]
fn emit_composed_if(
    cond: &Cond,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &LocalType,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &GroupCtx,
) -> TokenStream {
    let t = emit_stmts(then, rty, leave, in_loop, ctx);
    let mut n: u32 = 0;
    let elsel = cond_label(&mut n);
    match els {
        None => {
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            quote! {{
                let #elsel = __e.label();
                #bf
                #t
                __e.mark(#elsel);
            }}
        }
        Some(els) => {
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            let endl = cond_label(&mut n);
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            quote! {{
                let #elsel = __e.label();
                let #endl = __e.label();
                #bf
                #t
                __e.branch(::hao::dotnet::il::OpCode::Br, #endl);
                __e.mark(#elsel);
                #e
                __e.mark(#endl);
            }}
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
            TypeKind::Sig => quote!(::core::clone::Clone::clone(&#expr)),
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
            Import::Method {
                name,
                kind,
                wk,
                method_args,
            } => {
                let arg_sigs: Vec<TokenStream> = method_args.iter().map(|a| a.type_sig()).collect();
                out.extend(emit_wk_method(name, kind, &quote!(#wk), &arg_sigs)?);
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
                // signatures and as the open of a `Name<Args>` local type. The
                // registry import references a nested type through its enclosing
                // type and makes a value type `valuetype`, so a struct local (a
                // `List<T>.Enumerator`) is called through its address.
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #type_name: ::hao::dotnet::signature::TypeSig =
                        ::hao::dotnet::entries::well_known::RegistryImport::import_into(#ty, __module)?;
                });
                let arg_sigs: Vec<TokenStream> = type_args.iter().map(|a| a.type_sig()).collect();
                for (m, kind, wk) in methods {
                    let gid = group_method_ident(&type_name.to_string(), &m.to_string());
                    if arg_sigs.is_empty() {
                        out.extend(emit_wk_method(&gid, kind, &quote!(#wk), &[])?);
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
    method_arg_sigs: &[TokenStream],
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
    // A generic method is imported instantiated (a `MethodSpec`).
    let import = if method_arg_sigs.is_empty() {
        quote!(__module.import_well_known_method(__wk)?)
    } else {
        quote!(__module.import_well_known_method_generic(__wk, &[], &[ #(#method_arg_sigs),* ])?)
    };
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name: ::hao::dotnet::il::ManagedMethod = {
            let __wk = #wk;
            ::hao::dotnet::il::ManagedMethod::new(
                #import,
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
    /// type name → every member its group imports, in order: `new <Type>(..)`
    /// picks the constructor among them by catalog call kind and arity.
    members: std::collections::HashMap<String, Vec<String>>,
    /// Every local/param → its declared [`LocalType`], so `box x` and the
    /// object-array auto-box can tell a value type from a reference. `None` marks
    /// a name declared with *different* types across disjoint scopes (e.g. a `v`
    /// reused as `object` in one `switch` case and `i64` in another): such a name
    /// is ambiguous, so it is never auto-boxed (its store keeps `stelem.ref`).
    full_types: std::collections::HashMap<String, Option<LocalType>>,
    /// The method's params, in order, for `boxed_params()`.
    params: Vec<(Ident, LocalType)>,
}

impl GroupCtx {
    /// The unambiguous value type to `box` a local of name `name` with, or `None`
    /// when the local is a reference, ambiguous, or unknown (so no `box`).
    fn box_type(&self, name: &Ident) -> Option<&LocalType> {
        match self.full_types.get(&name.to_string()) {
            Some(Some(t)) if boxes_as_value(t) => Some(t),
            _ => None,
        }
    }
}

impl GroupCtx {
    fn new(mb: &ManagedBody) -> Self {
        let mut groups = std::collections::HashSet::new();
        let mut members: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut add = |t: String, m: String| {
            if groups.insert((t.clone(), m.clone())) {
                members.entry(t).or_default().push(m);
            }
        };
        for im in &mb.imports {
            if let Import::Group {
                type_name, methods, ..
            } = im
            {
                for (m, _, _) in methods {
                    add(type_name.to_string(), m.to_string());
                }
            }
        }
        for (t, m) in &mb.bridged_groups {
            add(t.to_string(), m.to_string());
        }
        let mut local_types = std::collections::HashMap::new();
        for (name, ty) in &mb.params {
            note_named(name, ty, &mut local_types);
        }
        collect_stmts_local_types(&mb.body, &mut local_types);
        let mut full_types = std::collections::HashMap::new();
        for (name, ty) in &mb.params {
            note_full(name, ty, &mut full_types);
        }
        collect_full_local_types(&mb.body, &mut full_types);
        Self {
            groups,
            local_types,
            members,
            full_types,
            params: mb.params.clone(),
        }
    }
}

/// The `object[]` of every param, each boxed, left on the stack: `ldc.i4 n;
/// newarr object;` then per param `dup; ldc.i4 i; ldarg i; [box <type>];
/// stelem.ref`. Shared by `let a = boxed_params();` and the `boxed_params()` arg.
fn emit_boxed_params(ctx: &GroupCtx) -> TokenStream {
    let n = ctx.params.len() as i32;
    let obj_tok = type_token_ref(&LocalType::Object);
    let mut out = quote! { __e.ldc_i4(#n); __e.newarr(#obj_tok); };
    for (i, (_, pty)) in ctx.params.iter().enumerate() {
        let idx = i as i32;
        let arg = i as u16;
        let box_ = if boxes_as_value(pty) {
            let tok = type_token_ref(pty);
            quote!(__e.box_(#tok);)
        } else {
            TokenStream::new()
        };
        out.extend(quote! {
            __e.dup();
            __e.ldc_i4(#idx);
            __e.ldarg(#arg);
            #box_
            __e.stelem_ref();
        });
    }
    out
}

/// Records `dst: ty`, marking the name ambiguous (`None`) if it was already
/// recorded with a differently-boxing type. Only the boxability key matters, so
/// two `object` declarations agree while `object` vs `i64` conflict.
fn note_full(
    dst: &Ident,
    ty: &LocalType,
    map: &mut std::collections::HashMap<String, Option<LocalType>>,
) {
    let key = type_token_key(ty);
    match map.get(&dst.to_string()) {
        None => {
            map.insert(dst.to_string(), Some(ty.clone()));
        }
        Some(Some(prev)) if type_token_key(prev) == key => {}
        Some(_) => {
            map.insert(dst.to_string(), None);
        }
    }
}

/// Collects every `let`/`for` local's declared [`LocalType`] (recursing into
/// nested bodies), for `box`/auto-box value-vs-reference decisions.
fn collect_full_local_types(
    stmts: &[Stmt],
    map: &mut std::collections::HashMap<String, Option<LocalType>>,
) {
    let note = note_full;
    for s in stmts {
        match s {
            Stmt::LetStr { dst, ty, .. }
            | Stmt::LetRecvCall { dst, ty, .. }
            | Stmt::LetCall { dst, ty, .. }
            | Stmt::LetRaw { dst, ty, .. }
            | Stmt::LetArrayIndex { dst, ty, .. }
            | Stmt::LetArrayAlloc { dst, ty, .. }
            | Stmt::LetBox { dst, ty, .. }
            | Stmt::LetCast { dst, ty, .. }
            | Stmt::LetTypeof { dst, ty, .. }
            | Stmt::LetBoxedParams { dst, ty }
            | Stmt::LetConst { dst, ty, .. }
            | Stmt::LetBinop { dst, ty, .. }
            | Stmt::LetField { dst, ty, .. }
            | Stmt::LetFieldAddr { dst, ty, .. }
            | Stmt::LetStaticField { dst, ty, .. }
            | Stmt::Construct { dst, ty, .. }
            | Stmt::LetNewObj { dst, ty, .. } => note(dst, ty, map),
            Stmt::For { x, ty, body, .. } => {
                note(x, ty, map);
                collect_full_local_types(body, map);
            }
            Stmt::Loop { body } | Stmt::While { body, .. } => collect_full_local_types(body, map),
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_full_local_types(c, map);
                }
                collect_full_local_types(default, map);
            }
            Stmt::If { then, els, .. } => {
                collect_full_local_types(then, map);
                if let Some(e) = els {
                    collect_full_local_types(e, map);
                }
            }
            _ => {}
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
            | Stmt::LetFieldAddr { dst, ty, .. }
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
    let a = emit_args(args, ctx);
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
        // Clone the token rather than move it, so the same declared method can be
        // referenced by several bodies (and, for `dotnet_class!`, still flow into
        // the returned handle struct). Method tokens are cheap-`Clone` handles.
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::il::ManagedMethod =
                ::hao::dotnet::il::ManagedMethod::new(
                    ::core::clone::Clone::clone(&#expr),
                    #kind,
                );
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
            // A param may be loaded only via `ldarg` (e.g. by `boxed_params()`),
            // leaving its named local binding unused; the slot is still declared.
            #[allow(unused_variables)]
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
            | Stmt::LetFieldAddr { obj, field, .. }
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

/// Collect every `Type::Field` static read/write, so the preamble can pre-resolve
/// each static field token against the module.
fn collect_static_field_refs<'a>(stmts: &'a [Stmt], out: &mut Vec<(&'a Ident, &'a Ident)>) {
    for s in stmts {
        match s {
            Stmt::LetStaticField {
                type_name, field, ..
            }
            | Stmt::StaticFieldStore {
                type_name, field, ..
            }
            | Stmt::StaticFieldStoreBinop {
                type_name, field, ..
            }
            | Stmt::InitArray {
                type_name, field, ..
            } => {
                out.push((type_name, field));
            }
            Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
                collect_static_field_refs(body, out);
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_static_field_refs(c, out);
                }
                collect_static_field_refs(default, out);
            }
            Stmt::If { then, els, .. } => {
                collect_static_field_refs(then, out);
                if let Some(els) = els {
                    collect_static_field_refs(els, out);
                }
            }
            _ => {}
        }
    }
}

/// Collect every [`LocalType`] whose type token a form needs resolved in the
/// preamble (`box`/`newarr`/`as`/`as!`/`is`/object-array auto-box), keyed stably
/// so each is bound once. Walks nested bodies and `if`/`while` conditions.
fn collect_type_tokens(
    stmts: &[Stmt],
    ctx: &GroupCtx,
    out: &mut std::collections::BTreeMap<String, LocalType>,
) {
    let add = |out: &mut std::collections::BTreeMap<String, LocalType>, ty: &LocalType| {
        if let Some(k) = type_token_key(ty) {
            out.entry(k).or_insert_with(|| ty.clone());
        }
    };
    let add_box_local = |out: &mut std::collections::BTreeMap<String, LocalType>, id: &Ident| {
        if let Some(t) = ctx.box_type(id) {
            add(out, t);
        }
    };
    let add_boxed_params = |out: &mut std::collections::BTreeMap<String, LocalType>| {
        add(out, &LocalType::Object);
        for (_, pty) in &ctx.params {
            if boxes_as_value(pty) {
                add(out, pty);
            }
        }
    };
    let add_args = |out: &mut std::collections::BTreeMap<String, LocalType>, args: &[Arg]| {
        for a in args {
            match a {
                Arg::Box(id) => add_box_local(out, id),
                Arg::Typeof(t) => add(out, t.as_ref()),
                Arg::BoxedParams => add_boxed_params(out),
                _ => {}
            }
        }
    };
    let add_ifcond = |out: &mut std::collections::BTreeMap<String, LocalType>, c: &IfCond| match c {
        IfCond::IsInst { ty, .. } => add(out, ty.as_ref()),
        IfCond::RecvCall { args, .. } | IfCond::Call { args, .. } => add_args(out, args),
        _ => {}
    };
    fn add_cond(
        out: &mut std::collections::BTreeMap<String, LocalType>,
        c: &Cond,
        leaf: &impl Fn(&mut std::collections::BTreeMap<String, LocalType>, &IfCond),
    ) {
        match c {
            Cond::Leaf(l) => leaf(out, l),
            Cond::Not(inner) => add_cond(out, inner, leaf),
            Cond::And(a, b) | Cond::Or(a, b) => {
                add_cond(out, a, leaf);
                add_cond(out, b, leaf);
            }
        }
    }
    let add_result = |out: &mut std::collections::BTreeMap<String, LocalType>,
                      src: &ResultSource| match src {
        ResultSource::Call { args, .. } | ResultSource::RecvCall { args, .. } => {
            add_args(out, args)
        }
        _ => {}
    };
    for s in stmts {
        match s {
            Stmt::LetArrayAlloc {
                ty: LocalType::Array(inner),
                ..
            } => add(out, inner),
            Stmt::LetBox { src, .. } => add_box_local(out, src),
            Stmt::LetCast { target, .. } => add(out, target),
            Stmt::LetTypeof { target, .. } => add(out, target),
            Stmt::LetBoxedParams { .. } => add_boxed_params(out),
            Stmt::ArrayStore { arr, val, .. } => {
                let is_object_array = matches!(
                    ctx.full_types.get(&arr.to_string()),
                    Some(Some(LocalType::Array(inner))) if matches!(**inner, LocalType::Object)
                );
                if is_object_array {
                    match val {
                        Operand::Local(x) => add_box_local(out, x),
                        Operand::Int(_) | Operand::Const(_) => add(out, &LocalType::I32),
                        Operand::Float(_) => add(out, &LocalType::F64),
                        Operand::Null => {}
                    }
                }
            }
            Stmt::LetCall { args, .. }
            | Stmt::AssignCall { args, .. }
            | Stmt::VoidCall { args, .. }
            | Stmt::DiscardCall { args, .. }
            | Stmt::LetRecvCall { args, .. }
            | Stmt::AssignRecvCall { args, .. }
            | Stmt::VoidRecvCall { args, .. }
            | Stmt::DiscardRecvCall { args, .. }
            | Stmt::LetNewObj { args, .. } => add_args(out, args),
            Stmt::SetResult(src) | Stmt::ReturnValue(src) => add_result(out, src),
            Stmt::For { body, .. } | Stmt::Loop { body } => collect_type_tokens(body, ctx, out),
            Stmt::While { cond, body } => {
                add_cond(out, cond, &add_ifcond);
                collect_type_tokens(body, ctx, out);
            }
            Stmt::Switch { cases, default, .. } => {
                for c in cases {
                    collect_type_tokens(c, ctx, out);
                }
                collect_type_tokens(default, ctx, out);
            }
            Stmt::If { cond, then, els } => {
                add_cond(out, cond, &add_ifcond);
                collect_type_tokens(then, ctx, out);
                if let Some(e) = els {
                    collect_type_tokens(e, ctx, out);
                }
            }
            _ => {}
        }
    }
}

/// Whether any `typeof(T)` appears (as a `let` source or a call argument), so the
/// preamble imports `Type.GetTypeFromHandle`.
fn uses_typeof(stmts: &[Stmt]) -> bool {
    fn args(a: &[Arg]) -> bool {
        a.iter().any(|a| matches!(a, Arg::Typeof(_)))
    }
    fn ifcond(c: &IfCond) -> bool {
        matches!(c, IfCond::Call { args: a, .. } | IfCond::RecvCall { args: a, .. } if args(a))
    }
    fn cond(c: &Cond) -> bool {
        match c {
            Cond::Leaf(l) => ifcond(l),
            Cond::Not(x) => cond(x),
            Cond::And(a, b) | Cond::Or(a, b) => cond(a) || cond(b),
        }
    }
    fn result(src: &ResultSource) -> bool {
        matches!(src, ResultSource::Call { args: a, .. } | ResultSource::RecvCall { args: a, .. } if args(a))
    }
    stmts.iter().any(|s| match s {
        Stmt::LetTypeof { .. } => true,
        Stmt::LetCall { args: a, .. }
        | Stmt::AssignCall { args: a, .. }
        | Stmt::VoidCall { args: a, .. }
        | Stmt::DiscardCall { args: a, .. }
        | Stmt::LetRecvCall { args: a, .. }
        | Stmt::AssignRecvCall { args: a, .. }
        | Stmt::VoidRecvCall { args: a, .. }
        | Stmt::DiscardRecvCall { args: a, .. }
        | Stmt::LetNewObj { args: a, .. } => args(a),
        Stmt::SetResult(src) | Stmt::ReturnValue(src) => result(src),
        Stmt::For { body, .. } | Stmt::Loop { body } => uses_typeof(body),
        Stmt::While { cond: c, body } => cond(c) || uses_typeof(body),
        Stmt::If { cond: c, then, els } => {
            cond(c) || uses_typeof(then) || els.as_ref().is_some_and(|e| uses_typeof(e))
        }
        Stmt::Switch { cases, default, .. } => {
            cases.iter().any(|c| uses_typeof(c)) || uses_typeof(default)
        }
        _ => false,
    })
}

/// Whether any `init_array(..)` appears, so the preamble imports
/// `RuntimeHelpers.InitializeArray`.
fn uses_init_array(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::InitArray { .. } => true,
        Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::While { body, .. } => {
            uses_init_array(body)
        }
        Stmt::If { then, els, .. } => {
            uses_init_array(then) || els.as_ref().is_some_and(|e| uses_init_array(e))
        }
        Stmt::Switch { cases, default, .. } => {
            cases.iter().any(|c| uses_init_array(c)) || uses_init_array(default)
        }
        _ => false,
    })
}

/// The preamble that resolves bound locals' type signatures, `construct(..)`
/// ctors/fields, `obj.Field`/`Type::Field` and cast/box/`newarr` type tokens
/// against `__module` (fallible — `?`).
fn emit_preamble(mb: &ManagedBody, ctx: &GroupCtx) -> syn::Result<TokenStream> {
    let mut out = emit_new_objs(mb, ctx)?;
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

    // Static field tokens for every `Type::Field`, resolved on the bound type's
    // `TypeSig` (a `types`/`import` name): its `TypeDefOrRef` → full name →
    // `find_field` (an in-module type defines the field).
    let mut sfields = Vec::new();
    collect_static_field_refs(&mb.body, &mut sfields);
    let mut seen_static = std::collections::HashSet::new();
    for (type_name, field) in sfields {
        if !seen_static.insert((type_name.to_string(), field.to_string())) {
            continue;
        }
        let token = static_field_token_ident(type_name, field);
        let field_str = field.to_string();
        let type_str = type_name.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field> = {
                let __full = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#type_name)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "`{}` is not a class/value type, so it has no static field `{}`",
                        #type_str, #field_str,
                    )))?
                    .full_name();
                __module.find_field(&__full, #field_str).ok_or_else(|| {
                    ::hao::error::HaoError::NotFound(::std::format!(
                        "static field `{}` on `{}`", #field_str, __full,
                    ))
                })?
            };
        });
    }

    // Type tokens for `box`/`newarr`/`as`/`as!`/`is`/object-array auto-box: one
    // `MemberToken` per distinct type (a corlib type for a primitive, a bound
    // `TypeSig`'s `TypeDefOrRef` for a named type).
    let mut tt = std::collections::BTreeMap::new();
    collect_type_tokens(&mb.body, ctx, &mut tt);
    for (key, ty) in &tt {
        let id = type_token_ident(key);
        let resolve = type_token_resolve(ty).ok_or_else(|| {
            syn::Error::new(
                proc_macro2::Span::call_site(),
                "this type has no resolvable type token here (arrays, generics and \
                 `bind(T)` are not supported as a box/cast/`newarr` element)",
            )
        })?;
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #id: ::hao::dotnet::il::MemberToken = #resolve;
        });
    }

    // Well-known method tokens for the data-init forms, imported once when used.
    if uses_typeof(&mb.body) {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __gettypefromhandle: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::Type(
                        ::hao::dotnet::entries::well_known::TypeMethod::GetTypeFromHandle,
                    ),
                )?;
        });
    }
    if uses_init_array(&mb.body) {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __init_array: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::RuntimeHelpers(
                        ::hao::dotnet::entries::well_known::RuntimeHelpersMethod::InitializeArray,
                    ),
                )?;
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
    let mut sfields = Vec::new();
    collect_static_field_refs(&mb.body, &mut sfields);
    let result_bind = mb.result.bind_type().is_some();

    // Grouped-call resolution (`Type.M(..)` / `recv.M(..)` by the receiver's type).
    let ctx = GroupCtx::new(mb);
    // `box`/cast/`newarr`/auto-box type tokens also live in the fallible preamble.
    let mut type_tokens = std::collections::BTreeMap::new();
    collect_type_tokens(&mb.body, &ctx, &mut type_tokens);

    if !module_present
        && (uses_bind
            || result_bind
            || !refs.is_empty()
            || !constructs.is_empty()
            || !sfields.is_empty()
            || !type_tokens.is_empty()
            || !mb.imports.is_empty())
    {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "`import { .. }`, `bind(T)` parameters/results, `obj.Field`/`Type::Field` access, \
             `box`/`as`/`as!`/`is`/`array(..)` and `construct(..)` require a `module: <expr>` \
             (or a `dotnet_class!` method, which supplies one)",
        ));
    }

    let types = emit_type_decls(&mb.types);
    let methods = emit_method_decls(&mb.methods)?;
    let params = emit_params(&mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);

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
        let preamble = emit_preamble(mb, &ctx)?;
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
