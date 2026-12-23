//! `binding_class!` — declare one managed class's runtime bindings in a single
//! block, generating both the *static-analysis* path (a `MethodRegistry` enum,
//! so each method resolves/imports against parsed metadata) and the *runtime*
//! path (a `hao_runtime::binding::Binding` static per method, resolved lazily by
//! name + arity when the game is running).
//!
//! One declaration per method yields both halves a runtime-binding crate needs
//! — a `#[derive(MethodRegistry)]` enum *and* a matching block of `Binding`
//! statics — so the two cannot drift apart. The well-named wrapper
//! functions that pick the right `call_*` variant (and add null/`Option`/string
//! logic) stay hand-written and call the generated statics.
//!
//! ```ignore
//! binding_class! {
//!     ControlMethod on GodotType::Control;
//!     /// On-screen position.
//!     instance get_global_position = "get_GlobalPosition" () -> { GodotType::Vector2 };
//!     instance is_visible_in_tree  = "IsVisibleInTree"    () -> bool;
//!     instance set_position        = "set_Position"       ({ GodotType::Vector2 }) -> void;
//!     static   get_instance        = "get_Instance"       () -> { GodotType::SceneTree };
//!     // GD.Print(string), not GD.Print(params object[]): disambiguate by first param.
//!     static   print               = "Print"              (object) -> void first "System.String";
//! }
//! ```
//!
//! expands to (roughly):
//!
//! ```ignore
//! #[allow(clippy::enum_variant_names)]
//! #[derive(::hao::MethodRegistry)]
//! #[registry(on = GodotType::Control, crate = ::hao)]
//! enum ControlMethod {
//!     #[sig(instance "get_GlobalPosition" () -> { GodotType::Vector2 })] GetGlobalPosition,
//!     // ...
//! }
//!
//! /// On-screen position.
//! pub static GET_GLOBAL_POSITION: ::hao_runtime::binding::Binding =
//!     ::hao_runtime::binding::Binding::new(
//!         ControlMethod::GetGlobalPosition.declaring().module(),
//!         ControlMethod::GetGlobalPosition.declaring().full_name(),
//!         ControlMethod::GetGlobalPosition.method_name(),
//!         ControlMethod::GetGlobalPosition.param_count(),
//!     );
//! // ...
//! ```
//!
//! A method line is `<kind> <rust_name> = "<Managed>" ( <sig params> ) -> <sig
//! ret> [first "<Full.Name>"] ;`. `<kind>` is a `#[sig]` call kind
//! (`static`/`instance`/`virtual`/`ctor`); `<rust_name>` is a snake_case
//! identifier the enum variant (PascalCase) and the `Binding` static
//! (UPPER_SNAKE) are derived from; the parameter and return types use the same
//! grammar as `#[sig(..)]` (primitives, `[T]`, `{ TypeName }`). `first` sets the
//! binding's first-parameter type to pick between same-arity overloads. Any
//! `#[doc]`/attributes on a line land on the generated static.
//!
//! A leading `crate = <path>,` names the path the expansion reaches `hao`
//! through; `hao_runtime` is always reached as `::hao_runtime`.

use proc_macro2::{TokenStream, TokenTree};
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{parenthesized, Attribute, Expr, Ident, LitStr, Token};

/// One method line of a `binding_class!` block.
struct Method {
    attrs: Vec<Attribute>,
    /// The `#[sig]` call kind: `static`/`instance`/`virtual`/`ctor`.
    kind: Ident,
    /// The snake_case identity; the enum variant and `Binding` static derive from it.
    rust_name: Ident,
    /// The managed method name.
    managed: LitStr,
    /// The parameter types, verbatim, in `#[sig]` grammar (passed through).
    params: TokenStream,
    /// The return type, verbatim, in `#[sig]` grammar (one token tree).
    ret: TokenTree,
    /// An optional first-parameter type full name, to pick between same-arity overloads.
    first: Option<LitStr>,
}

impl Parse for Method {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        // `static`/`virtual` are keywords, so accept the kind as a raw ident.
        let kind: Ident = input.call(Ident::parse_any)?;
        match kind.to_string().as_str() {
            "static" | "instance" | "virtual" | "ctor" => {}
            other => {
                return Err(syn::Error::new(
                    kind.span(),
                    format!("method kind must be static/instance/virtual/ctor, found `{other}`"),
                ))
            }
        }
        let rust_name: Ident = input.parse()?;
        input.parse::<Token![=]>()?;
        let managed: LitStr = input.parse()?;
        let params_group;
        parenthesized!(params_group in input);
        let params: TokenStream = params_group.parse()?;
        input.parse::<Token![->]>()?;
        // The return type is a single `#[sig]` token tree: an ident (`void`), a
        // `{ TypeName }` brace group, a `[T]` bracket group, or a `( .. )` group.
        let ret: TokenTree = input.step(|cursor| {
            cursor
                .token_tree()
                .ok_or_else(|| cursor.error("expected a return type after `->`"))
        })?;
        let first = if input.peek(Token![;]) {
            None
        } else {
            let kw: Ident = input.call(Ident::parse_any)?;
            if kw != "first" {
                return Err(syn::Error::new(kw.span(), "expected `first \"..\"` or `;`"));
            }
            Some(input.parse::<LitStr>()?)
        };
        input.parse::<Token![;]>()?;
        Ok(Method {
            attrs,
            kind,
            rust_name,
            managed,
            params,
            ret,
            first,
        })
    }
}

