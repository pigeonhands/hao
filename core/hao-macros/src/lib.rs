//! Procedural macros for authoring .NET IL with [`hao`](https://docs.rs/hao):
//! method bodies (`managed_body!`, `callchain!`), classes (`dotnet_class!`)
//! and the registry derives.
//!
//! These are re-exported by `hao`, so use them as `hao::callchain!`,
//! `hao::managed_body!`, `hao::dotnet_class!` and
//! `#[derive(hao::dotnet::bind::DotnetObject)]` — not from here directly. The
//! examples below are illustrative (this crate can't depend on `hao`, so they
//! can't compile here); the canonical, compiling versions live on the `hao`
//! re-exports.
//!
//! The generated code refers to hao through absolute `::hao::…` paths (this
//! crate cannot depend on `hao` without a cycle), so `hao` adds
//! `extern crate self as hao;` for its own in-crate uses.
//!
//! A crate that reaches hao through another path (a re-export, a renamed
//! dependency) names it with `crate = <path>`. The function-like macros take
//! it as a leading argument:
//!
//! ```ignore
//! let body = my_sdk::hao::managed_body! {
//!     crate = ::my_sdk::hao,
//!     params(n: i32),
//!     result: i32,
//!     body { return n; },
//! };
//! ```
//!
//! and the derives in the item's `#[registry(..)]` (or, for `DotnetObject`,
//! `#[dotnet(..)]`) attribute:
//!
//! ```ignore
//! #[derive(my_sdk::hao::TypeRegistry, Clone, Copy)]
//! #[registry(crate = ::my_sdk::hao, namespace = "Game", assembly = "Game")]
//! enum GameType { Player }
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]

use proc_macro::TokenStream;

mod binding_class;
mod callchain;
mod crate_path;
mod dotnet_class;
mod dotnet_object;
mod managed_body;
mod registry;
mod type_token;

/// `callchain!` — a `MethodBody` for an `[UnmanagedCallersOnly]` native-call
/// chain run in one cooperative-GC scope. See `hao::callchain!` for the full
/// grammar.
///
/// ```ignore
/// let body = hao::callchain! {
///     imports: &imports,
///     methods { get_parent: parent_ptr, get_name: name_ptr },
///     params(node: i64, result_ptr: nint),
///     errors { err_no_parent = 1 },
///     chain {
///         let parent = get_parent(node) else err_no_parent;
///         let name = get_name(parent);
///     },
///     returns result_ptr: NameResult { name: name },
/// };
/// ```
#[proc_macro]
pub fn callchain(input: TokenStream) -> TokenStream {
    crate_path::expand_with_crate_path(input.into(), |input| {
        let chain: callchain::CallChain = syn::parse2(input)?;
        Ok(callchain::expand(&chain))
    })
    .into()
}

