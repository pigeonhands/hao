//! Statement lowering: blocks, `let`s, assignments, loops, returns and the other statement forms.

use proc_macro2::TokenStream;
use quote::quote;
use syn::Ident;

use super::super::model::{Cond, ResultSource, Stmt};
use super::super::typing::{binop_opcodes, emit_binop, push_operand};
use super::calls::{
    autobox_for_object_array, emit_args, emit_array_length, emit_boxed_params, emit_call,
    emit_construct, emit_recv_call,
};
use super::cond::{
    cond_label, emit_branch_if_false, emit_composed_if, emit_cond_value, emit_leaf_if,
};
use super::ctx::LowerCtx;
use super::idents::new_obj_ident;
use crate::type_token::{Primitive, TypeToken};

/// Declares the local a `let` binds. Emitted right before the store of its
/// value, after the right-hand side, so `let x = x + 1;` reads the shadowed `x`
/// (declaring only reserves a slot; it emits no IL).
fn declare_local(dst: &Ident, ty: &TypeToken) -> TokenStream {
    let sig = ty.type_sig();
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
    }
}

/// Push a [`ResultSource`] and store it into the `__result` slot, applying the
/// return type's conversion. Shared by `result = <source>;` (store only) and
/// `return <source>;` (store, then branch to the epilogue).
fn emit_result_store(src: &ResultSource, conv: &TokenStream, ctx: &LowerCtx) -> TokenStream {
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

/// Lower one block: a nested scope whose `let`s become visible to the
/// statements after them. `in_loop` is true when these statements are
/// (transitively) inside a `for`/`while`/`loop` body, so `continue;` has a
/// `__continue` label to branch to.
pub(super) fn emit_stmts(
    stmts: &[Stmt],
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    ctx.scope.nested(|| {
        let mut out = TokenStream::new();
        for s in stmts {
            out.extend(emit_stmt(s, rty, leave, in_loop, ctx));
            // Declared after its right-hand side is lowered, so the RHS still
            // sees a shadowed outer local of the same name.
            if let Some((dst, ty)) = s.declared_local() {
                ctx.scope.declare(dst, ty);
            }
        }
        out
    })
}

fn emit_stmt(
    s: &Stmt,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let conv = rty.result_conv();
    match s {
        Stmt::LetStr { dst, ty, s } => {
            let decl = declare_local(dst, ty);
            quote! { __e.ldstr(#s); #decl #dst.store(__e); }
        }
        Stmt::LetLen { dst, arr } => emit_array_length(dst, arr),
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
            let entry = (type_name.clone(), args.len());
            let mut needs = ctx.needs.borrow_mut();
            if !needs.new_objs.contains(&entry) {
                needs.new_objs.push(entry);
            }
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
            let push = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #decl #dst.store(__e); }
        }
        Stmt::LetArrayAlloc { dst, ty, n } => {
            let TypeToken::Array(elem) = ty else {
                return quote! {
                    ::core::compile_error!("`array(n)` requires an array (`[T]`) local type");
                };
            };
            let decl = declare_local(dst, ty);
            let push = push_operand(n, Some(Primitive::I32));
            let tok = ctx.type_token(elem);
            quote! { #push __e.newarr(#tok); #decl #dst.store(__e); }
        }
        Stmt::LetBox { dst, ty, src } => {
            let decl = declare_local(dst, ty);
            let push = ctx.load_boxed(src);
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
            let tok = ctx.type_token(target);
            let cast = if *unbox {
                quote!(__e.unbox_any(#tok);)
            } else {
                quote!(__e.castclass(#tok);)
            };
            quote! { #src.load(__e); #cast #decl #dst.store(__e); }
        }
        Stmt::LetTypeof { dst, ty, target } => {
            let decl = declare_local(dst, ty);
            ctx.uses_type_of();
            let tok = ctx.type_token(target);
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
            let push = push_operand(arr, None);
            let token = ctx.static_field_token(type_name, field);
            ctx.needs.borrow_mut().init_array = true;
            quote! {
                #push
                __e.ldtoken(#token);
                __e.call(__init_array.clone());
            }
        }
        Stmt::LetConst { dst, ty, v } => {
            let decl = declare_local(dst, ty);
            let push = push_operand(v, ty.primitive());
            quote! { #push #decl #dst.store(__e); }
        }
        Stmt::LetBinop { dst, ty, a, op, b } => {
            let decl = declare_local(dst, ty);
            let value = emit_binop(&ctx.scope, a, *op, b, ty.primitive());
            quote! { #value #decl #dst.store(__e); }
        }
        Stmt::LetField {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            // `arr.Length` on an array local is its length (`ldlen`); on a bound
            // object it is an ordinary field named `Length`.
            if field == "Length" && ctx.element_type(obj).is_some() {
                return emit_array_length(dst, obj);
            }
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldfld(#token); #decl #dst.store(__e); }
        }
        Stmt::LetFieldAddr {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldflda(#token); #decl #dst.store(__e); }
        }
        Stmt::LetStaticField {
            dst,
            ty,
            type_name,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = ctx.static_field_token(type_name, field);
            quote! { __e.ldsfld(#token); #decl #dst.store(__e); }
        }
        Stmt::StaticFieldStore {
            type_name,
            field,
            val,
        } => {
            let token = ctx.static_field_token(type_name, field);
            let push = push_operand(val, None);
            quote! { #push __e.stsfld(#token); }
        }
        Stmt::StaticFieldStoreBinop {
            type_name,
            field,
            a,
            op,
            b,
        } => {
            let token = ctx.static_field_token(type_name, field);
            let value = emit_binop(&ctx.scope, a, *op, b, None);
            quote! { #value __e.stsfld(#token); }
        }
        Stmt::FieldStore { obj, field, val } => {
            let token = ctx.field_token(s, obj, field);
            let push = push_operand(val, None);
            quote! { #obj.load_receiver(__e); #push __e.stfld(#token); }
        }
        Stmt::FieldStoreBinop {
            obj,
            field,
            a,
            op,
            b,
        } => {
            let token = ctx.field_token(s, obj, field);
            let value = emit_binop(&ctx.scope, a, *op, b, None);
            quote! { #obj.load_receiver(__e); #value __e.stfld(#token); }
        }
        Stmt::Construct { dst, ty, value } => emit_construct(s, dst, ty, value, ctx),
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
            let push = push_operand(src, ctx.scope.primitive(x));
            quote! { #push #x.store(__e); }
        }
        // Loops are emitted manually (not via `Emitter::while_loop`) so each has a
        // `__continue` label a nested `continue;` can branch to. Block-scoped, so
        // nested loops' `__continue`/`__idx` shadow correctly. A `for`'s
        // `__continue` precedes the index bump, so `continue;` still advances.
        Stmt::For { x, ty, arr, body } => {
            let xdecl = ty.type_sig();
            let b = ctx.scope.nested(|| {
                ctx.scope.declare(x, ty.clone());
                emit_stmts(body, rty, leave, true, ctx)
            });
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
                #arr.load_elem(__e);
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
                Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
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
            let push = push_operand(idx, Some(Primitive::I32));
            let labels = cases.iter().map(|_| quote!(__e.label()));
            let dflt = emit_stmts(default, rty, leave, in_loop, ctx);
            let arms: Vec<TokenStream> = cases
                .iter()
                .enumerate()
                .map(|(i, case)| {
                    let body = emit_stmts(case, rty, leave, in_loop, ctx);
                    quote! {
                        __e.mark(__cases[#i]);
                        #body
                        __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                    }
                })
                .collect();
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
            Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
                emit_composed_if(cond, then, els, rty, leave, in_loop, ctx)
            }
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
            let push = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #x.store(__e); }
        }
        Stmt::AssignBinop { x, a, op, b } => {
            let value = emit_binop(&ctx.scope, a, *op, b, ctx.scope.primitive(x));
            quote! { #value #x.store(__e); }
        }
        Stmt::Compound { x, op, b } => {
            let ty = ctx.scope.primitive(x);
            let push = push_operand(
                b,
                if op.is_shift() {
                    Some(Primitive::I32)
                } else {
                    ty
                },
            );
            let code = binop_opcodes(*op, ty);
            quote! { #x.load(__e); #push #code #x.store(__e); }
        }
        Stmt::ArrayStore { arr, idx, val } => {
            let element = ctx.element_type(arr);
            let pi = push_operand(idx, Some(Primitive::I32));
            let pv = push_operand(val, element.as_ref().and_then(TypeToken::primitive));
            let boxing = autobox_for_object_array(element.as_ref(), val, ctx);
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
