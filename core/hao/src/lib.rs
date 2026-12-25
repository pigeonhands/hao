//! `hao` reads, edits, creates and writes .NET assemblies.
//!
//! The entry point is [`Module`]:
//!
//! ```no_run
//! use hao::Module;
//!
//! let module = Module::from_path("Example.dll").unwrap();
//!
//! for ty in module.all_types() {
//!     let ty = ty.get();
//!     println!("{}", ty.full_name());
//!     for method in &ty.methods {
//!         println!("\t{}", method.get().name);
//!     }
//! }
//! ```
//!
//! Creating a module from scratch: a static class with one method, its body
//! built with the [`Emitter`](dotnet::il::Emitter):
//!
//! ```
//! use hao::prelude::{well_known::SystemType, *};
//!
//! fn main() -> Result<(), hao::error::HaoError> {
//!     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//!     let object = module.corlib_type(SystemType::Object)?;
//!     let math = module.add_type(TypeDef::new(
//!         TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
//!         "Demo",
//!         "MathUtil",
//!         Some(object),
//!     ));
//!     let add = math.add_method(Method::new(
//!         MethodFlags::Public | MethodFlags::Static,
//!         "Add",
//!         MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
//!     ));
//!     add.get_mut().body = Some(Emitter::build(|e| {
//!         e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
//!     }));
//!
//!     let bytes = module.write()?; // or module.write_to_path("Demo.dll")
//!     assert!(Module::from_bytes(&bytes)?.find_method("Demo.MathUtil", "Add").is_some());
//!     Ok(())
//! }
//! ```
//!
//! - [`dotnet::entries`]: types, methods, fields and the other metadata entries, as shared
//!   [`Entry`](dotnet::entries::Entry) handles, plus custom attribute values.
//! - [`dotnet::signature`]: type and method signatures.
//! - [`dotnet::il`]: method bodies, opcodes, the [`Emitter`](dotnet::il::Emitter) for
//!   building new ones, and [`BlockGraph`](dotnet::il::cfg::BlockGraph) control-flow graphs for
//!   rewriting them.
//! - [`dotnet::module`]: creating modules ([`Module::new`]), importing references and resolving
//!   assemblies.
//! - [`dotnet::csharp`]: C#-like output of declarations and IL.
//! - [`dotnet::md`]: the raw metadata tables and heaps.
//! - [`prelude`]: the common imports, as used above.
//! - [`error`]: [`HaoError`](error::HaoError), returned by everything that can fail.
//!
//! Modules are written with [`Module::write`], which rebuilds the metadata from the entries.
//!
//! Entries are backed by `Rc<RefCell<_>>`, or `Arc<RwLock<_>>` with the `sync` feature.
//!
//! Loading is strict: malformed metadata is an error rather than being skipped.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

// The IL-authoring macros live in `hao-macros` and emit absolute `::hao::…`
// paths; this alias lets those expansions resolve when compiled inside `hao`
// itself (e.g. the inline macro tests).
extern crate self as hao;

pub mod dotnet;
pub mod error;
pub mod io;
pub mod prelude;
#[cfg(feature = "reflect")]
#[cfg_attr(docsrs, doc(cfg(feature = "reflect")))]
pub mod reflect;
pub mod sync;
#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
pub mod testing;

pub use dotnet::{
    module::{resolver, ModulePe},
    Module,
};

/// Emits a [`MethodBody`](dotnet::il::MethodBody) for an `[UnmanagedCallersOnly]`
/// native-call chain — see [`dotnet::il::callchain`](mod@dotnet::il::callchain)
/// for the pattern.
///
/// # Grammar
///
/// ```text
/// callchain! {
///     imports: <expr: &ChainImports>,         // per-module type imports
///     methods { name: <expr: usize>, ... },   // resolved entry points, baked into the IL
///     consts { name: <expr: i64>, ... },      // emit-time constants, baked into the IL
///     params(name: i64 | nint, ...),          // the method's own parameters, in order
///     errors { name = code, ... },            // error exits
///     chain {
///         let x = f(a, b) else err;   // calli, bind result, brfalse -> err
///         let x = f(a);               // calli, bind result
///         f(a, b);                    // calli, discard result
///         let x = *(base + off);      // 8-byte read (ldind.i8)
///         let x: i32 = *(base + off); // 4-byte read, widened (ldind.i4 + conv.i8)
///         raw |e| { ... }             // escape hatch: &mut Emitter
///     },
///     returns ptr_param: StructTy {   // optional; emitted on the success path
///         field: local, ...,          // stores at offset_of!(StructTy, field)
///         ..copy(src + off, len) within cap else err,  // optional variable tail
///     },
/// }
/// ```
///
/// # Example
///
/// ```
/// use hao::dotnet::il::ChainImports;
/// use hao::dotnet::module::{ModuleKind, TargetRuntime};
/// use hao::Module;
///
/// #[repr(C)]
/// struct NameResult {
///     name: i64,
/// }
///
/// let mut module = Module::new(
///     "Example",
///     ModuleKind::Dll,
///     TargetRuntime::NetCoreImplementation(9),
/// );
/// let imports = ChainImports::resolve(&mut module).unwrap();
///
/// // long NodeParentName(long node, IntPtr resultPtr)
/// let body = hao::callchain! {
///     imports: &imports,
///     methods {
///         get_parent: 0x1000usize,
///         get_name: 0x2000usize,
///     },
///     params(node: i64, result_ptr: nint),
///     errors { err_no_parent = 1 },
///     chain {
///         let parent = get_parent(node) else err_no_parent;
///         let name = get_name(parent);
///     },
///     returns result_ptr: NameResult { name: name },
/// };
/// assert!(!body.instructions.is_empty());
/// ```
pub use hao_macros::callchain;

