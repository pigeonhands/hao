//! Operands, binary and compound-assignment operators, call arguments, result sources and conditions.

use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{bracketed, parenthesized, Expr, Ident, LitInt, Token};

use super::super::model::{Arg, BinOp, Cond, IfCond, Operand, ResultSource};
use super::kw;
use crate::type_token::TypeToken;

impl Parse for Operand {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `null` lexes as an ident, so match it before the local-name fallback.
        if input.peek(kw::null) {
            input.parse::<kw::null>()?;
            return Ok(Operand::Null);
        }
        if input.peek(Ident) {
            return Ok(Operand::Local(input.parse()?));
        }
        // optional leading `-` then an integer or floating-point literal
        let mut toks = proc_macro2::TokenStream::new();
        if input.peek(Token![-]) {
            let m: Token![-] = input.parse()?;
            toks.extend(quote!(#m));
        }
        if input.peek(syn::LitFloat) {
            let lit: syn::LitFloat = input.parse()?;
            toks.extend(quote!(#lit));
            Ok(Operand::Float(toks))
        } else {
            let lit: LitInt = input.parse()?;
            toks.extend(quote!(#lit));
            Ok(Operand::Int(toks))
        }
    }
}

/// Parse a binary operator. Multi-character operators are tried before their
/// one-character prefixes (`<<`/`<=` before `<`).
pub(super) fn parse_binop(input: ParseStream) -> syn::Result<BinOp> {
    macro_rules! try_op {
        ($($tok:tt => $op:ident),* $(,)?) => {
            $(
                if input.peek(Token![$tok]) {
                    input.parse::<Token![$tok]>()?;
                    return Ok(BinOp::$op);
                }
            )*
        };
    }
    try_op! {
        << => Shl, >> => Shr, == => Eq, != => Ne, <= => Le, >= => Ge,
        + => Add, - => Sub, * => Mul, / => Div, % => Rem,
        & => And, | => Or, ^ => Xor, < => Lt, > => Gt,
    }
    Err(input.error("expected a binary operator"))
}

pub(super) fn parse_args(input: ParseStream) -> syn::Result<Vec<Arg>> {
    let content;
    parenthesized!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        if content.peek(Token![const]) {
            content.parse::<Token![const]>()?;
            out.push(Arg::Const(content.parse()?));
        } else if content.peek(kw::str) {
            content.parse::<kw::str>()?;
            out.push(Arg::Str(content.parse()?));
        } else if content.peek(syn::LitStr) {
            // A bare string literal: no `str` tag needed (it can't be a local).
            out.push(Arg::Str(content.parse()?));
        } else if content.peek(syn::LitInt) {
            // A bare integer literal: no `const` tag needed.
            out.push(Arg::Const(content.parse()?));
        } else if content.peek(kw::null) {
            // `null` lexes as an ident, so match it before the bare-local case.
            content.parse::<kw::null>()?;
            out.push(Arg::Null);
        } else if content.peek(Token![box]) {
            // `box x` — box the value-type local `x` for an `object` parameter.
            content.parse::<Token![box]>()?;
            out.push(Arg::Box(content.parse()?));
        } else if peek_typeof(&content) {
            // `typeof(T)` — a `System.Type` argument.
            out.push(Arg::Typeof(Box::new(parse_typeof(&content)?)));
        } else if content.peek(kw::boxed_params) && content.peek2(syn::token::Paren) {
            // `boxed_params()` — the object[] of boxed params, as an argument.
            content.parse::<kw::boxed_params>()?;
            let inner;
            parenthesized!(inner in content);
            if !inner.is_empty() {
                return Err(inner.error("`boxed_params()` takes no arguments"));
            }
            out.push(Arg::BoxedParams);
        } else if content.peek(Token![ref]) || content.peek(kw::out) {
            // `out x` / `ref x` — pass local `x` by reference (`ldloca`). `out`
            // and `ref` are identical in IL (both a managed pointer); the keyword
            // only documents caller intent.
            if content.peek(Token![ref]) {
                content.parse::<Token![ref]>()?;
            } else {
                content.parse::<kw::out>()?;
            }
            out.push(Arg::Ref(content.parse()?));
        } else {
            out.push(Arg::Local(content.parse()?));
        }
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

pub(super) fn parse_index(input: ParseStream) -> syn::Result<Operand> {
    let content;
    bracketed!(content in input);
    // An index may be a local, a bare literal, or a compile-time `const <expr>`
    // (e.g. `arr[const i]` for a macro-expansion-time Rust value).
    parse_operand_or_const(&content)
}

/// Parse an operand that may additionally be a compile-time `const <expr>`
/// (lowered to `ldc.i4 <expr>`, mirroring the `const` call argument / result
/// source). Used where an operand position accepts a Rust-evaluated constant:
/// the RHS of a static-field write and the count of an `array(..)` allocation.
pub(super) fn parse_operand_or_const(input: ParseStream) -> syn::Result<Operand> {
    if input.peek(Token![const]) {
        input.parse::<Token![const]>()?;
        return Ok(Operand::Const(input.parse()?));
    }
    input.parse()
}

/// Whether the stream starts with `typeof(` (a reserved word, so it is matched
/// with `parse_any` rather than as a custom keyword).
pub(super) fn peek_typeof(input: ParseStream) -> bool {
    let fork = input.fork();
    matches!(fork.call(Ident::parse_any), Ok(id) if id == "typeof") && fork.peek(syn::token::Paren)
}

/// Consume `typeof(T)` and return `T`.
pub(super) fn parse_typeof(input: ParseStream) -> syn::Result<TypeToken> {
    input.call(Ident::parse_any)?; // `typeof`
    let content;
    parenthesized!(content in input);
    content.parse()
}

/// Parse the right-hand side shared by `result = <source>;` and
/// `return <source>;` (consuming the trailing `;`): a `const <expr>`, a bare
/// local, a `recv.m(args)` instance call, or an `m(args)` direct call.
pub(super) fn parse_result_source(input: ParseStream) -> syn::Result<ResultSource> {
    if input.peek(Token![const]) {
        input.parse::<Token![const]>()?;
        let c: Expr = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(ResultSource::Const(c));
    }
    if input.peek(kw::null) {
        input.parse::<kw::null>()?;
        input.parse::<Token![;]>()?;
        return Ok(ResultSource::Null);
    }
    let first: Ident = input.call(Ident::parse_any)?;
    if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        return Ok(ResultSource::Local(first));
    }
    if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let m: Ident = input.parse()?;
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        return Ok(ResultSource::RecvCall {
            recv: first,
            m,
            args,
        });
    }
    let args = parse_args(input)?;
    input.parse::<Token![;]>()?;
    Ok(ResultSource::Call { m: first, args })
}

/// A composable `if`/`while` condition: leaves joined by `&&`/`||` (with `||`
/// binding looser), negated with `!`, and grouped with parentheses.
pub(super) fn parse_cond(input: ParseStream) -> syn::Result<Cond> {
    parse_cond_or(input)
}

fn parse_cond_or(input: ParseStream) -> syn::Result<Cond> {
    let mut left = parse_cond_and(input)?;
    while input.peek(Token![||]) {
        input.parse::<Token![||]>()?;
        let right = parse_cond_and(input)?;
        left = Cond::Or(Box::new(left), Box::new(right));
    }
    Ok(left)
}

fn parse_cond_and(input: ParseStream) -> syn::Result<Cond> {
    let mut left = parse_cond_leaf(input)?;
    while input.peek(Token![&&]) {
        input.parse::<Token![&&]>()?;
        let right = parse_cond_leaf(input)?;
        left = Cond::And(Box::new(left), Box::new(right));
    }
    Ok(left)
}

/// A single condition term: an optional `!`, then either a parenthesized
/// sub-condition or a leaf comparison/call/truthy test.
fn parse_cond_leaf(input: ParseStream) -> syn::Result<Cond> {
    let not = input.peek(Token![!]);
    if not {
        input.parse::<Token![!]>()?;
    }
    // A leading `(` groups a sub-condition; a call leaf (`m(args)`) starts with an
    // ident, so it never reaches here.
    let cond = if input.peek(syn::token::Paren) {
        let content;
        parenthesized!(content in input);
        parse_cond(&content)?
    } else {
        Cond::Leaf(parse_if_cond(input)?)
    };
    Ok(if not { Cond::Not(Box::new(cond)) } else { cond })
}

fn parse_if_cond(input: ParseStream) -> syn::Result<IfCond> {
    let first: Ident = input.parse()?;
    // `a <cmp> b` — a comparison of two locals. `&&`/`||` join conditions, so
    // only the comparison operators are accepted here.
    let is_comparison = [
        input.peek(Token![==]),
        input.peek(Token![!=]),
        input.peek(Token![<=]),
        input.peek(Token![>=]),
        input.peek(Token![<]) && !input.peek(Token![<<]),
        input.peek(Token![>]) && !input.peek(Token![>>]),
    ]
    .contains(&true);
    if is_comparison {
        let op = parse_binop(input)?;
        let b: Ident = input.parse()?;
        return Ok(IfCond::Cmp { a: first, op, b });
    }
    if input.peek(kw::is) {
        input.parse::<kw::is>()?;
        let ty: TypeToken = input.parse()?;
        return Ok(IfCond::IsInst {
            x: first,
            ty: Box::new(ty),
        });
    }
    if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let m: Ident = input.parse()?;
        let args = parse_args(input)?;
        return Ok(IfCond::RecvCall {
            recv: first,
            m,
            args,
        });
    }
    if input.peek(syn::token::Paren) {
        let args = parse_args(input)?;
        return Ok(IfCond::Call { m: first, args });
    }
    Ok(IfCond::Truthy(first))
}

/// Parse a compound-assignment operator (`+=` etc.), if present.
pub(super) fn parse_compound(input: ParseStream) -> syn::Result<Option<BinOp>> {
    macro_rules! try_op {
        ($($tok:tt => $op:ident),* $(,)?) => {
            $(
                if input.peek(Token![$tok]) {
                    input.parse::<Token![$tok]>()?;
                    return Ok(Some(BinOp::$op));
                }
            )*
        };
    }
    try_op! { += => Add, -= => Sub, *= => Mul, &= => And, |= => Or, ^= => Xor }
    Ok(None)
}
