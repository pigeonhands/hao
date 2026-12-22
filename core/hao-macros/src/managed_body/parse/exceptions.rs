//! `try` / `catch` / `finally` / `fault` and `throw` statements.

use syn::parse::ParseStream;
use syn::{parenthesized, Ident, Token};

use super::super::model::{CatchClause, Cleanup, Stmt, TryStmt};
use super::kw;
use super::stmt::parse_block_stmts;

/// Whether the stream starts a `throw` statement (`throw x;` or `throw;`)
/// rather than a use of a local named `throw`.
pub(super) fn peek_throw(input: ParseStream) -> bool {
    input.peek(kw::throw) && (input.peek2(Ident) || input.peek2(Token![;]))
}

/// `throw x;` or `throw;`.
pub(super) fn parse_throw(input: ParseStream) -> syn::Result<Stmt> {
    let keyword = input.parse::<kw::throw>()?;
    let value = if input.peek(Token![;]) {
        None
    } else {
        Some(input.parse::<Ident>()?)
    };
    input.parse::<Token![;]>()?;
    Ok(Stmt::Throw {
        value,
        span: keyword.span,
    })
}

/// `try { .. }` with its `catch (Type) [|ex|] { .. }` clauses and its
/// `finally { .. }` or `fault { .. }` block.
pub(super) fn parse_try(input: ParseStream) -> syn::Result<Stmt> {
    let keyword = input.parse::<Token![try]>()?;
    let body = parse_block_stmts(input)?;
    let mut catches = Vec::new();
    while input.peek(kw::catch) {
        input.parse::<kw::catch>()?;
        let ty;
        parenthesized!(ty in input);
        let ty = ty.parse()?;
        let binding = if input.peek(Token![|]) {
            input.parse::<Token![|]>()?;
            let binding: Ident = input.parse()?;
            input.parse::<Token![|]>()?;
            Some(binding)
        } else {
            None
        };
        catches.push(CatchClause {
            ty,
            binding,
            body: parse_block_stmts(input)?,
        });
    }
    let cleanup = if input.peek(kw::finally) {
        input.parse::<kw::finally>()?;
        Some(Cleanup::Finally(parse_block_stmts(input)?))
    } else if input.peek(kw::fault) {
        let fault = input.parse::<kw::fault>()?;
        if !catches.is_empty() {
            return Err(syn::Error::new(
                fault.span,
                "a `fault` block cannot follow `catch` clauses",
            ));
        }
        Some(Cleanup::Fault(parse_block_stmts(input)?))
    } else {
        None
    };
    if catches.is_empty() && cleanup.is_none() {
        return Err(syn::Error::new(
            keyword.span,
            "a `try` block needs a `catch`, `finally` or `fault` block",
        ));
    }
    Ok(Stmt::Try(TryStmt {
        body,
        catches,
        cleanup,
    }))
}