/// Derive the type-registry surface for an enum naming .NET types — hao's BCL
/// catalog (`SystemType`, …) and a user's own registry for a custom DLL are the
/// same kind of thing. See [`dotnet::entries::well_known`] for the trait
/// (`TypeName` + `is_value_type`) it implements.
///
/// `#[registry(crate = <path>)]` names another path to `hao` than `::hao`.
pub use hao_macros::TypeRegistry;

// The registry traits share the derives' names, so `use hao::TypeRegistry;`
// brings in both.
pub use dotnet::entries::well_known::{MethodRegistry, NamespaceRegistry, TypeRegistry};

/// Derive a *namespace registry* for an enum naming .NET namespaces, generating
/// the aggregate type enum (hao's `WellKnown`) from the type registries it lists.
///
/// ```
/// use hao::{NamespaceRegistry, TypeRegistry};
///
/// #[derive(Debug, Copy, Clone, PartialEq, Eq, NamespaceRegistry)]
/// #[registry(types = GameType)]
/// #[aggregate(derive(Debug, Copy, Clone, PartialEq))]
/// enum GameNamespace {
///     #[registry(name = "Game.Core", types = CoreType, nested(PlayerNested(PlayerNestedType)))]
///     Core,
/// }
///
/// #[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
/// #[registry(namespace = GameNamespace::Core, module = SystemRuntime)]
/// enum CoreType {
///     Player,
/// }
///
/// #[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
/// #[registry(namespace = GameNamespace::Core, member_of = GameType, module = SystemRuntime)]
/// enum PlayerNestedType {
///     #[registry(nested_in = CoreType::Player)]
///     Stats,
/// }
///
/// let player = GameType::from_full_name("Game.Core", "Player").unwrap();
/// let stats = GameType::from_nested(player, "Stats").unwrap();
/// assert_eq!(stats.enclosing(), Some(player));
/// assert_eq!(stats.namespace(), GameNamespace::Core);
/// assert_eq!(GameNamespace::Core.name(), "Game.Core");
/// ```
///
/// `#[registry(crate = <path>)]` names another path to `hao` than `::hao`.
pub use hao_macros::NamespaceRegistry;

/// Derive a *method registry* for an enum naming a type's methods — each variant
/// carries its signature in `#[sig(..)]`; the enum's `#[registry(on = Type)]`
/// names the declaring type. See [`dotnet::entries::well_known::RegistryImport`].
///
/// `#[registry(crate = <path>)]` names another path to `hao` than `::hao`.
pub use hao_macros::MethodRegistry;

/// Derive a *field registry* for an enum naming a type's fields — each variant
/// carries `#[field(<static?> "name" : <ty>)]`; the enum's `#[registry(on = Type)]`
/// names the declaring type. Generates `field_name`/`is_static`/`declaring` plus
/// `emit_load`/`emit_store` (import + emit `ldfld`/`stfld` against an `Emitter`).
///
/// `#[registry(crate = <path>)]` names another path to `hao` than `::hao`.
pub use hao_macros::FieldRegistry;

/// A [`MethodBody`](dotnet::il::MethodBody) of managed calls with typed locals
/// plus imperative control flow (`let`, arithmetic, `if`/`for`/`while`/`loop`/
/// `switch` with `break`/`continue`, `try`/`catch`/`finally`, `throw`,
/// `return`, and the `raw |e| { .. }` escape hatch). See
/// [`dotnet::il::managed_body`](mod@dotnet::il::managed_body) for the full
/// grammar and a worked example.
///
/// A crate that reaches `hao` through another path than `::hao` starts the
/// invocation with `crate = <path>,`.
///
/// ```
/// // int Double(int n) => n + n;
/// let body = hao::managed_body! {
///     params(n: i32),
///     result: i32,
///     body {
///         let d: i32 = n + n;
///         return d;            // sugar for `result = d; return;`
///     },
/// };
/// assert!(!body.instructions.is_empty());
/// ```
pub use hao_macros::managed_body;

