//! The `syn` grammar: `Parse` impls and `parse_*` helpers.

use syn::parse::{Parse, ParseStream};
use syn::{parenthesized, Block, Expr, Ident, LitInt, Token};

use super::model::{Catch, ManagedBody, ThisParam};
use crate::type_token::TypeToken;

mod decls;
mod exceptions;
mod expr;
mod let_stmt;
mod rhs;
mod stmt;

pub(crate) use decls::{parse_imports, path_to_expr};
use decls::{parse_methods, parse_params, parse_type_entries, parse_types};
use stmt::parse_block_stmts;

pub(super) mod kw {

    syn::custom_keyword!(exception);
    syn::custom_keyword!(types);
    syn::custom_keyword!(methods);
    syn::custom_keyword!(params);
    syn::custom_keyword!(this);
    syn::custom_keyword!(result);
    syn::custom_keyword!(body);
    syn::custom_keyword!(catch);
    syn::custom_keyword!(finally);
    syn::custom_keyword!(fault);
    syn::custom_keyword!(throw);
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

impl Parse for ManagedBody {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut params = Vec::new();
        let mut this: Option<ThisParam> = None;
        let mut from_class = false;
        // A `&mut Module` to resolve bound types/fields against. Either a leading
        // `module: <expr>,` (standalone) or injected via `@from_class module(..)`.
        let mut module: Option<Expr> = None;
        // A result type injected by `dotnet_class!` via `@from_class result(ty)`
        // (from the `fn … -> ty`), so the body omits the usual `result: ty`.
        let mut injected_result: Option<TypeToken> = None;
        // Shared types/methods injected by `dotnet_class!`'s class-level
        // `import {}` via `@from_class … shared( types(..) methods(..) )`, so every
        // method body can reference the once-imported deps.
        let mut injected_types = Vec::new();
        let mut bridged_groups = Vec::new();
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
            // `this(<type>, <type full name>)` — the receiver of an instance method.
            if input.peek(kw::this) {
                input.parse::<kw::this>()?;
                let content;
                parenthesized!(content in input);
                let ty: TypeToken = content.parse()?;
                content.parse::<Token![,]>()?;
                let type_name: Expr = content.parse()?;
                this = Some(ThisParam {
                    ty,
                    type_name: Some(type_name),
                });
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
                // `groups( Type: Method Method, Type2: Method )` — type-qualified
                // call names of class-level group imports (the methods arrive
                // pre-built via `imported(..)`; `new Type(..)` finds the
                // constructor among them by its call kind).
                if sh.peek(kw::groups) {
                    sh.parse::<kw::groups>()?;
                    let inner;
                    parenthesized!(inner in sh);
                    while !inner.is_empty() {
                        let ty: Ident = inner.parse()?;
                        inner.parse::<Token![:]>()?;
                        while inner.peek(Ident) {
                            let m: Ident = inner.parse()?;
                            bridged_groups.push((ty.clone(), m));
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
        // `this: <type>,` — an instance method's receiver (`ldarg.0`).
        if !from_class && input.peek(kw::this) && input.peek2(Token![:]) {
            input.parse::<kw::this>()?;
            input.parse::<Token![:]>()?;
            this = Some(ThisParam {
                ty: input.parse()?,
                type_name: None,
            });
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
            let result: TypeToken = input.parse()?;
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
            imported,
            exception,
            types,
            methods,
            this,
            params,
            result,
            result_default,
            body,
            catch,
        })
    }
}
