//! The local/param/result type token (`$ty:tt`) and its `TypeSig` mapping.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, Expr, Ident, Token, Type};

/// A local/param/result type token (`$ty:tt`).
#[derive(Clone)]
pub(crate) enum LocalType {
    I32,
    I64,
    Nint,
    U8,
    /// `uint`.
    U32,
    /// `char`, a UTF-16 code unit.
    Char,
    F32,
    F64,
    Bool,
    String,
    Object,
    Array(Box<LocalType>),
    /// `*T` — an unmanaged pointer (`TypeSig::ptr`), e.g. `*u8`.
    Ptr(Box<LocalType>),
    /// `&T` — a managed reference / byref (`TypeSig::ByRef`), e.g. the `&int` a
    /// field address (`ldflda`) or an `out`/`ref` parameter has.
    ByRef(Box<LocalType>),
    /// `{ expr }` — a verbatim `TypeSig` expression.
    Expr(Expr),
    /// A `types`-declared name.
    Named(Ident),
    /// `Open<Arg, ..>` — a generic instance (e.g. `List<object>`), built inline as a
    /// `TypeSig::GenericInst`. `open` is an import-bound open type (a `TypeSig`); the
    /// args are ordinary type tokens.
    Generic {
        open: Ident,
        args: Vec<LocalType>,
    },
    /// `bind(T)` — a Rust type `T: DotnetType`; its .NET type is resolved against
    /// the module at build time. Only valid with a module in scope.
    Bind(Box<Type>),
    /// `register(T)` — like `bind(T)`, but registers `T`'s .NET type (via its
    /// `as`-generated `T::register`) first if the module doesn't have it yet.
    Register(Box<Type>),
    /// `()` — void (result only).
    Void,
}

impl Parse for LocalType {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(syn::token::Bracket) {
            let content;
            bracketed!(content in input);
            return Ok(LocalType::Array(Box::new(content.parse()?)));
        }
        // `*T` — an unmanaged pointer; `&T` — a managed reference (byref).
        if input.peek(Token![*]) {
            input.parse::<Token![*]>()?;
            return Ok(LocalType::Ptr(Box::new(input.parse()?)));
        }
        if input.peek(Token![&]) {
            input.parse::<Token![&]>()?;
            return Ok(LocalType::ByRef(Box::new(input.parse()?)));
        }
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            return Ok(LocalType::Expr(content.parse()?));
        }
        if input.peek(syn::token::Paren) {
            let content;
            parenthesized!(content in input);
            if !content.is_empty() {
                return Err(content.error("expected `()` for a void result"));
            }
            return Ok(LocalType::Void);
        }
        // `bind(T)` / `register(T)` — a bound Rust type, resolved against the module.
        if input.peek(Ident) {
            let ahead = input.fork();
            let id: Ident = ahead.call(Ident::parse_any)?;
            if (id == "bind" || id == "register") && ahead.peek(syn::token::Paren) {
                let is_register = id == "register";
                input.call(Ident::parse_any)?; // consume `bind`/`register`
                let content;
                parenthesized!(content in input);
                let ty: Box<Type> = Box::new(content.parse()?);
                return Ok(if is_register {
                    LocalType::Register(ty)
                } else {
                    LocalType::Bind(ty)
                });
            }
        }
        let id = input.call(Ident::parse_any)?;
        Ok(match id.to_string().as_str() {
            "i32" => LocalType::I32,
            "i64" => LocalType::I64,
            "nint" => LocalType::Nint,
            "u8" => LocalType::U8,
            "u32" => LocalType::U32,
            "char" => LocalType::Char,
            "f32" => LocalType::F32,
            "f64" => LocalType::F64,
            "bool" => LocalType::Bool,
            "string" => LocalType::String,
            "object" => LocalType::Object,
            // `Open<Arg, ..>` — a generic instance.
            _ if input.peek(Token![<]) => {
                input.parse::<Token![<]>()?;
                let mut args = Vec::new();
                while !input.peek(Token![>]) {
                    args.push(input.parse()?);
                    if input.peek(Token![,]) {
                        input.parse::<Token![,]>()?;
                    }
                }
                input.parse::<Token![>]>()?;
                LocalType::Generic { open: id, args }
            }
            _ => LocalType::Named(id),
        })
    }
}

