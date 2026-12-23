//! Reads Unity Il2Cpp games, to generate .NET declaration assemblies with hao.
//!
//! Reads metadata v29, v31, v38 and v39 (Unity 2021.2 to Unity 6) and ELF and PE
//! game binaries; [`metadata`] says which versions are checked against real
//! games.
//!
//! [`Game`] is the entry point. It finds a game's `global-metadata.dat` and
//! `GameAssembly`, and gives types, fields and methods by name with their types
//! resolved:
//!
//! ```no_run
//! use hao_il2cpp::Game;
//!
//! fn main() -> Result<(), hao_il2cpp::Error> {
//!     let game = Game::open("path/to/game")?;
//!     let string = game.find_type("System.String").unwrap();
//!     for method in string.methods() {
//!         println!("{}", method); // `static string Concat(string str0, string str1)`
//!     }
//!     game.write_assemblies("out")?;
//!     Ok(())
//! }
//! ```
//!
//! Underneath, [`Metadata`] reads `global-metadata.dat`, [`Binary`] reads the
//! `Il2CppType` table from the game binary, and [`generate()`] builds the
//! declaration assemblies.
//!
//! With the `test-fixtures` feature, `fixtures::GameFixture` builds a small
//! game in code, for tests of code that reads one.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

pub mod binary;
mod error;
#[cfg(any(test, feature = "test-fixtures"))]
#[cfg_attr(docsrs, doc(cfg(feature = "test-fixtures")))]
pub mod fixtures;
pub mod game;
pub mod generate;
mod image_bytes;
mod image_index;
pub mod metadata;
#[cfg(feature = "reflect")]
pub mod reflect;
#[cfg(any(test, feature = "test-fixtures"))]
mod test_support;

pub use binary::{Binary, LoadedImage};
pub use error::{Error, Result};
pub use game::{FieldView, Game, MethodView, ParameterView, PropertyView, TypeView};
pub use generate::{generate, GeneratedAssembly};
pub use metadata::Metadata;
pub use pewter::image::{AnyImage, ElfImage, PeImage};

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
