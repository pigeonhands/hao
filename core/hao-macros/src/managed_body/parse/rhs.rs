//! The right-hand side of a `let`, an assignment, a discard or a return: one
//! grammar, whatever the value is stored into.

use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::{parenthesized, Ident, Token};

use super::super::model::{Operand, Rhs};
use super::expr::{
    parse_args, parse_binop, parse_index, parse_operand_or_const, parse_typeof, peek_typeof,
};
use super::kw;
use crate::type_token::{Primitive, TypeToken};

/// Parse a right-hand side, consuming the trailing `;`. `declared` is the type a
/// `let` declares: the `array(n)` and `len(arr)` builtins depend on it, so
/// elsewhere those names stay available to methods.
pub(super) fn parse_rhs(input: ParseStream, declared: Option<&TypeToken>) -> syn::Result<Rhs> {
    let rhs = parse_value(input, declared)?;
    input.parse::<Token![;]>()?;
    Ok(rhs)
}

fn parse_value(input: ParseStream, declared: Option<&TypeToken>) -> syn::Result<Rhs> {
    // `new`, `str` and `raw` are also valid local names: they start a form only
    // when what follows can't continue a use of a local.
    if input.peek(kw::new) && input.peek2(Ident) {
        return parse_new_object(input);
    }
    if input.peek(kw::str) && (declared.is_some() || peek_str_tag(input)) {
        input.parse::<kw::str>()?;
        return Ok(Rhs::Str(input.parse()?));
    }
    // A bare string literal needs no `str` tag.
    if input.peek(syn::LitStr) {
        return Ok(Rhs::Str(input.parse()?));
    }
    if peek_raw(input) {
        input.parse::<kw::raw>()?;
        input.parse::<Token![|]>()?;
        let binding: Ident = input.parse()?;
        input.parse::<Token![|]>()?;
        return Ok(Rhs::Raw {
            binding,
            body: input.parse()?,
        });
    }
    // The `len(arr)` builtin, only for `: i32`.
    if matches!(declared, Some(TypeToken::Primitive(Primitive::I32)))
        && input.peek(kw::len)
        && input.peek2(syn::token::Paren)
    {
        input.parse::<kw::len>()?;
        let content;
        parenthesized!(content in input);
        return Ok(Rhs::Len(content.parse()?));
    }
    if input.peek(kw::boxed_params) && input.peek2(syn::token::Paren) {
        let keyword = input.parse::<kw::boxed_params>()?;
        let content;
        parenthesized!(content in input);
        if !content.is_empty() {
            return Err(content.error("`boxed_params()` takes no arguments"));
        }
        return Ok(Rhs::BoxedParams(keyword.span));
    }
    if peek_typeof(input) {
        let (ty, span) = parse_typeof(input)?;
        return Ok(Rhs::Typeof(Box::new(ty), span));
    }
    // `array(n)` — the count is a local, an integer literal, or `const <expr>`.
    if declared.is_some() && input.peek(kw::array) && input.peek2(syn::token::Paren) {
        let keyword = input.parse::<kw::array>()?;
        let content;
        parenthesized!(content in input);
        return Ok(Rhs::Alloc(parse_operand_or_const(&content)?, keyword.span));
    }
    if input.peek(Token![box]) {
        input.parse::<Token![box]>()?;
        return Ok(Rhs::Box(input.parse()?));
    }
    // `&obj.Field`
    if input.peek(Token![&]) {
        input.parse::<Token![&]>()?;
        let obj: Ident = input.parse()?;
        input.parse::<Token![.]>()?;
        return Ok(Rhs::FieldAddr {
            obj,
            field: input.parse()?,
        });
    }
    // `*p`
    if input.peek(Token![*]) {
        input.parse::<Token![*]>()?;
        return Ok(Rhs::Deref(input.parse()?));
    }
    // `null` lexes as an ident; it is an operand like the literals.
    if input.peek(Ident) && !input.peek(kw::null) {
        let first: Ident = input.parse()?;
        return parse_after_ident(input, first);
    }
    let a = parse_operand_or_const(input)?;
    parse_after_operand(input, a)
}

/// Whether `str` tags a string expression here (`str NAME`, `str "text"`), rather
/// than naming a local.
fn peek_str_tag(input: ParseStream) -> bool {
    input.peek2(syn::LitStr) || (input.peek2(Ident::peek_any) && !input.peek2(Token![as]))
}

/// Whether the stream starts with `raw |e|`.
fn peek_raw(input: ParseStream) -> bool {
    input.peek(kw::raw) && input.peek2(Token![|]) && {
        let ahead = input.fork();
        ahead.parse::<kw::raw>().is_ok()
            && ahead.parse::<Token![|]>().is_ok()
            && ahead.parse::<Ident>().is_ok()
            && ahead.peek(Token![|])
    }
}

/// `new <Type>(args)`. In `new List<object>()` the type arguments are redundant
/// with the declared type (the constructor was imported already instantiated and
/// its group is keyed by the open name), so they are consumed and discarded.
fn parse_new_object(input: ParseStream) -> syn::Result<Rhs> {
    input.parse::<kw::new>()?;
    let type_name: Ident = input.parse()?;
    if input.peek(Token![<]) {
        input.parse::<Token![<]>()?;
        while !input.peek(Token![>]) {
            let _: TypeToken = input.parse()?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        input.parse::<Token![>]>()?;
    }
    Ok(Rhs::NewObj {
        type_name,
        args: parse_args(input)?,
    })
}

/// The forms that start with a name: a static field, a member access or call, a
/// direct call, an array element, a cast, a bare local or a binary operation.
fn parse_after_ident(input: ParseStream, first: Ident) -> syn::Result<Rhs> {
    if input.peek(Token![::]) {
        input.parse::<Token![::]>()?;
        return Ok(Rhs::Static {
            type_name: first,
            field: input.parse()?,
        });
    }
    if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let member: Ident = input.parse()?;
        return Ok(if input.peek(syn::token::Paren) {
            Rhs::Call {
                recv: Some(first),
                m: member,
                args: parse_args(input)?,
            }
        } else {
            Rhs::Field {
                obj: first,
                field: member,
            }
        });
    }
    if input.peek(syn::token::Paren) {
        return Ok(Rhs::Call {
            recv: None,
            m: first,
            args: parse_args(input)?,
        });
    }
    if input.peek(syn::token::Bracket) {
        return Ok(Rhs::Index {
            arr: first,
            idx: parse_index(input)?,
        });
    }
    // `x as T` (`unbox.any` or `conv.*`) / `x as! T` (`castclass`).
    if input.peek(Token![as]) {
        input.parse::<Token![as]>()?;
        let castclass = input.peek(Token![!]);
        if castclass {
            input.parse::<Token![!]>()?;
        }
        return Ok(Rhs::Cast {
            src: first,
            target: Box::new(input.parse()?),
            unbox: !castclass,
        });
    }
    parse_after_operand(input, Operand::Local(first))
}

/// `a` on its own, or the left operand of `a <op> b`.
fn parse_after_operand(input: ParseStream, a: Operand) -> syn::Result<Rhs> {
    if input.peek(Token![;]) {
        return Ok(Rhs::Operand(a));
    }
    let op = parse_binop(input)?;
    let b: Operand = input.parse()?;
    Ok(Rhs::Binop {
        a: Box::new(a),
        op,
        b: Box::new(b),
    })
}
