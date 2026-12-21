//! `let` statements.

use syn::parse::ParseStream;
use syn::{parenthesized, Expr, Ident, Token};

use super::super::model::{Stmt, Target};
use super::kw;
use super::rhs::parse_rhs;
use crate::type_token::TypeToken;

pub(super) fn parse_let(input: ParseStream) -> syn::Result<Stmt> {
    input.parse::<Token![let]>()?;
    let dst: Ident = input.parse()?;
    input.parse::<Token![:]>()?;
    let ty: TypeToken = input.parse()?;
    input.parse::<Token![=]>()?;

    // `let dst: bind(T) = new(<expr>);` — construct from a Rust value's fields.
    if input.peek(kw::new) && input.peek2(syn::token::Paren) {
        input.parse::<kw::new>()?;
        let content;
        parenthesized!(content in input);
        let value: Expr = content.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Construct { dst, ty, value });
    }
    let rhs = parse_rhs(input, Some(&ty))?;
    Ok(Stmt::Bind {
        target: Target::Let {
            dst,
            ty: Box::new(ty),
        },
        rhs,
    })
}
