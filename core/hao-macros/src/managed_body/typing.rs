//! Type-directed lowering: the lexical scope of declared locals, and the
//! opcodes / literal loads that depend on an operand's type (`ldc.i8` beside an
//! `i64`, `div.un` on unsigned operands, unordered float compares).

use std::cell::RefCell;
use std::collections::HashMap;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

use super::model::{BinOp, Operand};
use crate::type_token::{LiteralWidth, Primitive, TypeToken};

/// The locals in scope while lowering: a stack of blocks, innermost last. A
/// `let` is visible from the next statement to the end of its block, and
/// shadows an outer local of the same name.
#[derive(Default)]
pub(super) struct Scope {
    blocks: RefCell<Vec<HashMap<String, TypeToken>>>,
}

impl Scope {
    /// Run `f` inside a fresh nested block.
    pub(super) fn nested<R>(&self, f: impl FnOnce() -> R) -> R {
        self.blocks.borrow_mut().push(HashMap::new());
        let out = f();
        self.blocks.borrow_mut().pop();
        out
    }

    /// Declare `name: ty` in the innermost block.
    pub(super) fn declare(&self, name: &Ident, ty: TypeToken) {
        let mut blocks = self.blocks.borrow_mut();
        if blocks.is_empty() {
            blocks.push(HashMap::new());
        }
        blocks
            .last_mut()
            .expect("a block was just ensured")
            .insert(name.to_string(), ty);
    }

    /// The declared type of the innermost local named `name`.
    pub(super) fn lookup(&self, name: &Ident) -> Option<TypeToken> {
        let key = name.to_string();
        self.blocks
            .borrow()
            .iter()
            .rev()
            .find_map(|block| block.get(&key).cloned())
    }

    /// The primitive type of the local `name`, if it is one.
    pub(super) fn primitive(&self, name: &Ident) -> Option<Primitive> {
        self.lookup(name).and_then(|t| t.primitive())
    }

    /// The type an operand contributes to a binary operation: a local's declared
    /// primitive, or `f64` for a float literal. Integer literals, `const` and
    /// `null` take their type from the other side.
    pub(super) fn operand_primitive(&self, operand: &Operand) -> Option<Primitive> {
        match operand {
            Operand::Local(id) => self.primitive(id),
            Operand::Float(_) => Some(Primitive::F64),
            Operand::Int(_) | Operand::Const(_) | Operand::Null => None,
        }
    }
}

