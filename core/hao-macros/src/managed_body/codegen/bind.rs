//! `<target> = <rhs>;` lowering: the target contributes what goes around the
//! value (a receiver or array load before it; the store, `pop` or nothing after
//! it), the right-hand side pushes the value itself.

use proc_macro2::TokenStream;
use quote::quote;

use super::super::model::{Operand, Rhs, Stmt, Target};
use super::super::typing::{emit_binop, push_operand};
use super::calls::{
    autobox_for_object_array, emit_args, emit_array_length, emit_boxed_params, emit_call,
    emit_recv_call,
};
use super::ctx::LowerCtx;
use super::idents::new_obj_ident;
use super::stmt::declare_local;
use crate::type_token::{Primitive, TypeToken};

/// Lower `target = rhs`, the statement `s` (which names its field tokens).
pub(super) fn emit_bind(s: &Stmt, target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> TokenStream {
    let (before, after) = emit_target(s, target, rhs, ctx);
    let value = emit_rhs(s, target, rhs, ctx);
    quote! { #before #value #after }
}

/// The type a literal right-hand side is loaded at (and a binary operation of
/// untyped operands computes in): the declared type of the destination when
/// the macro knows it.
fn expected_type(target: &Target, ctx: &LowerCtx) -> Option<Primitive> {
    match target {
        Target::Let { ty, .. } => ty.primitive(),
        Target::Local(x) => ctx.scope.primitive(x),
        Target::Elem { arr, .. } => ctx
            .element_type(arr)
            .as_ref()
            .and_then(TypeToken::primitive),
        // The field's type is only known once its token resolves.
        Target::Field { .. } | Target::Static { .. } => None,
        // Computed as an `int32`, then converted to the result type.
        Target::Result => None,
        Target::Discard | Target::Effect => None,
    }
}

/// What a target emits before and after the pushed value of `rhs`.
fn emit_target(s: &Stmt, target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> (TokenStream, TokenStream) {
    match target {
        Target::Let { dst, ty } => {
            let decl = declare_local(dst, ty);
            (TokenStream::new(), quote! { #decl #dst.store(__e); })
        }
        Target::Local(x) => (TokenStream::new(), quote! { #x.store(__e); }),
        Target::Field { obj, field } => {
            let token = ctx.field_token(s, obj, field);
            (
                quote! { #obj.load_receiver(__e); },
                quote! { __e.stfld(#token); },
            )
        }
        Target::Static { type_name, field } => {
            let token = ctx.static_field_token(type_name, field);
            (TokenStream::new(), quote! { __e.stsfld(#token); })
        }
        Target::Elem { arr, idx } => {
            let index = push_operand(idx, Some(Primitive::I32));
            // An `[object]` array holds references: a value-type operand is boxed.
            let boxing = match rhs {
                Rhs::Operand(value) => {
                    autobox_for_object_array(ctx.element_type(arr).as_ref(), value, ctx)
                }
                Rhs::Binop { .. }
                | Rhs::Index { .. }
                | Rhs::Field { .. }
                | Rhs::FieldAddr { .. }
                | Rhs::Static { .. }
                | Rhs::Call { .. }
                | Rhs::NewObj { .. }
                | Rhs::Str(_)
                | Rhs::Len(_)
                | Rhs::Alloc(_)
                | Rhs::Box(_)
                | Rhs::Cast { .. }
                | Rhs::Typeof(_)
                | Rhs::BoxedParams
                | Rhs::Raw { .. } => TokenStream::new(),
            };
            (
                quote! { #arr.load(__e); #index },
                quote! { #boxing #arr.store_elem(__e); },
            )
        }
        Target::Result => {
            let conv = match rhs {
                Rhs::Operand(Operand::Null) => TokenStream::new(),
                _ => ctx.result.result_conv(),
            };
            (TokenStream::new(), quote! { #conv __result.store(__e); })
        }
        Target::Discard => (TokenStream::new(), quote! { __e.pop(); }),
        Target::Effect => (TokenStream::new(), TokenStream::new()),
    }
}

/// Push the value of `rhs`, to be consumed by `target`.
fn emit_rhs(s: &Stmt, target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> TokenStream {
    let expected = expected_type(target, ctx);
    match rhs {
        Rhs::Operand(operand) => push_operand(operand, expected),
        Rhs::Binop { a, op, b } => emit_binop(&ctx.scope, a, *op, b, expected),
        Rhs::Index { arr, idx } => {
            let index = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #index #arr.load_elem(__e); }
        }
        Rhs::Field { obj, field } => {
            // `arr.Length` on an array local is its length (`ldlen`); on a bound
            // object it is an ordinary field named `Length`.
            if field == "Length" && ctx.element_type(obj).is_some() {
                return emit_array_length(obj);
            }
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldfld(#token); }
        }
        Rhs::FieldAddr { obj, field } => {
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldflda(#token); }
        }
        Rhs::Static { type_name, field } => {
            let token = ctx.static_field_token(type_name, field);
            quote! { __e.ldsfld(#token); }
        }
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
        Rhs::Str(text) => quote! { __e.ldstr(#text); },
        Rhs::Len(arr) => emit_array_length(arr),
        Rhs::Alloc(count) => {
            let Target::Let { ty, .. } = target else {
                return alloc_needs_array_type();
            };
            let TypeToken::Array(element) = &**ty else {
                return alloc_needs_array_type();
            };
            let push = push_operand(count, Some(Primitive::I32));
            let token = ctx.type_token(element);
            quote! { #push __e.newarr(#token); }
        }
        Rhs::Box(x) => ctx.load_boxed(x),
        Rhs::Cast { src, target, unbox } => {
            let token = ctx.type_token(target);
            if *unbox {
                quote! { #src.load(__e); __e.unbox_any(#token); }
            } else {
                quote! { #src.load(__e); __e.castclass(#token); }
            }
        }
        Rhs::Typeof(ty) => {
            ctx.uses_type_of();
            let token = ctx.type_token(ty);
            quote! { __e.ldtoken(#token); __e.call(__gettypefromhandle.clone()); }
        }
        Rhs::BoxedParams => emit_boxed_params(ctx),
        Rhs::Raw { binding, body } => quote! {
            { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
        },
    }
}

fn alloc_needs_array_type() -> TokenStream {
    quote! { ::core::compile_error!("`array(n)` requires an array (`[T]`) local type"); }
}
