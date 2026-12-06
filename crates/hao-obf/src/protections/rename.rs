//! The rename protection: replaces type, method and field names with generated
//! ones, relying on hao's shared entry handles to update references.
//!
//! What is *not* renamed (first-cut, correctness-first policy): the global
//! `<Module>` type and the marker type; constructors and other special-name
//! methods (property/event accessors, operators); virtual methods (renaming an
//! override without its base/interface would break dispatch — vtable-aware
//! renaming is a follow-up); P/Invoke methods (the import name matters); enum
//! members and `value__`; and externally-visible members unless
//! [`Rename::rename_public`] is set.

use std::collections::HashSet;

use crate::marker::MARKER_ATTRIBUTE;
use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;
use hao::prelude::*;

/// Identifier characters: all valid as the first character, so any generated
/// name is a legal identifier.
const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// How new identifiers are produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMode {
    /// Short names derived from a hash of the original name and the run seed.
    /// Deterministic and position-independent.
    Short,
    /// Sequential names assigned in shuffled visitation order.
    Sequential,
}

/// The rename protection.
#[derive(Debug, Clone)]
pub struct Rename {
    /// How names are generated.
    pub mode: NameMode,
    /// Also rename externally-visible (public) members. Off by default, because
    /// it breaks other assemblies that reference this one.
    pub rename_public: bool,
}

impl Default for Rename {
    fn default() -> Self {
        Self {
            mode: NameMode::Short,
            rename_public: false,
        }
    }
}

/// Base-N encoding of `n` over `charset`, most-significant digit first.
fn base_encode(mut n: u64, charset: &[u8]) -> String {
    let base = charset.len() as u64;
    let mut out = Vec::new();
    loop {
        out.push(charset[(n % base) as usize]);
        n /= base;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).expect("alphabet is ascii")
}

/// FNV-1a hash of a string, used to seed per-name generation in `Short` mode.
fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Produces fresh, collision-free identifiers.
struct NameGenerator {
    mode: NameMode,
    seed: u64,
    counter: u64,
    used: HashSet<String>,
}

impl NameGenerator {
    fn new(mode: NameMode, seed: u64) -> Self {
        Self {
            mode,
            seed,
            counter: 0,
            used: HashSet::new(),
        }
    }

    /// Records `name` as taken, so it is never generated.
    fn reserve(&mut self, name: &str) {
        self.used.insert(name.to_owned());
    }

