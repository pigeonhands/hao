//! Statements: blocks, the `Parse` impl for `Stmt` and statements that start with an identifier.

use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Block, Ident, Token};

use super::super::model::{Operand, Rhs, Stmt, Target};
use super::exceptions::{parse_throw, parse_try, peek_throw};
use super::expr::{parse_args, parse_compound, parse_cond, parse_index};
use super::kw;
use super::let_stmt::parse_let;
use super::rhs::parse_rhs;
use crate::type_token::TypeToken;

pub(super) fn parse_block_stmts(input: ParseStream) -> syn::Result<Vec<Stmt>> {
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        out.push(content.parse()?);
    }
    Ok(out)
}

impl Parse for Stmt {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `let ...`
        if input.peek(Token![let]) {
            return parse_let(input);
        }
        // `return;` (bare exit) or `return <source>;` (set the slot, then exit)
        if input.peek(Token![return]) {
            let span = input.parse::<Token![return]>()?.span;
            if input.peek(Token![;]) {
                input.parse::<Token![;]>()?;
                return Ok(Stmt::Return(None, span));
            }
            return Ok(Stmt::Return(Some(parse_rhs(input, None)?), span));
        }
        // `for x: Ty in arr { .. }`
        if input.peek(Token![for]) {
            input.parse::<Token![for]>()?;
            let x: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            let ty: TypeToken = input.parse()?;
            input.parse::<Token![in]>()?;
            let arr: Ident = input.parse()?;
            let body = parse_block_stmts(input)?;
            return Ok(Stmt::For { x, ty, arr, body });
        }
        // `loop { .. }`
        if input.peek(Token![loop]) {
            input.parse::<Token![loop]>()?;
            let body = parse_block_stmts(input)?;
            return Ok(Stmt::Loop { body });
        }
        // `while <cond> { .. }` — the same composable condition grammar as `if`
        // (truthy ident, comparison, call, `!`/`&&`/`||`, parentheses).
        if input.peek(Token![while]) {
            input.parse::<Token![while]>()?;
            let cond = parse_cond(input)?;
            let body = parse_block_stmts(input)?;
            return Ok(Stmt::While { cond, body });
        }
        // `switch (idx) { case { .. } .. default { .. } }`
        if input.peek(kw::switch) {
            input.parse::<kw::switch>()?;
            let idx_content;
            parenthesized!(idx_content in input);
            let idx: Operand = idx_content.parse()?;
            let body;
            braced!(body in input);
            let mut cases = Vec::new();
            while body.peek(kw::case) {
                body.parse::<kw::case>()?;
                cases.push(parse_block_stmts(&body)?);
            }
            body.parse::<kw::default>()?;
            let default = parse_block_stmts(&body)?;
            return Ok(Stmt::Switch {
                idx,
                cases,
                default,
            });
        }
        // `if <cond> { .. } [else { .. }]` — `<cond>` composes with `!`/`&&`/`||`
        // and parentheses over the leaf comparison / call / truthy forms.
        if input.peek(Token![if]) {
            input.parse::<Token![if]>()?;
            let cond = parse_cond(input)?;
            let then = parse_block_stmts(input)?;
            let els = if input.peek(Token![else]) {
                input.parse::<Token![else]>()?;
                Some(parse_block_stmts(input)?)
            } else {
                None
            };
            return Ok(Stmt::If { cond, then, els });
        }
        // `break;`
        if input.peek(Token![break]) {
            let keyword = input.parse::<Token![break]>()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Break(keyword.span));
        }
        if input.peek(Token![try]) {
            return parse_try(input);
        }
        if peek_throw(input) {
            return parse_throw(input);
        }
        // `continue;`
        if input.peek(Token![continue]) {
            let keyword = input.parse::<Token![continue]>()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Continue(keyword.span));
        }
        // `raw |e| { .. }` / `raw |e, r| { .. }`
        if input.peek(kw::raw) {
            input.parse::<kw::raw>()?;
            input.parse::<Token![|]>()?;
            let binding: Ident = input.parse()?;
            let result_binding = if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
                Some(input.parse::<Ident>()?)
            } else {
                None
            };
            input.parse::<Token![|]>()?;
            let body: Block = input.parse()?;
            return Ok(Stmt::Raw {
                binding,
                result_binding,
                body,
            });
        }
        // `result = <source>;`
        if input.peek(kw::result) && input.peek2(Token![=]) {
            let result_kw = input.parse::<kw::result>()?;
            input.parse::<Token![=]>()?;
            return Ok(Stmt::Bind {
                target: Target::Result(result_kw.span),
                rhs: parse_rhs(input, None)?,
            });
        }
        // `_ = <rhs>;`
        if input.peek(Token![_]) {
            input.parse::<Token![_]>()?;
            input.parse::<Token![=]>()?;
            return Ok(Stmt::Bind {
                target: Target::Discard,
                rhs: parse_rhs(input, None)?,
            });
        }
        // `*p = <rhs>;`
        if input.peek(Token![*]) {
            input.parse::<Token![*]>()?;
            let pointer: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            return Ok(Stmt::Bind {
                target: Target::Deref(pointer),
                rhs: parse_rhs(input, None)?,
            });
        }
        // `init_array(arr, Type::Field);` — fill an array from a static data field.
        if input.peek(kw::init_array) && input.peek2(syn::token::Paren) {
            input.parse::<kw::init_array>()?;
            let content;
            parenthesized!(content in input);
            let arr: Operand = content.parse()?;
            content.parse::<Token![,]>()?;
            let type_name: Ident = content.parse()?;
            content.parse::<Token![::]>()?;
            let field: Ident = content.parse()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::InitArray {
                arr,
                type_name,
                field,
            });
        }
        // Otherwise: starts with an ident `x` — assignment / void call / array store / compound.
        parse_ident_stmt(input)
    }
}

/// A statement that starts with a name: a void call, a compound assignment, or
/// an assignment to a local, a field, a static field or an array element.
fn parse_ident_stmt(input: ParseStream) -> syn::Result<Stmt> {
    let x: Ident = input.parse()?;
    // `m(args);`
    if input.peek(syn::token::Paren) {
        return parse_void_call(input, None, x);
    }
    if let Some(op) = parse_compound(input)? {
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Local(x.clone()),
            rhs: Rhs::Binop {
                a: Box::new(Operand::Local(x)),
                op,
                b: Box::new(b),
            },
        });
    }
    let target = if input.peek(Token![::]) {
        input.parse::<Token![::]>()?;
        Target::Static {
            type_name: x,
            field: input.parse()?,
        }
    } else if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let member: Ident = input.parse()?;
        // `recv.m(args);`
        if input.peek(syn::token::Paren) {
            return parse_void_call(input, Some(x), member);
        }
        Target::Field {
            obj: x,
            field: member,
        }
    } else if input.peek(syn::token::Bracket) {
        Target::Elem {
            arr: x,
            idx: Box::new(parse_index(input)?),
        }
    } else {
        Target::Local(x)
    };
    input.parse::<Token![=]>()?;
    Ok(Stmt::Bind {
        target,
        rhs: parse_rhs(input, None)?,
    })
}

/// The `(args);` of a call whose result is not consumed.
fn parse_void_call(input: ParseStream, recv: Option<Ident>, m: Ident) -> syn::Result<Stmt> {
    let args = parse_args(input)?;
    input.parse::<Token![;]>()?;
    Ok(Stmt::Bind {
        target: Target::Effect,
        rhs: Rhs::Call { recv, m, args },
    })
}
