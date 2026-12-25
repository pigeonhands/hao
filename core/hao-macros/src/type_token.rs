//! The type-token grammar shared by `managed_body!` (params, locals, results,
//! casts) and `dotnet_class!` (field, property and method signatures): one
//! parser and one primitive table, so both macros accept the same spellings.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned, ToTokens};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, Expr, Ident, Token, Type};

/// A built-in primitive type keyword.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Primitive {
    Bool,
    /// A UTF-16 code unit.
    Char,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    Nint,
    Nuint,
    F32,
    F64,
    String,
    Object,
}

/// How a numeric literal is pushed for a given destination type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LiteralWidth {
    /// `ldc.i4` (every integer type up to 32 bits, `bool`, `char`).
    Int32,
    /// `ldc.i4` of the unsigned value, reinterpreted (`uint` above `int.MaxValue`).
    UInt32,
    /// `ldc.i8`.
    Int64,
    /// `ldc.i8` of the unsigned value, reinterpreted.
    UInt64,
    /// `ldc.i4` then `conv.i` / `conv.u`.
    Native { unsigned: bool },
    /// `ldc.r4`.
    Float32,
    /// `ldc.r8`.
    Float64,
}

impl Primitive {
    /// The primitive named by a type keyword. `u4` is accepted as an older
    /// spelling of `u32`.
    pub(crate) fn from_keyword(keyword: &str) -> Option<Self> {
        Some(match keyword {
            "bool" => Self::Bool,
            "char" => Self::Char,
            "i8" => Self::I8,
            "u8" => Self::U8,
            "i16" => Self::I16,
            "u16" => Self::U16,
            "i32" => Self::I32,
            "u32" | "u4" => Self::U32,
            "i64" => Self::I64,
            "u64" => Self::U64,
            "nint" => Self::Nint,
            "nuint" => Self::Nuint,
            "f32" => Self::F32,
            "f64" => Self::F64,
            "string" => Self::String,
            "object" => Self::Object,
            _ => return None,
        })
    }