/// `managed_body!` — a `MethodBody` of managed calls with typed locals and
/// imperative control flow (`let`, arithmetic, `if`/`while`/`loop`/`for`/
/// `switch`, `try`/`catch`/`finally`, arrays, `return`). See
/// `hao::managed_body!` for the full grammar.
///
/// ```ignore
/// // int Double(int n) => n + n;
/// let body = hao::managed_body! {
///     params(n: i32),
///     result: i32,
///     body {
///         let d: i32 = n + n;
///         return d;
///     },
/// };
/// ```
///
/// Any value can go to any destination: `o.F = g(x);`, `T::F = arr[i];`,
/// `arr[i] = f();`, `_ = new T();` and `return a + b;` take the same right-hand
/// sides as a `let` (except `array(n)`, `len(arr)` and `new(<value>)`, which
/// need the type a `let` declares).
///
/// With an optional `module: <expr>,`, a `bind(T)` parameter/local (`T:
/// DotnetType`) resolves its .NET type and fields, so the body can read/write
/// them or `new` the object (the expansion is then `Result<MethodBody>`):
///
/// ```ignore
/// let body = hao::managed_body! {
///     module: &mut module,
///     params(p: bind(Player)),
///     result: (),
///     body {
///         let h: i32 = p.Health;   // ldfld
///         let h2: i32 = h + 10;
///         p.Health = h2;           // stfld
///         return;
///     },
/// }?;
/// ```
///
/// `import { .. }` entries are registry values: a `#[derive(TypeRegistry)]`
/// type (`type L = SystemType::Console;`, `class SystemType::Console;`,
/// `valuetype <T>;` to force a value type) or a `#[derive(MethodRegistry)]`
/// method, from hao's catalog or your own. Each resolves through its registry,
/// so a nested type is scoped to its enclosing type, a type is referenced from
/// the assembly it lives in, and a method's call kind is the registry's unless
/// written out (`instance m = MyMethod::M;`).
///
/// An `import { class .. }` group imports registry methods of one type; a body
/// calls them as `recv.Method(..)` and constructs the type with `new
/// Type(..)`, which emits a `newobj` of the group's constructor taking that
/// many arguments. Which members are constructors comes from the catalog
/// (`ListTMethod::New` is declared `ctor`), so they need no marking here.
/// Among constructors with the same number of parameters, the first imported
/// wins; import only the one you mean:
///
/// ```ignore
/// let body = hao::managed_body! {
///     module: &mut module,
///     import {
///         class List<i32> = SystemCollectionsGenericType::List_1 {
///             ListTMethod::New, ListTMethod::NewCapacity, ListTMethod::Add,
///         }
///     }
///     result: i32,
///     body {
///         let l: List<i32> = new List<i32>(const 4);   // List(int capacity)
///         l.Add(const 1);
///         return const 1;
///     },
/// }?;
/// ```
#[proc_macro]
pub fn managed_body(input: TokenStream) -> TokenStream {
    crate_path::expand_with_crate_path(input.into(), |input| {
        let body: managed_body::ManagedBody = syn::parse2(input)?;
        Ok(managed_body::expand(&body))
    })
    .into()
}

/// `il_emit!` — the [`managed_body!`] statement language, emitted into an
/// existing [`Emitter`](hao::dotnet::il::Emitter) instead of building a whole
/// body. Use it to inject readable IL into a method you are patching, through
/// [`MethodBody::insert_with`](hao::dotnet::il::MethodBody::insert_with), rather
/// than hand-writing `Instruction`s.
///
/// It takes `emitter: <&mut Emitter expr>,` then the same sections as
/// `managed_body!` (`module:`, `import`, `types`, `methods`, `this:`, `params`,
/// `result:`, `body`), with two differences:
///
/// - There is no epilogue: the statements emit in place and fall through to
///   whatever follows. `params`/`this` name the arguments of the method being
///   patched, read where they appear.
/// - `result:` is optional (void when omitted). A `return;` / `return <value>;`
///   leaves the whole method; a value needs a `result: <type>` matching the
///   method's return type, or it is a compile error. There is no `exception:`
///   or trailing `catch` — use a `try { .. } catch (..) { .. }` statement.
///
/// With a `module:` the expansion is fallible (`hao::error::Result<()>`), like
/// `managed_body!`; without one it is `()` and cannot use module-needing forms.
///
/// ```ignore
/// // Prepend a guard to `void Take(int amount)`: `if (amount < 0) return;`
/// body.insert_with(0, |e| hao::il_emit! {
///     emitter: e,
///     params(amount: i32),
///     body {
///         if amount < const 0 { return; }
///     },
/// });
/// ```
#[proc_macro]
pub fn il_emit(input: TokenStream) -> TokenStream {
    crate_path::expand_with_crate_path(input.into(), |input| {
        let emit: managed_body::IlEmit = syn::parse2(input)?;
        Ok(managed_body::expand_il_emit(&emit))
    })
    .into()
}

/// `binding_class!` — declare one managed class's runtime bindings in a single
/// block, generating a `MethodRegistry` enum (static-analysis / import path) and
/// a `hao_runtime::binding::Binding` static per method (lazy runtime resolution).
/// See the `binding_class` module docs for the grammar.
///
/// ```ignore
/// binding_class! {
///     ControlMethod on GodotType::Control;
///     instance get_global_position = "get_GlobalPosition" () -> { GodotType::Vector2 };
///     instance is_visible_in_tree  = "IsVisibleInTree"    () -> bool;
///     static   print               = "Print"              (object) -> void first "System.String";
/// }
/// ```
#[proc_macro]
pub fn binding_class(input: TokenStream) -> TokenStream {
    crate_path::expand_with_crate_path(input.into(), |input| {
        let block: binding_class::BindingClass = syn::parse2(input)?;
        Ok(binding_class::expand(&block))
    })
    .into()
}

