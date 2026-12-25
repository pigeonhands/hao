//! `<target> = <rhs>;` lowering: the target contributes what goes around the
//! value (a receiver or array load before it; the store, `pop` or nothing after
//! it), the right-hand side pushes the value itself.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::Ident;

use super::super::model::{Operand, Rhs, Stmt, Target};
use super::super::typing::{binop_types, emit_binop, push_operand};
use super::calls::{emit_args, emit_array_length, emit_boxed_params, emit_call, emit_recv_call};
use super::ctx::LowerCtx;
use super::idents::{boxes_as_value, new_obj_ident};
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
fn expected_type(target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> Option<Primitive> {
    match target {
        // A `const <expr>` is an `int32`, converted to the result type afterwards.
        Target::Result(_) => match rhs {
            Rhs::Operand(Operand::Const(_)) => None,
            _ => ctx.result.primitive(),
        },
        Target::Let { ty, .. } => ty.primitive(),
        Target::Local(x) => ctx.scope.primitive(x),
        Target::Elem { arr, .. } => ctx
            .element_type(arr)
            .as_ref()
            .and_then(TypeToken::primitive),
        Target::Deref(pointer) => ctx.pointee(pointer).and_then(|ty| ty.primitive()),
        // The field's type is only known once its token resolves.
        Target::Field { .. } | Target::Static { .. } => None,
        Target::Discard | Target::Effect => None,
    }
}

/// What a target emits before and after the pushed value of `rhs`.
fn emit_target(s: &Stmt, target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> (TokenStream, TokenStream) {
    match target {
        Target::Let { dst, ty } => {
            let decl = declare_local(dst, ty, ctx);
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
            // An `[object]` array holds references: a value type is boxed.
            let boxing = match ctx.element_type(arr) {
                Some(TypeToken::Primitive(Primitive::Object)) => {
                    box_pushed_value(rhs, arr.span(), ctx)
                }
                Some(_) | None => TokenStream::new(),
            };
            (
                quote! { #arr.load(__e); #index },
                quote! { #boxing #arr.store_elem(__e); },
            )
        }
        Target::Deref(pointer) => {
            let pointee = ctx.pointee_sig(pointer);
            (
                quote! { #pointer.load(__e); },
                quote! { __e.store_indirect(&#pointee); },
            )
        }
        Target::Result(span) => {
            if matches!(ctx.result, TypeToken::Void) {
                ctx.error(
                    *span,
                    "cannot give a return value: the result type is `()` — add a \
                     `result: <type>` (and for `il_emit!`, match the patched method's \
                     return type)",
                );
            }
            let conv = if is_literal(rhs) {
                TokenStream::new()
            } else {
                ctx.result
                    .result_conv(pushed_type(rhs, ctx).and_then(|ty| ty.primitive()))
            };
            (TokenStream::new(), quote! { #conv __result.store(__e); })
        }
        Target::Discard => (TokenStream::new(), quote! { __e.pop(); }),
        Target::Effect => (TokenStream::new(), TokenStream::new()),
    }
}

/// Push the value of `rhs`, to be consumed by `target`.
fn emit_rhs(s: &Stmt, target: &Target, rhs: &Rhs, ctx: &LowerCtx) -> TokenStream {
    let expected = expected_type(target, rhs, ctx);
    match rhs {
        Rhs::Operand(operand) => push_operand(operand, expected),
        Rhs::Binop { a, op, b } => emit_binop(&ctx.scope, a, *op, b, expected),
        Rhs::Index { arr, idx } => {
            let index = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #index #arr.load_elem(__e); }
        }
        Rhs::Field { obj, field } => {
            if is_array_length(obj, field, ctx) {
                return emit_array_length(obj);
            }
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldfld(#token); }
        }
        Rhs::FieldAddr { obj, field } => {
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldflda(#token); }
        }
        Rhs::Deref(pointer) => {
            let pointee = ctx.pointee_sig(pointer);
            quote! { #pointer.load(__e); __e.load_indirect(&#pointee); }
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
            let call = emit_call(&ctx.import_binding(m));
            quote! { #a #call }
        }
        Rhs::NewObj { type_name, args } => {
            // `new <Type>(args)` → `newobj` the group's constructor taking that
            // many arguments, resolved in the preamble (see `emit_new_objs`).
            let a = emit_args(args, ctx);
            let entry = (type_name.clone(), args.len());
            ctx.needs_module(type_name.span());
            let mut needs = ctx.needs.borrow_mut();
            if !needs.new_objs.contains(&entry) {
                needs.new_objs.push(entry);
            }
            let call = emit_call(&new_obj_ident(&type_name.to_string(), args.len()));
            quote! { #a #call }
        }
        Rhs::Str(text) => quote! { __e.ldstr(#text); },
        Rhs::Len(arr) => emit_array_length(arr),
        Rhs::Alloc(count, span) => {
            let Target::Let { ty, .. } = target else {
                return alloc_needs_array_type(*span, ctx);
            };
            let TypeToken::Array(element) = &**ty else {
                return alloc_needs_array_type(*span, ctx);
            };
            let push = push_operand(count, Some(Primitive::I32));
            let token = ctx.type_token(element, *span);
            quote! { #push __e.newarr(#token); }
        }
        Rhs::Box(x) => ctx.load_boxed(x),
        Rhs::Cast { src, target, unbox } => {
            if let (true, Some(from), Some(to)) =
                (*unbox, ctx.scope.primitive(src), target.primitive())
            {
                if from.is_value_type() && to.is_value_type() {
                    if to == Primitive::Bool && from != Primitive::Bool {
                        ctx.error(
                            src.span(),
                            "a number is not cast to `bool`; compare it with 0",
                        );
                    }
                    let convert = to.convert_from(from);
                    return quote! { #src.load(__e); #convert };
                }
            }
            let token = ctx.type_token(target, src.span());
            if *unbox {
                quote! { #src.load(__e); __e.unbox_any(#token); }
            } else {
                quote! { #src.load(__e); __e.castclass(#token); }
            }
        }
        Rhs::Typeof(ty, span) => {
            ctx.uses_type_of(*span);
            let token = ctx.type_token(ty, *span);
            quote! { __e.ldtoken(#token); __e.call(__gettypefromhandle.clone()); }
        }
        Rhs::BoxedParams(span) => emit_boxed_params(*span, ctx),
        Rhs::Raw { binding, body } => quote! {
            { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
        },
    }
}

/// Whether `rhs` is loaded directly at its destination's type.
fn is_literal(rhs: &Rhs) -> bool {
    matches!(
        rhs,
        Rhs::Operand(Operand::Int(_) | Operand::Float(_) | Operand::Null)
    )
}

/// The `box` turning the value `rhs` just pushed into an object reference; empty
/// when it already is one, or when its type is unknown here (see
/// [`pushed_type`]).
fn box_pushed_value(rhs: &Rhs, span: Span, ctx: &LowerCtx) -> TokenStream {
    match pushed_type(rhs, ctx).filter(boxes_as_value) {
        Some(ty) => {
            let token = ctx.type_token(&ty, span);
            quote! { __e.box_(#token); }
        }
        None => TokenStream::new(),
    }
}

/// The type of the value `rhs` pushes, when the macro can tell. What a call
/// returns and the type of a field are only known to their resolved tokens.
fn pushed_type(rhs: &Rhs, ctx: &LowerCtx) -> Option<TypeToken> {
    let int32 = TypeToken::Primitive(Primitive::I32);
    match rhs {
        Rhs::Operand(Operand::Local(x)) => ctx.scope.lookup(x),
        Rhs::Operand(Operand::Int(_) | Operand::Const(_)) => Some(int32),
        Rhs::Operand(Operand::Float(_)) => Some(TypeToken::Primitive(Primitive::F64)),
        Rhs::Operand(Operand::Null) => None,
        Rhs::Binop { op, .. } if op.is_comparison() => Some(int32),
        Rhs::Binop { a, op, b } => {
            let (operand, _, _) = binop_types(&ctx.scope, a, *op, b, None);
            Some(operand.map_or(int32, TypeToken::Primitive))
        }
        Rhs::Index { arr, .. } => ctx.element_type(arr),
        Rhs::Deref(pointer) => ctx.pointee(pointer),
        Rhs::Len(_) => Some(int32),
        Rhs::Field { obj, field } => is_array_length(obj, field, ctx).then_some(int32),
        Rhs::Cast {
            target,
            unbox: true,
            ..
        } => Some((**target).clone()),
        Rhs::Cast { unbox: false, .. }
        | Rhs::FieldAddr { .. }
        | Rhs::Static { .. }
        | Rhs::Call { .. }
        | Rhs::NewObj { .. }
        | Rhs::Str(_)
        | Rhs::Alloc(..)
        | Rhs::Box(_)
        | Rhs::Typeof(..)
        | Rhs::BoxedParams(_)
        | Rhs::Raw { .. } => None,
    }
}

/// `arr.Length` on an array local is its length (`ldlen`); on a bound object it
/// is an ordinary field named `Length`.
fn is_array_length(obj: &Ident, field: &Ident, ctx: &LowerCtx) -> bool {
    field == "Length" && ctx.element_type(obj).is_some()
}

fn alloc_needs_array_type(span: Span, ctx: &LowerCtx) -> TokenStream {
    ctx.error(span, "`array(n)` requires an array (`[T]`) local type");
    TokenStream::new()
}
