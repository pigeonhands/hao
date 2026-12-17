//! The `syn` grammar: `Parse` impls and `parse_*` helpers.

use proc_macro2::Span;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, Block, Expr, Ident, LitInt, Token};

use super::model::{
    Arg, Catch, Cond, IfCond, Import, ManagedBody, MethodDecl, Operand, ResultSource, Stmt,
    TypeDecl, TypeKind,
};
use super::ty::LocalType;

pub(super) mod kw {
    syn::custom_keyword!(exception);
    syn::custom_keyword!(types);
    syn::custom_keyword!(methods);
    syn::custom_keyword!(params);
    syn::custom_keyword!(result);
    syn::custom_keyword!(body);
    syn::custom_keyword!(catch);
    syn::custom_keyword!(from_class);
    syn::custom_keyword!(module);
    syn::custom_keyword!(import);
    syn::custom_keyword!(shared);
    syn::custom_keyword!(groups);
    syn::custom_keyword!(imported);
    syn::custom_keyword!(new);
    syn::custom_keyword!(str);
    syn::custom_keyword!(len);
    syn::custom_keyword!(raw);
    syn::custom_keyword!(out);
    syn::custom_keyword!(switch);
    syn::custom_keyword!(case);
    syn::custom_keyword!(default);
    syn::custom_keyword!(null);
    syn::custom_keyword!(array);
    syn::custom_keyword!(is);
    syn::custom_keyword!(init_array);
    syn::custom_keyword!(boxed_params);
}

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

/// Parse a binop operator token into its `OpCode` ident (`@binop_code`).
pub(super) fn parse_binop(input: ParseStream) -> syn::Result<Ident> {
    let name = if input.peek(Token![<<]) {
        input.parse::<Token![<<]>()?;
        "Shl"
    } else if input.peek(Token![>>]) {
        input.parse::<Token![>>]>()?;
        "Shr"
    } else if input.peek(Token![==]) {
        input.parse::<Token![==]>()?;
        "Ceq"
    } else if input.peek(Token![+]) {
        input.parse::<Token![+]>()?;
        "Add"
    } else if input.peek(Token![-]) {
        input.parse::<Token![-]>()?;
        "Sub"
    } else if input.peek(Token![*]) {
        input.parse::<Token![*]>()?;
        "Mul"
    } else if input.peek(Token![/]) {
        input.parse::<Token![/]>()?;
        "Div"
    } else if input.peek(Token![%]) {
        input.parse::<Token![%]>()?;
        "Rem"
    } else if input.peek(Token![&]) {
        input.parse::<Token![&]>()?;
        "And"
    } else if input.peek(Token![|]) {
        input.parse::<Token![|]>()?;
        "Or"
    } else if input.peek(Token![^]) {
        input.parse::<Token![^]>()?;
        "Xor"
    } else if input.peek(Token![<]) {
        input.parse::<Token![<]>()?;
        "Clt"
    } else if input.peek(Token![>]) {
        input.parse::<Token![>]>()?;
        "Cgt"
    } else {
        return Err(input.error("expected a binary operator"));
    };
    Ok(Ident::new(name, Span::call_site()))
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

pub(super) fn parse_block_stmts(input: ParseStream) -> syn::Result<Vec<Stmt>> {
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        out.push(content.parse()?);
    }
    Ok(out)
}