impl LocalType {
    /// The bound Rust type `T` if this is `bind(T)` or `register(T)`.
    pub(crate) fn bind_type(&self) -> Option<&Type> {
        match self {
            LocalType::Bind(t) | LocalType::Register(t) => Some(t),
            _ => None,
        }
    }

    /// Whether this bound type should register `T` if the module lacks it
    /// (`register(T)`), vs merely resolve it (`bind(T)`).
    pub(crate) fn is_ensure(&self) -> bool {
        matches!(self, LocalType::Register(_))
    }

    /// The `@local_sig`/`@type_sig` expansion for this type.
    pub(crate) fn type_sig(&self) -> TokenStream {
        match self {
            LocalType::I32 => quote!(::hao::dotnet::signature::TypeSig::INT32),
            LocalType::I64 => quote!(::hao::dotnet::signature::TypeSig::INT64),
            LocalType::Nint => quote!(::hao::dotnet::signature::TypeSig::NATIVE_INT),
            LocalType::U8 => quote!(::hao::dotnet::signature::TypeSig::Primitive(
                ::hao::dotnet::signature::PrimitiveType::U1
            )),
            LocalType::U32 => quote!(::hao::dotnet::signature::TypeSig::Primitive(
                ::hao::dotnet::signature::PrimitiveType::U4
            )),
            LocalType::Char => quote!(::hao::dotnet::signature::TypeSig::CHAR),
            LocalType::F32 => quote!(::hao::dotnet::signature::TypeSig::Primitive(
                ::hao::dotnet::signature::PrimitiveType::R4
            )),
            LocalType::F64 => quote!(::hao::dotnet::signature::TypeSig::FLOAT64),
            LocalType::Bool => quote!(::hao::dotnet::signature::TypeSig::BOOL),
            LocalType::String => quote!(::hao::dotnet::signature::TypeSig::STRING),
            LocalType::Object => quote!(::hao::dotnet::signature::TypeSig::OBJECT),
            LocalType::Array(inner) => {
                let inner = inner.type_sig();
                quote!(::hao::dotnet::signature::TypeSig::sz_array(#inner))
            }
            LocalType::Ptr(inner) => {
                let inner = inner.type_sig();
                quote!(::hao::dotnet::signature::TypeSig::ptr(#inner))
            }
            LocalType::ByRef(inner) => {
                let inner = inner.type_sig();
                quote!(::hao::dotnet::signature::TypeSig::ByRef(::std::boxed::Box::new(#inner)))
            }
            LocalType::Expr(e) => quote!(#e),
            LocalType::Named(id) => quote!(#id.clone()),
            // A generic instance built inline: the open type is the import-bound
            // `TypeSig` (cloned), the args are their own type sigs.
            LocalType::Generic { open, args } => {
                let args = args.iter().map(|a| a.type_sig());
                quote!(::hao::dotnet::signature::TypeSig::GenericInst {
                    generic: ::std::boxed::Box::new(#open.clone()),
                    args: ::std::vec![ #(#args),* ],
                })
            }
            // A bound type's signature is resolved against the module in the
            // preamble (see codegen); it is never produced inline.
            LocalType::Bind(_) | LocalType::Register(_) => quote!(::core::compile_error!(
                "bind(T)/register(T) is only valid as a parameter, result or `new` target, not here"
            )),
            LocalType::Void => quote!(::hao::dotnet::signature::TypeSig::VOID),
        }
    }

    /// `@result_conv`: how to convert a stacked i32 to this result type.
    pub(crate) fn result_conv(&self) -> TokenStream {
        match self {
            LocalType::I64 => quote!(__e.op(::hao::dotnet::il::OpCode::Conv_I8);),
            LocalType::Nint => quote!(__e.op(::hao::dotnet::il::OpCode::Conv_I);),
            _ => quote!(),
        }
    }
}