    /// A new identifier not equal to any reserved or previously generated one.
    fn generate(&mut self, original: &str) -> String {
        let mut n = match self.mode {
            NameMode::Sequential => {
                let c = self.counter;
                self.counter += 1;
                c
            }
            NameMode::Short => Random::new(self.seed ^ fnv1a(original)).next_u64(),
        };
        loop {
            let name = base_encode(n, ALPHABET);
            if !self.used.contains(&name) {
                self.used.insert(name.clone());
                return name;
            }
            // Perturb and retry on collision.
            n = n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
}

impl Rename {
    fn skip_visibility(&self, visible: bool) -> bool {
        !self.rename_public && visible
    }

    fn can_rename_type(&self, ty: &Entry<TypeDef>) -> bool {
        let td = ty.get();
        if td.name == "<Module>" || td.name == MARKER_ATTRIBUTE {
            return false;
        }
        !self.skip_visibility(td.is_visible())
    }

    fn can_rename_method(&self, ty: &Entry<TypeDef>, method: &Entry<Method>) -> bool {
        let md = method.get();
        // Constructors, accessors, operators: fragile semantic links.
        if md
            .flags
            .intersects(MethodFlags::SpecialName | MethodFlags::RTSpecialName)
        {
            return false;
        }
        // Overrides / interface implementations need vtable-aware renaming.
        if md.flags.contains(MethodFlags::Virtual) {
            return false;
        }
        // Members of generic types are referenced by name via member-refs on
        // type-specs, which this pass does not fix up yet.
        if !ty.get().generic_params.is_empty() {
            return false;
        }
        // P/Invoke import name is load-bearing.
        if md.impl_map.is_some() {
            return false;
        }
        if self.skip_visibility(md.is_public() && ty.get().is_visible()) {
            return false;
        }
        true
    }

    fn can_rename_field(&self, ty: &Entry<TypeDef>, field: &Entry<Field>) -> bool {
        let fd = field.get();
        if fd.name == "value__" {
            return false;
        }
        if ty.get().is_enum() || !ty.get().generic_params.is_empty() {
            return false;
        }
        let public = (fd.flags & FieldFlags::FieldAccessMask) == FieldFlags::Public;
        !self.skip_visibility(public && ty.get().is_visible())
    }
}

impl Protection for Rename {
    fn name(&self) -> &str {
        "rename"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let seed = rng.next_u64();
        let mut generator = NameGenerator::new(self.mode, seed);

        let types = cx.module.all_types();

        // Reserve every current name so generated ones never collide with a
        // retained (unrenamed) member.
        for ty in &types {
            let td = ty.get();
            generator.reserve(&td.name);
            for m in &td.methods {
                generator.reserve(&m.get().name);
            }
            for f in &td.fields {
                generator.reserve(&f.get().name);
            }
        }

        // Shuffle so `Sequential` assignment order is not source order.
        let mut order = types;
        rng.shuffle(&mut order);

        for ty in &order {
            if self.can_rename_type(ty) {
                let original = ty.get().full_name();
                let new = generator.generate(&original);
                {
                    let mut td = ty.get_mut();
                    td.name = new.clone();
                    td.namespace = String::new();
                }
                cx.symbols
                    .push(crate::pipeline::Symbol { old: original, new });
            }

            // Snapshot member handles before mutating (drops the borrow).
            let (methods, fields) = {
                let td = ty.get();
                (td.methods.clone(), td.fields.clone())
            };
            for method in &methods {
                if self.can_rename_method(ty, method) {
                    let original = method.get().name.clone();
                    let new = generator.generate(&original);
                    method.get_mut().name = new.clone();
                    cx.symbols
                        .push(crate::pipeline::Symbol { old: original, new });
                }
            }
            for field in &fields {
                if self.can_rename_field(ty, field) {
                    let original = field.get().name.clone();
                    let new = generator.generate(&original);
                    field.get_mut().name = new.clone();
                    cx.symbols
                        .push(crate::pipeline::Symbol { old: original, new });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_are_valid_identifiers() {
        let mut g = NameGenerator::new(NameMode::Sequential, 0);
        for i in 0..2000 {
            let name = g.generate(&format!("orig{i}"));
            assert!(!name.is_empty());
            let first = name.as_bytes()[0];
            assert!(first.is_ascii_alphabetic(), "{name} starts with {first}");
            assert!(name.bytes().all(|b| b.is_ascii_alphabetic()));
        }
    }

    #[test]
    fn generated_names_are_unique() {
        let mut g = NameGenerator::new(NameMode::Short, 12345);
        let mut seen = std::collections::HashSet::new();
        for i in 0..5000 {
            let name = g.generate(&format!("name{i}"));
            assert!(seen.insert(name), "duplicate name generated");
        }
    }

    #[test]
    fn short_mode_is_deterministic() {
        let mut a = NameGenerator::new(NameMode::Short, 99);
        let mut b = NameGenerator::new(NameMode::Short, 99);
        for i in 0..100 {
            let o = format!("Thing{i}");
            assert_eq!(a.generate(&o), b.generate(&o));
        }
    }

    #[test]
    fn reserved_names_are_avoided() {
        let mut g = NameGenerator::new(NameMode::Sequential, 0);
        g.reserve("a");
        g.reserve("b");
        for _ in 0..10 {
            let name = g.generate("x");
            assert_ne!(name, "a");
            assert_ne!(name, "b");
        }
    }
}