fn parse_index(input: ParseStream) -> syn::Result<Operand> {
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
fn parse_operand_or_const(input: ParseStream) -> syn::Result<Operand> {
    if input.peek(Token![const]) {
        input.parse::<Token![const]>()?;
        return Ok(Operand::Const(input.parse()?));
    }
    input.parse()
}

/// Whether the stream starts with `typeof(` (a reserved word, so it is matched
/// with `parse_any` rather than as a custom keyword).
fn peek_typeof(input: ParseStream) -> bool {
    let fork = input.fork();
    matches!(fork.call(Ident::parse_any), Ok(id) if id == "typeof") && fork.peek(syn::token::Paren)
}

/// Consume `typeof(T)` and return `T`.
fn parse_typeof(input: ParseStream) -> syn::Result<LocalType> {
    input.call(Ident::parse_any)?; // `typeof`
    let content;
    parenthesized!(content in input);
    content.parse()
}

/// Parse the right-hand side shared by `result = <source>;` and
/// `return <source>;` (consuming the trailing `;`): a `const <expr>`, a bare
/// local, a `recv.m(args)` instance call, or an `m(args)` direct call.
fn parse_result_source(input: ParseStream) -> syn::Result<ResultSource> {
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
                return Ok(Stmt::Return);
            }
            return Ok(Stmt::ReturnValue(parse_result_source(input)?));
        }
        // `for x: Ty in arr { .. }`
        if input.peek(Token![for]) {
            input.parse::<Token![for]>()?;
            let x: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            let ty: LocalType = input.parse()?;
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
            return Ok(Stmt::SetResult(parse_result_source(input)?));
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
                return Ok(Stmt::DiscardRecvCall {
                    recv: first,
                    m,
                    args,
                });
            }
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::DiscardCall { m: first, args });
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

