//! `let` statements and their right-hand-side forms.

use syn::parse::ParseStream;
use syn::{parenthesized, Block, Expr, Ident, Token};

use super::super::model::{Operand, Rhs, Stmt, Target};
use super::expr::{
    parse_args, parse_binop, parse_index, parse_operand_or_const, parse_typeof, peek_typeof,
};
use super::kw;
use crate::type_token::{Primitive, TypeToken};

pub(super) fn parse_let(input: ParseStream) -> syn::Result<Stmt> {
    input.parse::<Token![let]>()?;
    let dst: Ident = input.parse()?;
    input.parse::<Token![:]>()?;
    let ty: TypeToken = input.parse()?;
    input.parse::<Token![=]>()?;

    if input.peek(kw::new) {
        input.parse::<kw::new>()?;
        // `let dst: bind(T) = new(<expr>);` — construct from a Rust value's fields.
        if input.peek(syn::token::Paren) {
            let content;
            parenthesized!(content in input);
            let value: Expr = content.parse()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Construct { dst, ty, value });
        }
        // `let dst: ty = new <Type>(args);` — newobj via the `<Type>` group's ctor.
        // `new List<object>()` is allowed too: the type args are redundant with the
        // local's own type (`ty`) and the ctor was imported already instantiated, so
        // the group is keyed by the open name — consume and discard the `<..>`.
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
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Let {
                dst,
                ty: Box::new(ty),
            },
            rhs: Rhs::NewObj { type_name, args },
        });
    }

    if input.peek(kw::str) {
        input.parse::<kw::str>()?;
        let s: Expr = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetStr { dst, ty, s });
    }
    // A bare string literal RHS: no `str` tag needed (a bare int RHS already
    // works via the `Operand` fallback below).
    if input.peek(syn::LitStr) {
        let s: Expr = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetStr { dst, ty, s });
    }
    if input.peek(kw::raw) {
        input.parse::<kw::raw>()?;
        input.parse::<Token![|]>()?;
        let binding: Ident = input.parse()?;
        input.parse::<Token![|]>()?;
        let body: Block = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetRaw {
            dst,
            ty,
            binding,
            body,
        });
    }
    // `len(arr)` builtin, only for `: i32`.
    if matches!(ty, TypeToken::Primitive(Primitive::I32))
        && input.peek(kw::len)
        && input.peek2(syn::token::Paren)
    {
        input.parse::<kw::len>()?;
        let content;
        parenthesized!(content in input);
        let arr: Ident = content.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetLen { dst, arr });
    }
    // `boxed_params()` — an object[] of every param, each boxed.
    if input.peek(kw::boxed_params) && input.peek2(syn::token::Paren) {
        input.parse::<kw::boxed_params>()?;
        let content;
        parenthesized!(content in input);
        if !content.is_empty() {
            return Err(content.error("`boxed_params()` takes no arguments"));
        }
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetBoxedParams { dst, ty });
    }
    // `typeof(T)` — materialize a `System.Type` into the declared local.
    if peek_typeof(input) {
        let target = parse_typeof(input)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetTypeof { dst, ty, target });
    }
    // `array(n)` — allocate an array of the declared `[T]` element type
    // (`newarr`). The count is a managed local, an integer literal, or a
    // compile-time `const <expr>`.
    if input.peek(kw::array) && input.peek2(syn::token::Paren) {
        input.parse::<kw::array>()?;
        let content;
        parenthesized!(content in input);
        let n = parse_operand_or_const(&content)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetArrayAlloc { dst, ty, n });
    }
    // `box x` — the value-type local `x` boxed into the declared (object) local.
    if input.peek(Token![box]) {
        input.parse::<Token![box]>()?;
        let src: Ident = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetBox { dst, ty, src });
    }
    // `&obj.Field` — the address of a bound local's field (`ldflda`).
    if input.peek(Token![&]) {
        input.parse::<Token![&]>()?;
        let obj: Ident = input.parse()?;
        input.parse::<Token![.]>()?;
        let field: Ident = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Let {
                dst,
                ty: Box::new(ty),
            },
            rhs: Rhs::FieldAddr { obj, field },
        });
    }
    // RHS starting with an ident: call / recv-call / array-index / binop. `null`
    // lexes as an ident, so exclude it and let the bare-operand fallback handle it.
    if input.peek(Ident) && !input.peek(kw::null) {
        let first: Ident = input.parse()?;
        // `Type::Field` — a static field read (`ldsfld`).
        if input.peek(Token![::]) {
            input.parse::<Token![::]>()?;
            let field: Ident = input.parse()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Let {
                    dst,
                    ty: Box::new(ty),
                },
                rhs: Rhs::Static {
                    type_name: first,
                    field,
                },
            });
        }
        if input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let m: Ident = input.parse()?;
            if input.peek(syn::token::Paren) {
                let args = parse_args(input)?;
                input.parse::<Token![;]>()?;
                return Ok(Stmt::Bind {
                    target: Target::Let {
                        dst,
                        ty: Box::new(ty),
                    },
                    rhs: Rhs::Call {
                        recv: Some(first),
                        m,
                        args,
                    },
                });
            }
            // `let x: ty = obj.Field;` — field read (no call parens). On an array
            // local, `arr.Length` is its length instead (decided when lowering,
            // where the local's type is known).
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Let {
                    dst,
                    ty: Box::new(ty),
                },
                rhs: Rhs::Field {
                    obj: first,
                    field: m,
                },
            });
        }
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Bind {
                target: Target::Let {
                    dst,
                    ty: Box::new(ty),
                },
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
                target: Target::Let {
                    dst,
                    ty: Box::new(ty),
                },
                rhs: Rhs::Index { arr: first, idx },
            });
        }
        // `x as T` (`unbox.any`) / `x as! T` (`castclass`).
        if input.peek(Token![as]) {
            input.parse::<Token![as]>()?;
            let bang = input.peek(Token![!]);
            if bang {
                input.parse::<Token![!]>()?;
            }
            let target: TypeToken = input.parse()?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::LetCast {
                dst,
                ty,
                src: first,
                target,
                unbox: !bang,
            });
        }
        // binop with a local left operand.
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Bind {
            target: Target::Let {
                dst,
                ty: Box::new(ty),
            },
            rhs: Rhs::Binop {
                a: Box::new(Operand::Local(first)),
                op,
                b: Box::new(b),
            },
        });
    }
    // RHS starting with a literal: bare constant, or binop with a literal left operand.
    let a: Operand = input.parse()?;
    if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        // A bare numeric constant (int or float); the declared type picks the load.
        return Ok(Stmt::Bind {
            target: Target::Let {
                dst,
                ty: Box::new(ty),
            },
            rhs: Rhs::Operand(a),
        });
    }
    let op = parse_binop(input)?;
    let b: Operand = input.parse()?;
    input.parse::<Token![;]>()?;
    Ok(Stmt::Bind {
        target: Target::Let {
            dst,
            ty: Box::new(ty),
        },
        rhs: Rhs::Binop {
            a: Box::new(a),
            op,
            b: Box::new(b),
        },
    })
}
