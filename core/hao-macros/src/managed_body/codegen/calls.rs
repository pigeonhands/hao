//! Call, construction and array helpers shared by statement lowering.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Expr, Ident};

use super::super::model::{Arg, Operand, Stmt};
use super::ctx::{ConstructNeed, LowerCtx};
use super::idents::{
    boxes_as_value, construct_ctor_ident, construct_fields_ident, construct_sig_ident, group_key,
    group_method_ident,
};
use crate::type_token::{Primitive, TypeToken};

pub(super) fn emit_args(args: &[Arg], ctx: &LowerCtx) -> TokenStream {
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
            Arg::Box(id) => ctx.load_boxed(id),
            // `typeof(T)`: `ldtoken T; call Type.GetTypeFromHandle`.
            Arg::Typeof(t) => {
                ctx.uses_type_of();
                let tok = ctx.type_token(t.as_ref());
                quote! { __e.ldtoken(#tok); __e.call(__gettypefromhandle.clone()); }
            }
            // `boxed_params()`: the object[] of boxed params, left on the stack.
            Arg::BoxedParams => emit_boxed_params(ctx),
        });
    }
    out
}

pub(super) fn emit_call(m: &Ident) -> TokenStream {
    quote!(#m.emit_call(__e);)
}

/// `let dst: i32 = len(arr);` / `arr.Length` — `ldlen; conv.i4`.
pub(super) fn emit_array_length(dst: &Ident, arr: &Ident) -> TokenStream {
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
        #arr.load(__e);
        __e.op(::hao::dotnet::il::OpCode::Ldlen).op(::hao::dotnet::il::OpCode::Conv_I4);
        #dst.store(__e);
    }
}

/// `let dst: bind(T) = new(<value>);` — `newobj` the type's parameterless
/// constructor (`initobj` for a value type), then `stfld` each (constant) field
/// of `value.dotnet_object()`.
pub(super) fn emit_construct(
    s: &Stmt,
    dst: &Ident,
    ty: &TypeToken,
    value: &Expr,
    ctx: &LowerCtx,
) -> TokenStream {
    let Some(owner) = ty.bind_type() else {
        ctx.error(dst.span(), "`new(..)` requires a `bind(T)` target type");
        return TokenStream::new();
    };
    let id = ctx.stmt_id(s);
    ctx.needs.borrow_mut().constructs.push(ConstructNeed {
        id,
        owner: owner.clone(),
        is_ensure: ty.is_ensure(),
        value: value.clone(),
    });
    let sig = construct_sig_ident(id);
    let ctor = construct_ctor_ident(id);
    let cfields = construct_fields_ident(id);
    quote! {
        #[allow(non_snake_case)]
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig.clone());
        match &#ctor {
            ::core::option::Option::Some(__ctor) => {
                __e.newobj(__ctor.clone());
                #dst.store(__e);
            }
            ::core::option::Option::None => {
                __e.ldloca(#dst.index);
                __e.initobj(::hao::dotnet::il::MemberToken::from(
                    ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#sig)
                        .expect("a bound value type has a type reference")
                        .clone(),
                ));
            }
        }
        for (__f, __c) in &#cfields {
            #dst.load_receiver(__e);
            __e.load_const(__c);
            __e.stfld(__f.clone());
        }
    }
}

/// The `box` to insert before a `store_elem` when storing into an `[object]`
/// array: the array holds references, so a value-type element is boxed first.
/// Empty for non-object arrays and reference/null values.
pub(super) fn autobox_for_object_array(
    element: Option<&TypeToken>,
    val: &Operand,
    ctx: &LowerCtx,
) -> TokenStream {
    if !matches!(element, Some(TypeToken::Primitive(Primitive::Object))) {
        return TokenStream::new();
    }
    let ty = match val {
        // A value-type local is boxed; a reference/unknown local is not.
        Operand::Local(x) => match ctx.box_type(x) {
            Some(t) => t,
            None => return TokenStream::new(),
        },
        Operand::Int(_) | Operand::Const(_) => TypeToken::Primitive(Primitive::I32),
        Operand::Float(_) => TypeToken::Primitive(Primitive::F64),
        Operand::Null => return TokenStream::new(),
    };
    let tok = ctx.type_token(&ty);
    quote!(__e.box_(#tok);)
}

/// A receiver-method call, resolved three ways:
/// - `(recv, m)` is a grouped `(type, method)` → `recv` names the type; emit the
///   grouped method with no receiver (a type-qualified static call).
/// - else `recv`'s declared type in scope has a grouped method `m` → emit it and
///   load the receiver (a grouped instance call, resolved by the receiver's type).
/// - else → the flat method `m`, receiver loaded (a non-group / inherited call).
pub(super) fn emit_recv_call(recv: &Ident, m: &Ident, args: &[Arg], ctx: &LowerCtx) -> TokenStream {
    let a = emit_args(args, ctx);
    let (recv_s, m_s) = (recv.to_string(), m.to_string());
    let declared = ctx.scope.lookup(recv);
    if declared.is_none() && ctx.groups.contains(&(recv_s.clone(), m_s.clone())) {
        let call = emit_call(&group_method_ident(&recv_s, &m_s));
        return quote! { #a #call };
    }
    if let Some(t) = declared.as_ref().and_then(group_key) {
        if ctx.groups.contains(&(t.clone(), m_s.clone())) {
            let call = emit_call(&group_method_ident(&t, &m_s));
            return quote! { #recv.load_receiver(__e); #a #call };
        }
    }
    let call = emit_call(m);
    quote! { #recv.load_receiver(__e); #a #call }
}

/// The `object[]` of every param, each boxed, left on the stack: `ldc.i4 n;
/// newarr object;` then per param `dup; ldc.i4 i; ldarg i; [box <type>];
/// stelem.ref`. Shared by `let a = boxed_params();` and the `boxed_params()` arg.
pub(super) fn emit_boxed_params(ctx: &LowerCtx) -> TokenStream {
    let n = ctx.params.len() as i32;
    let obj_tok = ctx.type_token(&TypeToken::Primitive(Primitive::Object));
    let mut out = quote! { __e.ldc_i4(#n); __e.newarr(#obj_tok); };
    for (i, (_, pty)) in ctx.params.iter().enumerate() {
        let idx = i as i32;
        let arg = i as u16 + u16::from(ctx.has_this);
        let box_ = if boxes_as_value(pty) {
            let tok = ctx.type_token(pty);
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