/// A whole `binding_class!` block: the enum name, the declaring type, the methods.
pub struct BindingClass {
    enum_name: Ident,
    declaring: Expr,
    methods: Vec<Method>,
}

impl Parse for BindingClass {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let enum_name: Ident = input.parse()?;
        let on: Ident = input.call(Ident::parse_any)?;
        if on != "on" {
            return Err(syn::Error::new(
                on.span(),
                "expected `on <DeclaringType>;` after the registry enum name",
            ));
        }
        let declaring: Expr = input.parse()?;
        input.parse::<Token![;]>()?;
        let mut methods = Vec::new();
        while !input.is_empty() {
            methods.push(input.parse()?);
        }
        Ok(BindingClass {
            enum_name,
            declaring,
            methods,
        })
    }
}

/// `get_global_position` → `GetGlobalPosition`.
fn pascal_case(name: &Ident) -> Ident {
    let mut out = String::new();
    for segment in name.to_string().split('_') {
        let mut chars = segment.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    Ident::new(&out, name.span())
}

/// `get_global_position` → `GET_GLOBAL_POSITION`.
fn upper_snake(name: &Ident) -> Ident {
    Ident::new(&name.to_string().to_uppercase(), name.span())
}

/// Count a method's parameters by its top-level commas (group types such as
/// `{ GodotType::Vector2 }` are one token tree, so their inner commas don't count).
fn param_count(params: &TokenStream) -> usize {
    let mut commas = 0usize;
    let mut any = false;
    for tt in params.clone() {
        any = true;
        if let TokenTree::Punct(p) = &tt {
            if p.as_char() == ',' {
                commas += 1;
            }
        }
    }
    if any {
        commas + 1
    } else {
        0
    }
}

pub fn expand(block: &BindingClass) -> TokenStream {
    let enum_name = &block.enum_name;
    let declaring = &block.declaring;

    let mut variants = Vec::new();
    let mut statics = Vec::new();
    for m in &block.methods {
        let variant = pascal_case(&m.rust_name);
        let static_name = upper_snake(&m.rust_name);
        let kind = &m.kind;
        let managed = &m.managed;
        let params = &m.params;
        let ret = &m.ret;
        let attrs = &m.attrs;

        variants.push(quote! {
            #[sig(#kind #managed ( #params ) -> #ret)]
            #variant,
        });

        let first_param = m.first.as_ref().map(|f| {
            quote! {
                // SAFETY: as above; the first-parameter type only narrows the
                // overload the binding names.
                let binding = unsafe { binding.with_first_param(#f) };
            }
        });
        let n = param_count(&m.params);
        let first_note = m
            .first
            .as_ref()
            .map(|f| format!(", the first a `{}`", f.value()))
            .unwrap_or_default();
        let static_doc = format!(
            "`{}`, taking {n} parameter(s){first_note}. The raw `Binding`; see the \
             module's wrapper function for how it is called.",
            m.managed.value(),
        );
        statics.push(quote! {
            #[doc = #static_doc]
            #(#attrs)*
            pub static #static_name: ::hao_runtime::binding::Binding = {
                // SAFETY: the binding names its method by declaring type, name
                // and arity (and parameter types where given); the module's
                // wrapper function picks the `call*` that matches that signature.
                let binding = unsafe {
                    ::hao_runtime::binding::Binding::new(
                        #enum_name::#variant.declaring().module(),
                        #enum_name::#variant.declaring().full_name(),
                        #enum_name::#variant.method_name(),
                        #enum_name::#variant.param_count(),
                    )
                };
                #first_param
                binding
            };
        });
    }

    let doc = format!(
        "The `{enum_name}` method registry: each variant carries a managed signature \
         for static import, and names the `Binding` static of the same method.",
    );

    quote! {
        #[doc = #doc]
        #[allow(clippy::enum_variant_names)]
        #[derive(::hao::MethodRegistry)]
        #[registry(on = #declaring, crate = ::hao)]
        enum #enum_name {
            #(#variants)*
        }

        #(#statics)*
    }
}