/// The [`managed_body!`](macro@managed_body) statement language emitted into an
/// existing [`Emitter`](dotnet::il::Emitter), for injecting readable IL into a
/// method you are patching (through
/// [`MethodBody::insert_with`](dotnet::il::MethodBody::insert_with)) instead of
/// hand-writing `Instruction`s. It takes `emitter: <&mut Emitter>,` then the
/// same sections, but with no epilogue — the code falls through to what
/// follows — and an optional `result:`; a `return` leaves the whole method. See
/// [`dotnet::il::managed_body`](mod@dotnet::il::managed_body) for the shared
/// grammar.
///
/// ```
/// use hao::dotnet::il::{Instruction, MethodBody, OpCode};
///
/// // `int Id(int a) => a;`  →  double the argument first: `a = a + a;`
/// let mut body = MethodBody {
///     instructions: vec![Instruction::ldarg(0), Instruction::ret()],
///     ..Default::default()
/// };
/// body.insert_with(0, |e| hao::il_emit! {
///     emitter: e,
///     params(a: i32),
///     body { a = a + a; },
/// });
/// assert_eq!(body.instructions.last().unwrap().opcode, OpCode::Ret);
/// ```
pub use hao_macros::il_emit;

/// Declares a .NET class in a [`Module`], returning
/// `Result<`[`Entry`](dotnet::entries::Entry)`<`[`TypeDef`](dotnet::entries::TypeDef)`>>`.
/// A `static class` holds static methods (abstract + sealed); a plain `class`
/// builds an instance type extending `System.Object` with fields,
/// auto-properties (`prop N: ty` → a private backing field, `get_N`/`set_N`
/// accessors and a [`Property`](dotnet::entries::Property) row) and constructors
/// (a default ctor chaining to `object::.ctor` is generated when none is
/// declared). See [`dotnet::class`] for the grammar.
///
/// Method bodies are any [`MethodBody`](dotnet::il::MethodBody) expression, an
/// inline `managed { .. }` ([`managed_body!`](macro@managed_body)) or a
/// `chain { .. }` ([`callchain!`](macro@callchain)); a leading `self` parameter
/// makes a method an instance method. In an instance method's or constructor's
/// `managed { .. }` body the receiver is the local `this` (argument 0, so the
/// parameters keep their names), and `this.Field` / `this.Field = v;` read and
/// write the class's own fields. Parameter/return/field/property types use
/// the same type tokens as `managed_body!` (`bool`, `char`, `i8`/`u8` … `i64`/`u64`,
/// `nint`/`nuint`, `f32`/`f64`, `object`, `string`, `[T]`, `&T`, `*T`, `bind(T)`,
/// `{ expr }`, `()`; an `out`/`ref` parameter is `&T`), and
/// `#[unmanaged_callers_only]` attaches the corlib attribute.
///
/// ```
/// use hao::dotnet::il::Emitter;
/// use hao::dotnet::module::{ModuleKind, TargetRuntime};
/// use hao::Module;
///
/// let mut module = Module::new("Example", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// let zero = Emitter::build(|e| {
///     e.ldc_i4(0).ret();
/// });
/// let class = hao::dotnet_class! { &mut module =>
///     static class "Example".Entry {
///         fn Zero() -> i32 = zero;   // any MethodBody expression
///         fn Add(a: i32, b: i32) -> i32 = managed {   // or an inline managed_body!
///             body {                                   // return type comes from `-> i32`
///                 let s: i32 = a + b;
///                 return s;
///             }
///         };
///     }
/// }
/// .unwrap();
/// assert_eq!(class.get().methods.len(), 2);
/// ```
///
/// A plain `class` with an auto-property (a backing field, `get_X`/`set_X` and
/// a default constructor):
///
/// ```
/// use hao::dotnet::module::{ModuleKind, TargetRuntime};
/// use hao::Module;
///
/// let mut module = Module::new("Example", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// let point = hao::dotnet_class! { &mut module =>
///     class "Example".Point {
///         prop X: i32;
///     }
/// }
/// .unwrap();
/// // get_X, set_X and the generated default .ctor.
/// assert_eq!(point.get().methods.len(), 3);
/// assert_eq!(point.get().properties.len(), 1);
/// ```
pub use hao_macros::dotnet_class;

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// The macro crate's README, whose examples reach the macros through this crate.
#[cfg(doctest)]
#[doc = include_str!("../../hao-macros/README.md")]
struct MacrosReadmeDoctests;
