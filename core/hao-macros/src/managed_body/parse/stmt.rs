//! Statements: blocks, the `Parse` impl for `Stmt` and statements that start with an identifier.

use syn::parse::{Parse, ParseStream};
use syn::{braced, parenthesized, Block, Ident, Token};

use super::super::model::{Operand, Rhs, Stmt, Target};
use super::expr::{
    parse_args, parse_binop, parse_compound, parse_cond, parse_index, parse_operand_or_const,
    parse_result_source,
};
use super::kw;
use super::let_stmt::parse_let;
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
            input.parse::<Token![return]>()?;
            if input.peek(Token![;]) {
                input.parse::<Token![;]>()?;
                return Ok(Stmt::Return(None));
            }
            return Ok(Stmt::Return(Some(parse_result_source(input)?)));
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
        // `continue;`
        if input.peek(Token![continue]) {
            input.parse::<Token![continue]>()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Continue);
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
            input.parse::<kw::result>()?;
            input.parse::<Token![=]>()?;
            return Ok(Stmt::Bind {
                target: Target::Result,
                rhs: parse_result_source(input)?,
            });
        }
        // `_ = [recv.]m(args);`
        if input.peek(Token![_]) {
            input.parse::<Token![_]>()?;
            input.parse::<Token![=]>()?;
            let first: Ident = input.parse()?;
            if input.peek(Token![.]) {
                input.parse::<Token![.]>()?;
                let m: Ident = input.parse()?;
                let args = parse_args(input)?;
                input.parse::<Token![;]>()?;
                return Ok(Stmt::Bind {
                    target: Target::Discard,
                    rhs: Rhs::Call {
                        recv: Some(first),
                        m,
                        args,
                    },
                });
            }
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Discard,
                rhs: Rhs::Call {
                    recv: None,
                    m: first,
                    args,
                },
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

fn parse_ident_stmt(input: ParseStream) -> syn::Result<Stmt> {
    let x: Ident = input.parse()?;
    // `Type::Field = v;` or `Type::Field = a <op> b;` — a static field write
    // (`stsfld`). The written value may be a compile-time `const <expr>`.
    if input.peek(Token![::]) {
        input.parse::<Token![::]>()?;
        let field: Ident = input.parse()?;
        input.parse::<Token![=]>()?;
        let a = parse_operand_or_const(input)?;
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Static {
                    type_name: x,
                    field,
                },
                rhs: Rhs::Operand(a),
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Static {
                type_name: x,
                field,
            },
            rhs: Rhs::Binop {
                a: Box::new(a),
                op,
                b: Box::new(b),
            },
        });
    }
    // `recv.m(args);` or `obj.Field = val;`
    if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let m: Ident = input.parse()?;
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Effect,
                rhs: Rhs::Call {
                    recv: Some(x),
                    m,
                    args,
                },
            });
        }
        // field write: `obj.Field = val;` or `obj.Field = a <op> b;`
        input.parse::<Token![=]>()?;
        let a: Operand = input.parse()?;
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Field { obj: x, field: m },
                rhs: Rhs::Operand(a),
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Field { obj: x, field: m },
            rhs: Rhs::Binop {
                a: Box::new(a),
                op,
                b: Box::new(b),
            },
        });
    }
    // `m(args);`
    if input.peek(syn::token::Paren) {
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Effect,
            rhs: Rhs::Call {
                recv: None,
                m: x,
                args,
            },
        });
    }
    // `arr[idx] = val;`
    if input.peek(syn::token::Bracket) {
        let idx = parse_index(input)?;
        input.parse::<Token![=]>()?;
        let val: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Elem {
                arr: x,
                idx: Box::new(idx),
            },
            rhs: Rhs::Operand(val),
        });
    }
    // compound assignment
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
    // `x = ...`
    input.parse::<Token![=]>()?;
    // `null` lexes as an ident; let the bare-operand fallback handle `x = null;`.
    if input.peek(Ident) && !input.peek(kw::null) {
        let first: Ident = input.parse()?;
        if input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let m: Ident = input.parse()?;
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Local(x),
                rhs: Rhs::Call {
                    recv: Some(first),
                    m,
                    args,
                },
            });
        }
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Local(x),
                rhs: Rhs::Call {
                    recv: None,
                    m: first,
                    args,
                },
            });
        }
        if input.peek(syn::token::Bracket) {
            let idx = parse_index(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Local(x),
                rhs: Rhs::Index { arr: first, idx },
            });
        }
        // `x = y;` — a bare local, no operator.
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Local(x),
                rhs: Rhs::Operand(Operand::Local(first)),
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Local(x),
            rhs: Rhs::Binop {
                a: Box::new(Operand::Local(first)),
                op,
                b: Box::new(b),
            },
        });
    }
    let a: Operand = input.parse()?;
    // `x = 5;` — a bare integer, no operator.
    if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Local(x),
            rhs: Rhs::Operand(a),
        });
    }
    let op = parse_binop(input)?;
    let b: Operand = input.parse()?;
    input.parse::<Token![;]>()?;
    Ok(Stmt::Bind {
        target: Target::Local(x),
        rhs: Rhs::Binop {
            a: Box::new(a),
            op,
            b: Box::new(b),
        },
    })
}