/// `dotnet_class!` — declare a .NET class (a `static class` of static methods,
/// or an instance `class` with fields, auto-properties and constructors),
/// returning `hao::error::Result<Entry<TypeDef>>`. See `hao::dotnet_class!` for
/// the full grammar.
///
/// ```ignore
/// let point = hao::dotnet_class! { &mut module =>
///     class "App".Point {
///         prop X: i32;                 // backing field + get_X/set_X + a Property row
///         ctor(x: i32) = ctor_body;    // else a default ctor is generated
///         fn Translate(self, dx: i32) -> () = translate_body;  // instance method
///     }
/// }?;
/// ```
///
/// A parameter may be `bind(T)` (for `T: DotnetType`): dotnet_class! resolves its
/// .NET type for the signature and forwards its module into `managed { .. }`
/// bodies, so they can read/write the argument's fields or `new` one:
///
/// ```ignore
/// let heals = hao::dotnet_class! { &mut module =>
///     static class "App".Heals {
///         fn Heal(p: bind(Player)) -> () = managed {
///             body { let h: i32 = p.Health; p.Health = h + 10; return; }
///         };
///     }
/// }?;
/// ```
///
/// Naming the class `as <RustName>` (and dropping the `<module> =>` prefix) makes
/// the macro *generate* that Rust binding instead of returning an `Entry`: it
/// defines `RustName` (a `DotnetType` bound to the .NET class) plus
/// `RustName::register(module)` (define the type) and `RustName::bind(module)`
/// (resolve an existing one as a `TypeDefOrRef`). `as` only renames the Rust
/// side — the .NET target is unchanged — so `bind(RustName)` works with no
/// separate `#[derive]`:
///
/// ```ignore
/// hao::dotnet_class! { class "Game".Player as PlayerRust { field Health: i32; } }
/// let player = PlayerRust::register(&mut module)?;   // define the .NET type
/// let r = PlayerRust::bind(&mut module)?;            // ...or resolve an existing one
/// // ...then use `bind(PlayerRust)` anywhere a bound arg is taken.
/// ```
///
/// Prefix the class with `bind` to *resolve* an existing type instead of
/// registering one: members are signature-only (`field X: ty;`, `fn F(..) -> r;`,
/// no body). The expression form returns the resolved `Entry`; `bind class … as
/// RustName` makes a resolve-only binding (`RustName::bind` + a handle resolver
/// per declared method, no `register`):
///
/// ```ignore
/// hao::dotnet_class! { bind class "Game".Player as PlayerRust {
///     field Health: i32;
///     fn Bump(by: i32) -> ();
/// } }
/// let bump = PlayerRust::Bump(&mut module)?;   // handle to the existing method
/// ```
#[proc_macro]
pub fn dotnet_class(input: TokenStream) -> TokenStream {
    crate_path::expand_with_crate_path(input.into(), |input| {
        let class: dotnet_class::DotnetClass = syn::parse2(input)?;
        dotnet_class::expand(&class)
    })
    .into()
}

/// Derives `hao::dotnet::bind::DotnetObject` for a struct — the general "bind a
/// Rust value to a named .NET object" interface, not tied to any one consumer.
/// `#[dotnet(name = "Ns.Type")]` sets the .NET type (default: the struct name);
/// `#[dotnet(rename = "F")]` on a field sets its .NET field name.
///
/// ```ignore
/// use hao::dotnet::bind::DotnetObject;
///
/// #[derive(DotnetObject)]
/// #[dotnet(name = "Game.Player")]
/// struct Player {
///     #[dotnet(rename = "Health")]
///     health: i32,
///     name: String,
/// }
///
/// // Describes the value as a `DotnetInstance` (type full-name + field values);
/// // a consumer (the VM, an IL emitter, ...) resolves it against a module.
/// let instance = Player { health: 100, name: "hero".into() }.dotnet_object();
/// assert_eq!(instance.type_name, "Game.Player");
/// ```
///
/// See `hao::dotnet::bind` for the interface and value model; `hao_vm::IntoVmObject`
/// is one consumer, resolving the description against a module and running it.
#[proc_macro_derive(DotnetObject, attributes(dotnet))]
pub fn derive_dotnet_object(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    crate_path::expand_derive_with_crate_path(input, "dotnet", dotnet_object::expand).into()
}

