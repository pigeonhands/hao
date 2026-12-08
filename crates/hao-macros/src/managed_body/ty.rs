//! The local/param/result type token (`$ty:tt`) and its `TypeSig` mapping.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, Expr, Ident, LitInt, Type};

/// A local/param/result type token (`$ty:tt`).
#[derive(Clone)]
pub(crate) enum LocalType {
    I32,
    I64,
    Nint,
    U8,
    F32,
    F64,
    Bool,
    String,
    Object,
    Array(Box<LocalType>),
    /// `{ expr }` — a verbatim `TypeSig` expression.
    Expr(Expr),
    /// A `types`-declared name.
    Named(Ident),
    /// `bind(T)` — a Rust type `T: DotnetType`; its .NET type is resolved against
    /// the module at build time. Only valid with a module in scope.
    Bind(Box<Type>),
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
        // `bind(T)` — a bound Rust type, resolved against the module.
        if input.peek(Ident) {
            let ahead = input.fork();
            let id: Ident = ahead.call(Ident::parse_any)?;
            if id == "bind" && ahead.peek(syn::token::Paren) {
                input.call(Ident::parse_any)?; // consume `bind`
                let content;
                parenthesized!(content in input);
                let ty: Type = content.parse()?;
                return Ok(LocalType::Bind(Box::new(ty)));
            }
        }
        let id = input.call(Ident::parse_any)?;
        Ok(match id.to_string().as_str() {
            "i32" => LocalType::I32,
            "i64" => LocalType::I64,
            "nint" => LocalType::Nint,
            "u8" => LocalType::U8,
            "f32" => LocalType::F32,
            "f64" => LocalType::F64,
            "bool" => LocalType::Bool,
            "string" => LocalType::String,
            "object" => LocalType::Object,
            _ => LocalType::Named(id),
        })
    }
}

impl LocalType {
    /// The bound Rust type `T` if this is `bind(T)`.
    pub(crate) fn bind_type(&self) -> Option<&Type> {
        match self {
            LocalType::Bind(t) => Some(t),
            _ => None,
        }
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
            LocalType::Expr(e) => quote!(#e),
            LocalType::Named(id) => quote!(#id.clone()),
            // A bound type's signature is resolved against the module in the
            // preamble (see codegen); it is never produced inline.
            LocalType::Bind(_) => quote!(::core::compile_error!(
                "bind(T) is only valid as a parameter or `construct` target, not here"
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

    /// `@push_lit`: push a constant of this type.
    pub(crate) fn push_lit(&self, v: &LitInt) -> TokenStream {
        match self {
            LocalType::I64 => quote!(__e.ldc_i8(#v);),
            // i32 (and anything else that was valid under @push_lit i32)
            _ => quote!(__e.ldc_i4(#v);),
        }
    }
}