/// A composable `if`/`while` condition: leaves joined by `&&`/`||` (with `||`
/// binding looser), negated with `!`, and grouped with parentheses.
fn parse_cond(input: ParseStream) -> syn::Result<Cond> {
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
    if input.peek(Token![==]) {
        input.parse::<Token![==]>()?;
        let b: Ident = input.parse()?;
        return Ok(IfCond::Eq { a: first, b });
    }
    if input.peek(Token![!=]) {
        input.parse::<Token![!=]>()?;
        let b: Ident = input.parse()?;
        return Ok(IfCond::Ne { a: first, b });
    }
    if input.peek(Token![<]) {
        input.parse::<Token![<]>()?;
        let b: Ident = input.parse()?;
        return Ok(IfCond::Cmp {
            a: first,
            op: Ident::new("Clt", Span::call_site()),
            b,
        });
    }
    if input.peek(Token![>]) {
        input.parse::<Token![>]>()?;
        let b: Ident = input.parse()?;
        return Ok(IfCond::Cmp {
            a: first,
            op: Ident::new("Cgt", Span::call_site()),
            b,
        });
    }
    if input.peek(kw::is) {
        input.parse::<kw::is>()?;
        let ty: LocalType = input.parse()?;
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

fn parse_let(input: ParseStream) -> syn::Result<Stmt> {
    input.parse::<Token![let]>()?;
    let dst: Ident = input.parse()?;
    input.parse::<Token![:]>()?;
    let ty: LocalType = input.parse()?;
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
                let _: LocalType = input.parse()?;
                if input.peek(Token![,]) {
                    input.parse::<Token![,]>()?;
                }
            }
            input.parse::<Token![>]>()?;
        }
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::LetNewObj {
            dst,
            ty,
            type_name,
            args,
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
    if matches!(ty, LocalType::I32) && input.peek(kw::len) && input.peek2(syn::token::Paren) {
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
        return Ok(Stmt::LetFieldAddr {
            dst,
            ty,
            obj,
            field,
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
            return Ok(Stmt::LetStaticField {
                dst,
                ty,
                type_name: first,
                field,
            });
        }
        if input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let m: Ident = input.parse()?;
            if input.peek(syn::token::Paren) {
                let args = parse_args(input)?;
                input.parse::<Token![;]>()?;
                return Ok(Stmt::LetRecvCall {
                    dst,
                    ty,
                    recv: first,
                    m,
                    args,
                });
            }
            // `let x: ty = obj.Field;` — field read (no call parens).
            input.parse::<Token![;]>()?;
            // `obj.Length` is an array's length (`ldlen`) — the property form of
            // `len(obj)`.
            if m == "Length" {
                return Ok(Stmt::LetLen { dst, arr: first });
            }
            return Ok(Stmt::LetField {
                dst,
                ty,
                obj: first,
                field: m,
            });
        }
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::LetCall {
                dst,
                ty,
                m: first,
                args,
            });
        }
        if input.peek(syn::token::Bracket) {
            let idx = parse_index(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::LetArrayIndex {
                dst,
                ty,
                arr: first,
                idx,
            });
        }
        // `x as T` (`unbox.any`) / `x as! T` (`castclass`).
        if input.peek(Token![as]) {
            input.parse::<Token![as]>()?;
            let bang = input.peek(Token![!]);
            if bang {
                input.parse::<Token![!]>()?;
            }
            let target: LocalType = input.parse()?;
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
        return Ok(Stmt::LetBinop {
            dst,
            ty,
            a: Operand::Local(first),
            op,
            b,
        });
    }
    // RHS starting with a literal: bare constant, or binop with a literal left operand.
    let a: Operand = input.parse()?;
    if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        // A bare numeric constant (int or float); the declared type picks the load.
        return Ok(Stmt::LetConst { dst, ty, v: a });
    }
    let op = parse_binop(input)?;
    let b: Operand = input.parse()?;
    input.parse::<Token![;]>()?;
    Ok(Stmt::LetBinop { dst, ty, a, op, b })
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
            return Ok(Stmt::StaticFieldStore {
                type_name: x,
                field,
                val: a,
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::StaticFieldStoreBinop {
            type_name: x,
            field,
            a,
            op,
            b,
        });
    }
    // `recv.m(args);` or `obj.Field = val;`
    if input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let m: Ident = input.parse()?;
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::VoidRecvCall { recv: x, m, args });
        }
        // field write: `obj.Field = val;` or `obj.Field = a <op> b;`
        input.parse::<Token![=]>()?;
        let a: Operand = input.parse()?;
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(Stmt::FieldStore {
                obj: x,
                field: m,
                val: a,
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::FieldStoreBinop {
            obj: x,
            field: m,
            a,
            op,
            b,
        });
    }
    // `m(args);`
    if input.peek(syn::token::Paren) {
        let args = parse_args(input)?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::VoidCall { m: x, args });
    }
    // `arr[idx] = val;`
    if input.peek(syn::token::Bracket) {
        let idx = parse_index(input)?;
        input.parse::<Token![=]>()?;
        let val: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::ArrayStore { arr: x, idx, val });
    }
    // compound assignment
    if let Some(op) = parse_compound(input)? {
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Compound { x, op, b });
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
            return Ok(Stmt::AssignRecvCall {
                x,
                recv: first,
                m,
                args,
            });
        }
        if input.peek(syn::token::Paren) {
            let args = parse_args(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::AssignCall { x, m: first, args });
        }
        if input.peek(syn::token::Bracket) {
            let idx = parse_index(input)?;
            input.parse::<Token![;]>()?;
            return Ok(Stmt::AssignArrayIndex { x, arr: first, idx });
        }
        // `x = y;` — a bare local, no operator.
        if input.peek(Token![;]) {
            input.parse::<Token![;]>()?;
            return Ok(Stmt::Assign {
                x,
                src: Operand::Local(first),
            });
        }
        let op = parse_binop(input)?;
        let b: Operand = input.parse()?;
        input.parse::<Token![;]>()?;
        return Ok(Stmt::AssignBinop {
            x,
            a: Operand::Local(first),
            op,
            b,
        });
    }
    let a: Operand = input.parse()?;
    // `x = 5;` — a bare integer, no operator.
    if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        return Ok(Stmt::Assign { x, src: a });
    }
    let op = parse_binop(input)?;
    let b: Operand = input.parse()?;
    input.parse::<Token![;]>()?;
    Ok(Stmt::AssignBinop { x, a, op, b })
}

/// Parse a compound-assignment operator (`+=` etc.), if present.
fn parse_compound(input: ParseStream) -> syn::Result<Option<Ident>> {
    let name = if input.peek(Token![+=]) {
        input.parse::<Token![+=]>()?;
        "Add"
    } else if input.peek(Token![-=]) {
        input.parse::<Token![-=]>()?;
        "Sub"
    } else if input.peek(Token![*=]) {
        input.parse::<Token![*=]>()?;
        "Mul"
    } else if input.peek(Token![&=]) {
        input.parse::<Token![&=]>()?;
        "And"
    } else if input.peek(Token![|=]) {
        input.parse::<Token![|=]>()?;
        "Or"
    } else if input.peek(Token![^=]) {
        input.parse::<Token![^=]>()?;
        "Xor"
    } else {
        return Ok(None);
    };
    Ok(Some(Ident::new(name, Span::call_site())))
}