/// Push `operand`, loading a literal at the width of `hint` (the type it is
/// stored into or combined with): `ldc.i8` for a 64-bit integer, `ldc.r4`/
/// `ldc.r8` for a float, `ldc.i4` otherwise.
pub(super) fn push_operand(operand: &Operand, hint: Option<Primitive>) -> TokenStream {
    let width = hint.and_then(Primitive::literal_width);
    match operand {
        Operand::Local(id) => quote!(#id.load(__e);),
        Operand::Null => quote!(__e.ldnull();),
        Operand::Int(toks) => push_int_literal(toks, width),
        // `const <expr>` is a Rust value: kept as an `int32` unless the
        // destination is wider or a float.
        Operand::Const(e) => match width {
            Some(LiteralWidth::Int64 | LiteralWidth::UInt64) => quote!(__e.ldc_i8((#e) as i64);),
            Some(LiteralWidth::Float32) => {
                quote!(__e.load_const(&::hao::dotnet::il::Const::R4((#e) as f32));)
            }
            Some(LiteralWidth::Float64) => {
                quote!(__e.load_const(&::hao::dotnet::il::Const::R8((#e) as f64));)
            }
            Some(LiteralWidth::Native { unsigned }) => {
                let conv = native_conv(unsigned);
                quote! { __e.ldc_i8((#e) as i64); #conv }
            }
            Some(LiteralWidth::Int32 | LiteralWidth::UInt32) | None => quote!(__e.ldc_i4(#e);),
        },
        Operand::Float(toks) => match width {
            Some(LiteralWidth::Float32) => {
                quote!(__e.load_const(&::hao::dotnet::il::Const::R4(#toks as f32));)
            }
            // A float literal beside an integer is pushed as `r8` (the verifier,
            // not a silent truncation, reports the mismatch).
            Some(
                LiteralWidth::Float64
                | LiteralWidth::Int32
                | LiteralWidth::UInt32
                | LiteralWidth::Int64
                | LiteralWidth::UInt64
                | LiteralWidth::Native { .. },
            )
            | None => quote!(__e.load_const(&::hao::dotnet::il::Const::R8(#toks as f64));),
        },
    }
}

fn native_conv(unsigned: bool) -> TokenStream {
    let op = if unsigned {
        format_ident!("Conv_U")
    } else {
        format_ident!("Conv_I")
    };
    quote!(__e.op(::hao::dotnet::il::OpCode::#op);)
}

fn push_int_literal(toks: &TokenStream, width: Option<LiteralWidth>) -> TokenStream {
    match width {
        Some(LiteralWidth::UInt32) => quote!(__e.ldc_i4((#toks as u32) as i32);),
        Some(LiteralWidth::Int64) => quote!(__e.ldc_i8(#toks);),
        Some(LiteralWidth::UInt64) => quote!(__e.ldc_i8((#toks as u64) as i64);),
        Some(LiteralWidth::Native { unsigned }) => {
            let conv = native_conv(unsigned);
            quote! { __e.ldc_i8(#toks); #conv }
        }
        Some(LiteralWidth::Float32) => {
            quote!(__e.load_const(&::hao::dotnet::il::Const::R4(#toks as f32));)
        }
        Some(LiteralWidth::Float64) => {
            quote!(__e.load_const(&::hao::dotnet::il::Const::R8(#toks as f64));)
        }
        Some(LiteralWidth::Int32) | None => quote!(__e.ldc_i4(#toks);),
    }
}

/// The type a binary operation computes in, and the load hints for its two
/// operands. `result` is the destination's type, used when neither operand is
/// a typed local (it is ignored for a comparison, whose result is an `int32`).
pub(super) fn binop_types(
    scope: &Scope,
    a: &Operand,
    op: BinOp,
    b: &Operand,
    result: Option<Primitive>,
) -> (Option<Primitive>, Option<Primitive>, Option<Primitive>) {
    let (ta, tb) = (scope.operand_primitive(a), scope.operand_primitive(b));
    if op.is_shift() {
        let operand = ta.or(result);
        return (operand, operand, Some(Primitive::I32));
    }
    let fallback = if op.is_comparison() { None } else { result };
    let operand = ta.or(tb).or(fallback);
    (operand, operand, operand)
}

/// `a <op> b` with both operands pushed at the operation's type.
pub(super) fn emit_binop(
    scope: &Scope,
    a: &Operand,
    op: BinOp,
    b: &Operand,
    result: Option<Primitive>,
) -> TokenStream {
    let (operand, hint_a, hint_b) = binop_types(scope, a, op, b, result);
    let (pa, pb) = (push_operand(a, hint_a), push_operand(b, hint_b));
    let code = binop_opcodes(op, operand);
    quote! { #pa #pb #code }
}

/// The opcode(s) for `op` on operands of type `operand`.
pub(super) fn binop_opcodes(op: BinOp, operand: Option<Primitive>) -> TokenStream {
    let unsigned = operand.is_some_and(Primitive::is_unsigned);
    let float = operand.is_some_and(Primitive::is_float);
    let pick = |signed: &str, unsigned_form: &str, use_unsigned: bool| {
        if use_unsigned {
            format_ident!("{}", unsigned_form)
        } else {
            format_ident!("{}", signed)
        }
    };
    let (opcode, negate) = match op {
        BinOp::Add => (format_ident!("Add"), false),
        BinOp::Sub => (format_ident!("Sub"), false),
        BinOp::Mul => (format_ident!("Mul"), false),
        BinOp::And => (format_ident!("And"), false),
        BinOp::Or => (format_ident!("Or"), false),
        BinOp::Xor => (format_ident!("Xor"), false),
        BinOp::Shl => (format_ident!("Shl"), false),
        BinOp::Div => (pick("Div", "Div_Un", unsigned), false),
        BinOp::Rem => (pick("Rem", "Rem_Un", unsigned), false),
        BinOp::Shr => (pick("Shr", "Shr_Un", unsigned), false),
        BinOp::Eq => (format_ident!("Ceq"), false),
        BinOp::Ne => (format_ident!("Ceq"), true),
        BinOp::Lt => (pick("Clt", "Clt_Un", unsigned), false),
        BinOp::Gt => (pick("Cgt", "Cgt_Un", unsigned), false),
        // `a <= b` is `!(a > b)`; for floats the unordered `cgt.un` makes a NaN
        // operand compare false, as `<=` must.
        BinOp::Le => (pick("Cgt", "Cgt_Un", unsigned || float), true),
        BinOp::Ge => (pick("Clt", "Clt_Un", unsigned || float), true),
    };
    let negation = negate.then(|| {
        quote! { __e.ldc_i4(0); __e.op(::hao::dotnet::il::OpCode::Ceq); }
    });
    quote! { __e.op(::hao::dotnet::il::OpCode::#opcode); #negation }
}