/// Derives the type-registry surface for an enum whose variants name .NET types
/// (see `registry`): `NAMESPACE`/`from_type_name`/`name`/`metadata_name`/`full_name`
/// and `module` (both `const fn`),
/// a `TypeName` impl (with `is_value_type` from `#[registry(value_type)]`), and a
/// `RegistryImport` impl. Self-contained (no `strum` needed). On the enum,
/// `#[registry(namespace = "..", module = <WellKnownModule>)]` for a built-in BCL
/// assembly or `#[registry(namespace = "..", assembly = "Name")]` for a custom DLL
/// (`namespace` may instead name a [`NamespaceRegistry`] variant, and
/// `member_of = <Aggregate>` gives the aggregate `enclosing`/`from_nested` return);
/// on a variant, `#[registry(value_type)]`, `#[registry(module = <WellKnownModule>)]`
/// (assembly override), or `#[registry(name = "List`1")]`. The enum should be `Copy`.
#[proc_macro_derive(TypeRegistry, attributes(registry))]
pub fn derive_type_registry(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    crate_path::expand_derive_with_crate_path(input, "registry", |input| {
        Ok(registry::expand_type_registry(input))
    })
    .into()
}

/// Derives a *namespace registry* for an enum whose variants name .NET namespaces
/// (see `registry`). Each variant carries `#[registry(name = "System.Text", types =
/// <TypeRegistry>, nested(<Variant>(<TypeRegistry>), ..))]`; the enum's
/// `#[registry(types = <Aggregate>)]` names the aggregate enum the derive generates,
/// one variant per listed type registry, and `#[aggregate(..)]` attributes go on it.
/// Generates `ALL`/`name` (a `const fn`)/`from_name`/`Display` on the namespace enum,
/// and on the aggregate `namespace`/`from_full_name`/`enclosing`/`from_nested`/
/// `full_name`/`metadata_full_name`/`module`, a `TypeName` impl, and `From` both ways.
/// Each listed type registry names its variant as its namespace
/// (`#[registry(namespace = <Enum>::<Variant>)]`), checked at compile time.
#[proc_macro_derive(NamespaceRegistry, attributes(registry, aggregate))]
pub fn derive_namespace_registry(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    crate_path::expand_derive_with_crate_path(
        input,
        "registry",
        registry::expand_namespace_registry,
    )
    .into()
}

/// Derives a *method registry* for an enum whose variants name a declaring type's
/// methods (see `registry`). `#[registry(on = <Type>)]` on the enum names the
/// declaring type (any `TypeName`); each variant carries `#[sig(<kind> "<name>"
/// ( <ty>, .. ) -> <ty>)]`. Generates a `RegistryImport` impl (the static/metadata
/// path, so the methods import like hao's built-in `WellKnownMethod`s, including bare
/// `import { M; }`), an inherent `import_instantiated(module, type_args,
/// method_args)` for the generic-instance / generic-method forms, plus inherent
/// `const fn`s `method_name()`/`param_count()`/`is_instance()`/
/// `generic_param_count()`/`declaring()` (the runtime path, to name a native
/// lookup without a `Module`). `#[registry(member_of = WellKnownMethod::Group)]`
/// additionally generates `From<Self>` into that aggregate.
#[proc_macro_derive(MethodRegistry, attributes(registry, sig))]
pub fn derive_method_registry(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    crate_path::expand_derive_with_crate_path(input, "registry", registry::expand_method_registry)
        .into()
}

/// Derives a *field registry* for an enum whose variants name a declaring type's
/// fields (see `registry`). `#[registry(on = <Type>)]` names the declaring type;
/// each variant carries `#[field(<static?> "<name>" : <ty>)]`. Generates a
/// `RegistryImport` impl (a field `MemberToken`) plus inherent `field_name()`/
/// `is_static()`/`declaring()` and `emit_load`/`emit_store` (import + emit
/// `ldfld`/`stfld` / `ldsfld`/`stsfld` against an `Emitter`, no body macro).
#[proc_macro_derive(FieldRegistry, attributes(registry, field))]
pub fn derive_field_registry(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    crate_path::expand_derive_with_crate_path(input, "registry", registry::expand_field_registry)
        .into()
}
