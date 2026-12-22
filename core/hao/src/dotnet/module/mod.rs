//! [`Module`]: loading, creating and writing modules, and importing references
//! into them.
//!
//! [`Module::new`] starts an empty assembly referencing the core library of a
//! [`TargetRuntime`]. The `import_*` and `corlib_*` methods add the assembly,
//! type and member references code needs, reusing any already present, and
//! [`Module::write`] produces the image.
//!
//! ```
//! use hao::prelude::*;
//! use hao::prelude::well_known::ConsoleMethod;
//!
//! fn main() -> Result<(), hao::error::HaoError> {
//!     let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
//!     let write_line = module.import_well_known_method(ConsoleMethod::WriteLineStr)?;
//!
//!     let program = module.add_static_class("Hello", "Program")?;
//!     let main = program.add_method(
//!         Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]))
//!             .with_body(Emitter::build(|e| {
//!                 e.ldstr("Hello, world!").call(write_line).ret();
//!             })),
//!     );
//!     module.entry_point = Some(main);
//!
//!     let bytes = module.write()?;
//!     assert!(!bytes.is_empty());
//!     Ok(())
//! }
//! ```
//!
//! Loading resolves dependencies through a [`resolver::AssemblyResolver`];
//! see [`Module::from_path`] and [`Module::load_dependencies`].

mod foreign_attribute;
mod import;
mod loaded;
mod loader;
mod lookup_index;
mod new;
mod original_rows;
mod pdb;
mod pe;
pub mod resolver;
mod type_references;
mod well_known;
pub use loaded::{Module, ModuleLoadOptions, NestedTypes, DEFAULT_MAX_TABLE_ROWS};
pub use new::{ModuleKind, TargetRuntime};
pub use pe::ModulePe;