fn parse_params(input: ParseStream) -> syn::Result<Vec<(Ident, LocalType)>> {
    let content;
    parenthesized!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let ty: LocalType = content.parse()?;
        out.push((name, ty));
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

fn parse_types(input: ParseStream) -> syn::Result<Vec<TypeDecl>> {
    let content;
    braced!(content in input);
    parse_type_entries(&content)
}

/// The comma-separated `Name: kind(expr)` entries (kind: `class`/`valuetype`/
/// `array` wrap a type reference; `sig` takes a ready `TypeSig`) of a `types` block, from an
/// already-opened stream (shared by the braced `types {}` and the bridge's
/// parenthesized `types(..)`).
pub(super) fn parse_type_entries(content: ParseStream) -> syn::Result<Vec<TypeDecl>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind_id: Ident = content.call(Ident::parse_any)?;
        let kind = match kind_id.to_string().as_str() {
            "class" => TypeKind::Class,
            "valuetype" => TypeKind::ValueType,
            "array" => TypeKind::Array,
            "sig" => TypeKind::Sig,
            _ => {
                return Err(syn::Error::new(
                    kind_id.span(),
                    "type kind must be class/valuetype/array/sig",
                ))
            }
        };
        let inner;
        parenthesized!(inner in content);
        let expr: Expr = inner.parse()?;
        out.push(TypeDecl { name, kind, expr });
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

/// `import { type Name [: valuetype] = <TypeName>; <kind> name = <WellKnownMethod>; .. }`
/// Parse the `{ [kind] <Method>, .. }` body of a `class` group import.
fn parse_group_methods(group: ParseStream) -> syn::Result<Vec<(Ident, Option<Ident>, syn::Path)>> {
    let mut methods = Vec::new();
    while !group.is_empty() {
        // Optional leading kind (`static` default, or `virtual`/`instance`/`ctor`):
        // a kind word not followed by `::` (which would start a path).
        let kind = {
            let fork = group.fork();
            match fork.call(Ident::parse_any) {
                Ok(k)
                    if matches!(
                        k.to_string().as_str(),
                        "static" | "virtual" | "instance" | "ctor"
                    ) && !fork.peek(Token![::]) =>
                {
                    Some(group.call(Ident::parse_any)?)
                }
                // No explicit kind → derived from the catalog.
                _ => None,
            }
        };
        let wk: syn::Path = group.parse()?;
        methods.push((last_segment(&wk)?, kind, wk));
        if group.peek(Token![,]) {
            group.parse::<Token![,]>()?;
        }
    }
    Ok(methods)
}

pub(crate) fn parse_imports(input: ParseStream) -> syn::Result<Vec<Import>> {
    let content;
    braced!(content in input);
    let mut out = Vec::new();
    while !content.is_empty() {
        if content.peek(Token![type]) {
            content.parse::<Token![type]>()?;
            let name: Ident = content.parse()?;
            let value_type = if content.peek(Token![:]) {
                content.parse::<Token![:]>()?;
                let vt: Ident = content.call(Ident::parse_any)?;
                if vt != "valuetype" {
                    return Err(syn::Error::new(vt.span(), "expected `valuetype`"));
                }
                true
            } else {
                false
            };
            content.parse::<Token![=]>()?;
            let ty: Expr = content.parse()?;
            out.push(Import::Type {
                name,
                value_type,
                ty,
            });
        } else if content
            .fork()
            .call(Ident::parse_any)
            .map(|i| i == "valuetype")
            .unwrap_or(false)
        {
            // `valuetype <TypePath>;` — a value-type import (no methods).
            content.call(Ident::parse_any)?; // `valuetype`
            let ty: syn::Path = content.parse()?;
            out.push(Import::Type {
                name: last_segment(&ty)?,
                value_type: true,
                ty: path_to_expr(ty),
            });
        } else if content
            .fork()
            .call(Ident::parse_any)
            .map(|i| i == "class")
            .unwrap_or(false)
        {
            content.call(Ident::parse_any)?; // `class`
                                             // Generic-instance group: `class Name<Args> = <OpenPath> { methods }`.
                                             // `Name` is the Rust-side name (and group key), `<Args>` the type
                                             // arguments, `<OpenPath>` the open generic type; each method is imported
                                             // instantiated. Detected by an ident immediately followed by `<`.
            let is_generic_group = {
                let fork = content.fork();
                fork.parse::<Ident>().is_ok() && fork.peek(Token![<])
            };
            if is_generic_group {
                let type_name: Ident = content.parse()?;
                content.parse::<Token![<]>()?;
                let mut type_args = Vec::new();
                while !content.peek(Token![>]) {
                    type_args.push(content.parse()?);
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                content.parse::<Token![>]>()?;
                content.parse::<Token![=]>()?;
                let ty: syn::Path = content.parse()?;
                let group;
                braced!(group in content);
                let methods = parse_group_methods(&group)?;
                out.push(Import::Group {
                    type_name,
                    ty,
                    type_args,
                    methods,
                });
                continue;
            }
            let ty: syn::Path = content.parse()?;
            let type_name = last_segment(&ty)?;
            // `class <TypePath>;` is a bare class-type import; `class <TypePath>
            // { .. }` also imports its methods.
            if !content.peek(syn::token::Brace) {
                out.push(Import::Type {
                    name: type_name,
                    value_type: false,
                    ty: path_to_expr(ty),
                });
                if content.peek(Token![;]) {
                    content.parse::<Token![;]>()?;
                }
                continue;
            }
            let group;
            braced!(group in content);
            let methods = parse_group_methods(&group)?;
            out.push(Import::Group {
                type_name,
                ty,
                type_args: Vec::new(),
                methods,
            });
        } else {
            // An explicit call-kind keyword (`static`/`virtual`/`instance`/`ctor`,
            // not followed by `::`) → `<kind> name = <wk>`. `static` is a Rust
            // keyword, so detect it with `parse_any` before trying a path.
            let kind = {
                let fork = content.fork();
                match fork.call(Ident::parse_any) {
                    Ok(k)
                        if matches!(
                            k.to_string().as_str(),
                            "static" | "virtual" | "instance" | "ctor"
                        ) && !fork.peek(Token![::]) =>
                    {
                        Some(content.call(Ident::parse_any)?)
                    }
                    _ => None,
                }
            };
            let generic_method = {
                let fork = content.fork();
                fork.parse::<Ident>().is_ok() && fork.peek(Token![<])
            };
            if kind.is_some() || generic_method {
                let name: Ident = content.parse()?;
                let method_args = parse_method_args(&content)?;
                content.parse::<Token![=]>()?;
                let wk: Expr = content.parse()?;
                out.push(Import::Method {
                    name,
                    kind,
                    wk,
                    method_args,
                });
            } else {
                // `name = <wk>` (flat method, derived kind) or `<Path>;` (bare
                // registry import), told apart by whether an `=` follows the path.
                let path: syn::Path = content.parse()?;
                if content.peek(Token![=]) {
                    content.parse::<Token![=]>()?;
                    let wk: Expr = content.parse()?;
                    out.push(Import::Method {
                        name: last_segment(&path)?,
                        kind: None,
                        wk,
                        method_args: Vec::new(),
                    });
                } else {
                    out.push(Import::Bare {
                        name: last_segment(&path)?,
                        path,
                    });
                }
            }
        }
        if content.peek(Token![;]) {
            content.parse::<Token![;]>()?;
        }
    }
    Ok(out)
}

/// A generic method import's `<A, B>` type arguments, if present.
fn parse_method_args(input: ParseStream) -> syn::Result<Vec<LocalType>> {
    let mut args = Vec::new();
    if input.peek(Token![<]) {
        input.parse::<Token![<]>()?;
        while !input.peek(Token![>]) {
            args.push(input.parse()?);
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        input.parse::<Token![>]>()?;
    }
    Ok(args)
}

/// A path as an expression (for `corlib_type(<path>)`), so a bare `class
/// <Path>;` type import reuses the `Import::Type` lowering.
fn path_to_expr(path: syn::Path) -> Expr {
    Expr::Path(syn::ExprPath {
        attrs: Vec::new(),
        qself: None,
        path,
    })
}

/// The last segment of a path (`Marshal` of `…::Marshal`), as the body-facing
/// name for a grouped import.
fn last_segment(path: &syn::Path) -> syn::Result<Ident> {
    path.segments
        .last()
        .map(|s| s.ident.clone())
        .ok_or_else(|| syn::Error::new_spanned(path, "expected a path with a final segment"))
}

fn parse_methods(input: ParseStream) -> syn::Result<Vec<MethodDecl>> {
    let content;
    braced!(content in input);
    parse_method_entries(&content)
}

/// The comma-separated `name: kind expr` entries of a `methods` block, from an
/// already-opened stream (shared by the braced `methods {}` and the bridge's
/// parenthesized `methods(..)`).
pub(super) fn parse_method_entries(content: ParseStream) -> syn::Result<Vec<MethodDecl>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let name: Ident = content.parse()?;
        content.parse::<Token![:]>()?;
        let kind: Ident = content.call(Ident::parse_any)?;
        let expr: Expr = content.parse()?;
        out.push(MethodDecl { name, kind, expr });
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(out)
}

impl Parse for ManagedBody {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut params = Vec::new();
        let mut from_class = false;
        // A `&mut Module` to resolve bound types/fields against. Either a leading
        // `module: <expr>,` (standalone) or injected via `@from_class module(..)`.
        let mut module: Option<Expr> = None;
        // A result type injected by `dotnet_class!` via `@from_class result(ty)`
        // (from the `fn … -> ty`), so the body omits the usual `result: ty`.
        let mut injected_result: Option<LocalType> = None;
        // Shared types/methods injected by `dotnet_class!`'s class-level
        // `import {}` via `@from_class … shared( types(..) methods(..) )`, so every
        // method body can reference the once-imported deps.
        let mut injected_types = Vec::new();
        let mut bridged_groups = Vec::new();
        let mut bridged_ctors = Vec::new();
        let mut imported = Vec::new();
        if input.peek(Token![@]) {
            input.parse::<Token![@]>()?;
            input.parse::<kw::from_class>()?;
            if input.peek(kw::module) {
                input.parse::<kw::module>()?;
                let content;
                parenthesized!(content in input);
                module = Some(content.parse()?);
            }
            if input.peek(kw::result) {
                input.parse::<kw::result>()?;
                let content;
                parenthesized!(content in input);
                injected_result = Some(content.parse()?);
            }
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            if input.peek(kw::shared) {
                input.parse::<kw::shared>()?;
                let sh;
                parenthesized!(sh in input);
                if sh.peek(kw::types) {
                    sh.parse::<kw::types>()?;
                    let inner;
                    parenthesized!(inner in sh);
                    injected_types = parse_type_entries(&inner)?;
                }
                // `imported( name = <&ManagedMethod>, .. )` — pre-built import
                // methods (kind already derived/resolved at class scope).
                if sh.peek(kw::imported) {
                    sh.parse::<kw::imported>()?;
                    let inner;
                    parenthesized!(inner in sh);
                    while !inner.is_empty() {
                        let name: Ident = inner.parse()?;
                        inner.parse::<Token![=]>()?;
                        let expr: Expr = inner.parse()?;
                        imported.push((name, expr));
                        if inner.peek(Token![,]) {
                            inner.parse::<Token![,]>()?;
                        }
                    }
                }
                // `groups( Type: [ctor] Method Method, Type2: Method )` —
                // type-qualified call names of class-level group imports (the
                // methods arrive pre-built via `imported(..)`). A `ctor <Method>`
                // marks the group's constructor, so `new Type(..)` resolves it.
                if sh.peek(kw::groups) {
                    sh.parse::<kw::groups>()?;
                    let inner;
                    parenthesized!(inner in sh);
                    while !inner.is_empty() {
                        let ty: Ident = inner.parse()?;
                        inner.parse::<Token![:]>()?;
                        while inner.peek(Ident) {
                            // optional `ctor` marker before the ctor member
                            let is_ctor = {
                                let fork = inner.fork();
                                matches!(fork.call(Ident::parse_any), Ok(k) if k == "ctor")
                                    && fork.peek(Ident)
                            };
                            if is_ctor {
                                inner.call(Ident::parse_any)?; // consume `ctor`
                                let m: Ident = inner.parse()?;
                                bridged_ctors.push((ty.clone(), m.clone()));
                                bridged_groups.push((ty.clone(), m));
                            } else {
                                let m: Ident = inner.parse()?;
                                bridged_groups.push((ty.clone(), m));
                            }
                        }
                        if inner.peek(Token![,]) {
                            inner.parse::<Token![,]>()?;
                        }
                    }
                }
            }
            input.parse::<Token![,]>()?;
            from_class = true;
        }

        // Standalone `module: <expr>,` (not allowed together with @from_class,
        // which injects its own module).
        if !from_class && input.peek(kw::module) {
            input.parse::<kw::module>()?;
            input.parse::<Token![:]>()?;
            module = Some(input.parse()?);
            input.parse::<Token![,]>()?;
        }

        // Well-known imports the macro resolves itself (requires a module).
        let mut imports = Vec::new();
        if input.peek(kw::import) {
            input.parse::<kw::import>()?;
            imports = parse_imports(input)?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        let exception = if input.peek(kw::exception) {
            input.parse::<kw::exception>()?;
            input.parse::<Token![:]>()?;
            let e: Expr = input.parse()?;
            input.parse::<Token![,]>()?;
            Some(e)
        } else {
            None
        };

        // Shared (class-level) imports come first, then the body's own.
        let mut types = injected_types;
        if input.peek(kw::types) {
            input.parse::<kw::types>()?;
            types.extend(parse_types(input)?);
            input.parse::<Token![,]>()?;
        }
        let mut methods = Vec::new();
        if input.peek(kw::methods) {
            input.parse::<kw::methods>()?;
            methods.extend(parse_methods(input)?);
            input.parse::<Token![,]>()?;
        }
        if !from_class && input.peek(kw::params) {
            input.parse::<kw::params>()?;
            params = parse_params(input)?;
            input.parse::<Token![,]>()?;
        }

        let (result, result_default) = if input.peek(kw::result) {
            // An explicit `result: ty [= default]`: required for a standalone
            // body, and still allowed with an injected type when a slot default
            // is needed (it wins over the injected type).
            input.parse::<kw::result>()?;
            input.parse::<Token![:]>()?;
            let result: LocalType = input.parse()?;
            let result_default = if input.peek(Token![=]) {
                input.parse::<Token![=]>()?;
                Some(input.parse::<LitInt>()?)
            } else {
                None
            };
            input.parse::<Token![,]>()?;
            (result, result_default)
        } else if let Some(r) = injected_result {
            // The return type came from the surrounding `fn … -> ty`.
            (r, None)
        } else {
            return Err(input.error("expected `result: <type>`"));
        };

        input.parse::<kw::body>()?;
        let body = parse_block_stmts(input)?;

        let catch = if input.peek(Token![,]) && input.peek2(kw::catch) {
            input.parse::<Token![,]>()?;
            input.parse::<kw::catch>()?;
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
            Some(Catch {
                binding,
                result_binding,
                body,
            })
        } else {
            None
        };

        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }

        Ok(ManagedBody {
            module,
            imports,
            bridged_groups,
            bridged_ctors,
            imported,
            exception,
            types,
            methods,
            params,
            result,
            result_default,
            body,
            catch,
        })
    }
}