    /// The keyword this primitive is written as.
    pub(crate) fn keyword(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Char => "char",
            Self::I8 => "i8",
            Self::U8 => "u8",
            Self::I16 => "i16",
            Self::U16 => "u16",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::Nint => "nint",
            Self::Nuint => "nuint",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::String => "string",
            Self::Object => "object",
        }
    }

    /// The `PrimitiveType` variant name.
    fn primitive_type(self) -> &'static str {
        match self {
            Self::Bool => "Boolean",
            Self::Char => "Char",
            Self::I8 => "I1",
            Self::U8 => "U1",
            Self::I16 => "I2",
            Self::U16 => "U2",
            Self::I32 => "I4",
            Self::U32 => "U4",
            Self::I64 => "I8",
            Self::U64 => "U8",
            Self::Nint => "I",
            Self::Nuint => "U",
            Self::F32 => "R4",
            Self::F64 => "R8",
            Self::String => "String",
            Self::Object => "Object",
        }
    }

    /// The `SystemType` variant naming this primitive's corlib type.
    pub(crate) fn system_type(self) -> &'static str {
        match self {
            Self::Bool => "Boolean",
            Self::Char => "Char",
            Self::I8 => "SByte",
            Self::U8 => "Byte",
            Self::I16 => "Int16",
            Self::U16 => "UInt16",
            Self::I32 => "Int32",
            Self::U32 => "UInt32",
            Self::I64 => "Int64",
            Self::U64 => "UInt64",
            Self::Nint => "IntPtr",
            Self::Nuint => "UIntPtr",
            Self::F32 => "Single",
            Self::F64 => "Double",
            Self::String => "String",
            Self::Object => "Object",
        }
    }

    /// Whether a value of this type is a value type (everything but `string`
    /// and `object`), so `box` boxes it.
    pub(crate) fn is_value_type(self) -> bool {
        !matches!(self, Self::String | Self::Object)
    }

    /// Whether arithmetic and comparisons on this type use the unsigned
    /// (`.un`) opcodes.
    pub(crate) fn is_unsigned(self) -> bool {
        matches!(
            self,
            Self::Bool | Self::Char | Self::U8 | Self::U16 | Self::U32 | Self::U64 | Self::Nuint
        )
    }

    pub(crate) fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// How a numeric literal is pushed into this type; `None` for `string`/`object`.
    pub(crate) fn literal_width(self) -> Option<LiteralWidth> {
        Some(match self {
            Self::Bool | Self::Char | Self::I8 | Self::U8 | Self::I16 | Self::U16 | Self::I32 => {
                LiteralWidth::Int32
            }
            Self::U32 => LiteralWidth::UInt32,
            Self::I64 => LiteralWidth::Int64,
            Self::U64 => LiteralWidth::UInt64,
            Self::Nint => LiteralWidth::Native { unsigned: false },
            Self::Nuint => LiteralWidth::Native { unsigned: true },
            Self::F32 => LiteralWidth::Float32,
            Self::F64 => LiteralWidth::Float64,
            Self::String | Self::Object => return None,
        })
    }

    /// The `conv.*` turning a stacked number of type `source` into this numeric
    /// type; nothing when they are the same. A widened integer is extended by
    /// `source`'s signedness.
    pub(crate) fn convert_from(self, source: Self) -> TokenStream {
        if self == source {
            return TokenStream::new();
        }
        let opcode = match self {
            Self::I8 => "Conv_I1",
            Self::U8 => "Conv_U1",
            Self::I16 => "Conv_I2",
            Self::U16 | Self::Char => "Conv_U2",
            Self::I32 => "Conv_I4",
            Self::U32 => "Conv_U4",
            Self::I64 | Self::U64 | Self::Nint | Self::Nuint | Self::F32 | Self::F64 => {
                return TypeToken::Primitive(self).result_conv(Some(source))
            }
            Self::Bool | Self::String | Self::Object => return TokenStream::new(),
        };
        let opcode = format_ident!("{}", opcode);
        quote!(__e.op(::hao::dotnet::il::OpCode::#opcode);)
    }

    /// `TypeSig::Primitive(PrimitiveType::…)`.
    pub(crate) fn type_sig(self) -> TokenStream {
        let variant = format_ident!("{}", self.primitive_type());
        quote!(::hao::dotnet::signature::TypeSig::Primitive(
            ::hao::dotnet::signature::PrimitiveType::#variant
        ))
    }
}

/// A type token: a parameter, local, result, field or signature type.
#[derive(Clone)]
pub(crate) enum TypeToken {
    Primitive(Primitive),
    /// `[T]` — a single-dimension array.
    Array(Box<TypeToken>),
    /// `*T` — an unmanaged pointer (`TypeSig::ptr`), e.g. `*u8`.
    Ptr(Box<TypeToken>),
    /// `&T` — a managed reference / byref (`TypeSig::ByRef`), e.g. the `&int` a
    /// field address (`ldflda`) or an `out`/`ref` parameter has.
    ByRef(Box<TypeToken>),
    /// `{ expr }` — a verbatim `TypeSig` expression.
    Expr(Expr),
    /// A `types`/`import`-declared name (`managed_body!` only).
    Named(Ident),
    /// `Open<Arg, ..>` — a generic instance (e.g. `List<object>`), built inline as
    /// a `TypeSig::GenericInst`. `open_type` is an import-bound open type (a
    /// `TypeSig`); the args are ordinary type tokens.
    Generic {
        open_type: Ident,
        type_args: Vec<TypeToken>,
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

/// Parse a `<A, B, ..>` type-argument list (the `<` not yet consumed).
pub(crate) fn parse_type_args(input: ParseStream) -> syn::Result<Vec<TypeToken>> {
    input.parse::<Token![<]>()?;
    let mut args = Vec::new();
    while !input.peek(Token![>]) {
        args.push(input.parse()?);
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
    }
    input.parse::<Token![>]>()?;
    Ok(args)
}

impl Parse for TypeToken {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(syn::token::Bracket) {
            let content;
            bracketed!(content in input);
            return Ok(TypeToken::Array(Box::new(content.parse()?)));
        }
        // `*T` — an unmanaged pointer; `&T` — a managed reference (byref).
        if input.peek(Token![*]) {
            input.parse::<Token![*]>()?;
            return Ok(TypeToken::Ptr(Box::new(input.parse()?)));
        }
        if input.peek(Token![&]) {
            input.parse::<Token![&]>()?;
            return Ok(TypeToken::ByRef(Box::new(input.parse()?)));
        }
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            return Ok(TypeToken::Expr(content.parse()?));
        }
        if input.peek(syn::token::Paren) {
            let content;
            parenthesized!(content in input);
            if !content.is_empty() {
                return Err(content.error("expected `()` for void"));
            }
            return Ok(TypeToken::Void);
        }
        // `bind(T)` / `register(T)` — a bound Rust type, resolved against the module.
        if input.peek(Ident::peek_any) {
            let ahead = input.fork();
            let id: Ident = ahead.call(Ident::parse_any)?;
            if (id == "bind" || id == "register") && ahead.peek(syn::token::Paren) {
                let is_register = id == "register";
                input.call(Ident::parse_any)?; // consume `bind`/`register`
                let content;
                parenthesized!(content in input);
                let ty: Box<Type> = Box::new(content.parse()?);
                return Ok(if is_register {
                    TypeToken::Register(ty)
                } else {
                    TypeToken::Bind(ty)
                });
            }
        }
        let id = input.call(Ident::parse_any)?;
        if let Some(p) = Primitive::from_keyword(&id.to_string()) {
            return Ok(TypeToken::Primitive(p));
        }
        if input.peek(Token![<]) {
            let type_args = parse_type_args(input)?;
            return Ok(TypeToken::Generic {
                open_type: id,
                type_args,
            });
        }
        Ok(TypeToken::Named(id))
    }
}

impl ToTokens for TypeToken {
    /// Re-emit the surface syntax, for forwarding a signature's types into a
    /// nested macro invocation.
    fn to_tokens(&self, out: &mut TokenStream) {
        match self {
            TypeToken::Primitive(p) => format_ident!("{}", p.keyword()).to_tokens(out),
            TypeToken::Array(elem) => out.extend(quote!([#elem])),
            TypeToken::Ptr(inner) => out.extend(quote!(*#inner)),
            TypeToken::ByRef(inner) => out.extend(quote!(&#inner)),
            TypeToken::Expr(e) => out.extend(quote!({ #e })),
            TypeToken::Named(id) => id.to_tokens(out),
            TypeToken::Generic {
                open_type,
                type_args,
            } => out.extend(quote!(#open_type<#(#type_args),*>)),
            TypeToken::Bind(t) => out.extend(quote!(bind(#t))),
            TypeToken::Register(t) => out.extend(quote!(register(#t))),
            TypeToken::Void => out.extend(quote!(())),
        }
    }
}

impl TypeToken {
    /// The primitive, if this is one.
    pub(crate) fn primitive(&self) -> Option<Primitive> {
        match self {
            TypeToken::Primitive(p) => Some(*p),
            TypeToken::Array(_)
            | TypeToken::Ptr(_)
            | TypeToken::ByRef(_)
            | TypeToken::Expr(_)
            | TypeToken::Named(_)
            | TypeToken::Generic { .. }
            | TypeToken::Bind(_)
            | TypeToken::Register(_)
            | TypeToken::Void => None,
        }
    }

    /// The bound Rust type `T` if this is `bind(T)` or `register(T)`.
    pub(crate) fn bind_type(&self) -> Option<&Type> {
        match self {
            TypeToken::Bind(t) | TypeToken::Register(t) => Some(t),
            TypeToken::Primitive(_)
            | TypeToken::Array(_)
            | TypeToken::Ptr(_)
            | TypeToken::ByRef(_)
            | TypeToken::Expr(_)
            | TypeToken::Named(_)
            | TypeToken::Generic { .. }
            | TypeToken::Void => None,
        }
    }

    /// Whether this bound type should register `T` if the module lacks it
    /// (`register(T)`), vs merely resolve it (`bind(T)`).
    pub(crate) fn is_ensure(&self) -> bool {
        matches!(self, TypeToken::Register(_))
    }

    /// The `TypeSig` expression for this type, built inline.
    pub(crate) fn type_sig(&self) -> TokenStream {
        self.type_sig_with(&|name| quote!(#name))
    }

    /// As [`type_sig`](Self::type_sig), reading each `types`/`import` name
    /// through the binding `named` gives for it (a `TypeSig` or a reference to
    /// one).
    pub(crate) fn type_sig_with(&self, named: &dyn Fn(&Ident) -> TokenStream) -> TokenStream {
        match self {
            TypeToken::Primitive(p) => p.type_sig(),
            TypeToken::Array(inner) => {
                let inner = inner.type_sig_with(named);
                quote!(::hao::dotnet::signature::TypeSig::sz_array(#inner))
            }
            TypeToken::Ptr(inner) => {
                let inner = inner.type_sig_with(named);
                quote!(::hao::dotnet::signature::TypeSig::ptr(#inner))
            }
            TypeToken::ByRef(inner) => {
                let inner = inner.type_sig_with(named);
                quote!(::hao::dotnet::signature::TypeSig::ByRef(::std::boxed::Box::new(#inner)))
            }
            TypeToken::Expr(e) => quote!(#e),
            // The binding is a `TypeSig` or any depth of reference to one.
            TypeToken::Named(id) => {
                let binding = named(id);
                quote!(::hao::dotnet::signature::TypeSig::clone(&#binding))
            }
            // A generic instance built inline: the open type is the import-bound
            // `TypeSig` (cloned), the args are their own type sigs.
            TypeToken::Generic {
                open_type,
                type_args,
            } => {
                let open_type = named(open_type);
                let args = type_args.iter().map(|a| a.type_sig_with(named));
                quote!(::hao::dotnet::signature::TypeSig::GenericInst {
                    generic: ::std::boxed::Box::new(
                        ::hao::dotnet::signature::TypeSig::clone(&#open_type),
                    ),
                    args: ::std::vec![ #(#args),* ],
                })
            }
            // A bound type's signature is resolved against the module in the
            // preamble; it is never produced inline.
            TypeToken::Bind(t) | TypeToken::Register(t) => {
                quote_spanned!(syn::spanned::Spanned::span(t)=> ::core::compile_error!(
                    "bind(T)/register(T) is only valid as a parameter, result or `new` target, not here"
                ))
            }
            TypeToken::Void => quote!(::hao::dotnet::signature::TypeSig::VOID),
        }
    }

    /// The conversion that turns a stacked value of type `source` into this
    /// result type. A narrower integer is extended by its own signedness: a
    /// `u32` zero-extends into an `i64`, an `i32` sign-extends into a `u64`.
    /// With an unknown `source`, this type's signedness decides.
    pub(crate) fn result_conv(&self, source: Option<Primitive>) -> TokenStream {
        let conv = |op: &str| {
            let op = format_ident!("{}", op);
            quote!(__e.op(::hao::dotnet::il::OpCode::#op);)
        };
        // Integers narrower than 32 bits are already extended on the stack.
        let zero_extends = matches!(
            source,
            Some(Primitive::U32 | Primitive::U64 | Primitive::Nuint)
        );
        let sign_extends = matches!(
            source,
            Some(
                Primitive::I8 | Primitive::I16 | Primitive::I32 | Primitive::I64 | Primitive::Nint
            )
        );
        // `conv.r4`/`conv.r8` read an integer as signed.
        let from_unsigned = zero_extends.then(|| conv("Conv_R_Un"));
        match self.primitive() {
            Some(Primitive::I64) if zero_extends => conv("Conv_U8"),
            Some(Primitive::I64) => conv("Conv_I8"),
            Some(Primitive::U64) if sign_extends => conv("Conv_I8"),
            Some(Primitive::U64) => conv("Conv_U8"),
            Some(Primitive::Nint) if zero_extends => conv("Conv_U"),
            Some(Primitive::Nint) => conv("Conv_I"),
            Some(Primitive::Nuint) if sign_extends => conv("Conv_I"),
            Some(Primitive::Nuint) => conv("Conv_U"),
            Some(Primitive::F32) => {
                let to_float = conv("Conv_R4");
                quote!(#from_unsigned #to_float)
            }
            Some(Primitive::F64) => {
                let to_float = conv("Conv_R8");
                quote!(#from_unsigned #to_float)
            }
            Some(
                Primitive::Bool
                | Primitive::Char
                | Primitive::I8
                | Primitive::U8
                | Primitive::I16
                | Primitive::U16
                | Primitive::I32
                | Primitive::U32
                | Primitive::String
                | Primitive::Object,
            )
            | None => quote!(),
        }
    }
}
