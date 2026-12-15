//! The rename protection: replaces type, method and field names with generated
//! ones, relying on hao's shared entry handles to update references.
//!
//! Hostility options: [`NameMode::Confusable`] draws names from Unicode
//! homoglyph letters (still loads, near-impossible to read);
//! [`Rename::reuse`] gives members of different types *token-equal* names (the
//! same short string recurs, so they differ only by metadata token); and
//! [`Rename::rename_params`] (on by default) also rewrites parameter names.
//! Every type/method/field rename is recorded in the symbol map the obfuscator
//! hands back to its own user (like ProGuard's `mapping.txt`): it lets the owner
//! de-obfuscate their own stack traces, and is not emitted into the output.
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

/// Confusable identifier characters for [`NameMode::Confusable`]: Unicode letters
/// that look (nearly) identical to common Latin letters — Cyrillic and Greek
/// homoglyphs plus a dotless `ı`. All are letters valid in CLI metadata names, so
/// the output still loads, but names like `оо` / `аı` are near-impossible to read
/// or tell apart. (Homoglyph letters, not control/zero-width codepoints, so the
/// runtime always accepts them.)
const CONFUSABLE: &[char] = &[
    'о', 'О', 'с', 'С', 'е', 'а', 'А', 'р', 'Р', 'х', 'Х', 'і', 'ѕ', 'ј', 'ı', 'ο', 'Ο', 'ν', 'κ',
    'ρ', 'τ', 'υ', 'Α', 'Β', 'Ε', 'Η', 'Ι', 'Κ', 'Μ', 'Ν', 'Ο', 'Ρ', 'Τ', 'Χ',
];

/// How new identifiers are produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum NameMode {
    /// Short names derived from a hash of the original name and the run seed.
    /// Deterministic and position-independent.
    Short,
    /// Sequential names assigned in shuffled visitation order.
    Sequential,
    /// Confusable names built from Unicode homoglyph letters (see [`CONFUSABLE`]):
    /// maximally hostile to read while still loading. Assigned sequentially.
    Confusable,
}

/// The rename protection.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Rename {
    /// How names are generated.
    pub mode: NameMode,
    /// Also rename externally-visible (public) members. Off by default, because
    /// it breaks other assemblies that reference this one.
    pub rename_public: bool,
    /// Reuse (token-equal) member names across types: every type's members draw
    /// from the same tiny name pool, so they are distinguishable only by
    /// metadata token. Type names stay unique (CLI requires it within a
    /// namespace). Off by default.
    pub reuse: bool,
    /// Also rename method parameter names (purely cosmetic metadata). Applies
    /// only to parameters of methods that are themselves rename-eligible by
    /// visibility, so public API parameter names (used by named arguments in
    /// other assemblies) are left intact unless `rename_public` is set.
    pub rename_params: bool,
}

impl Default for Rename {
    fn default() -> Self {
        Self {
            mode: NameMode::Short,
            rename_public: false,
            reuse: false,
            rename_params: true,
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

/// Base-N encoding of `n` over a `char` `charset` (for the multi-byte confusable
/// alphabet), most-significant digit first.
fn base_encode_chars(mut n: u64, charset: &[char]) -> String {
    let base = charset.len() as u64;
    let mut out = Vec::new();
    loop {
        out.push(charset[(n % base) as usize]);
        n /= base;
        if n == 0 {
            break;
        }
    }
    out.iter().rev().collect()
}

/// Encodes `n` as an identifier using the alphabet for `mode`.
fn encode_name(n: u64, mode: NameMode) -> String {
    match mode {
        NameMode::Confusable => base_encode_chars(n, CONFUSABLE),
        NameMode::Short | NameMode::Sequential => base_encode(n, ALPHABET),
    }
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
    /// Names handed out by [`generate_reused`](Self::generate_reused). Kept
    /// distinct from `used` so they may recur across types, but still avoided by
    /// the globally-unique [`generate`](Self::generate) (e.g. for type names and
    /// virtual-group renames) so a unique name never shadows a reused one.
    reused_names: HashSet<String>,
}

impl NameGenerator {
    fn new(mode: NameMode, seed: u64) -> Self {
        Self {
            mode,
            seed,
            counter: 0,
            used: HashSet::new(),
            reused_names: HashSet::new(),
        }
    }

    /// Records `name` as taken, so it is never generated.
    fn reserve(&mut self, name: &str) {
        self.used.insert(name.to_owned());
    }

    /// A new identifier not equal to any reserved or previously generated one.
    fn generate(&mut self, original: &str) -> String {
        let mut n = match self.mode {
            NameMode::Sequential | NameMode::Confusable => {
                let c = self.counter;
                self.counter += 1;
                c
            }
            NameMode::Short => Random::new(self.seed ^ fnv1a(original)).next_u64(),
        };
        loop {
            let name = encode_name(n, self.mode);
            if !self.used.contains(&name) && !self.reused_names.contains(&name) {
                self.used.insert(name.clone());
                return name;
            }
            // Perturb and retry on collision.
            n = n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }

    /// A *reused* (token-equal) identifier: the smallest name over the active
    /// alphabet not already taken in `scope`. Because `scope` is per declaring
    /// type, the same short names (`o`, `oo`, …) recur across types — members are
    /// then distinguishable only by metadata token, hostile to a decompiler.
    /// `scope` is pre-seeded with the type's retained member names, so reuse
    /// never collides with a member left un-renamed.
    fn generate_reused(&mut self, scope: &mut HashSet<String>) -> String {
        let mut n = 0u64;
        loop {
            let name = encode_name(n, self.mode);
            if !scope.contains(&name) {
                scope.insert(name.clone());
                self.reused_names.insert(name.clone());
                return name;
            }
            n += 1;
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
        // Runtime-implemented methods (delegate `Invoke`/`BeginInvoke`/`EndInvoke`
        // and other CLR-provided bodies) are bound by convention — renaming them
        // throws "Unknown runtime implemented delegate method" at type load.
        if md.impl_flags.contains(MethodImplFlags::Runtime) {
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
        if fd.special_name() == Some(FieldSpecialName::Value) {
            return false;
        }
        if ty.get().is_enum() {
            return false;
        }
        let public = (fd.flags & FieldFlags::FieldAccessMask) == FieldFlags::Public;
        !self.skip_visibility(public && ty.get().is_visible())
    }

    /// Whether a method's *parameter names* may be renamed: cosmetic, so the only
    /// bars are P/Invoke (the entry-point marshalling can key on names) and
    /// externally-visible methods (named arguments in other assemblies) unless
    /// `rename_public`. Unlike [`can_rename_method`](Self::can_rename_method),
    /// virtual and special-name methods are fine — only their *parameter* names
    /// change, not any linkage.
    fn can_rename_params(&self, ty: &Entry<TypeDef>, method: &Entry<Method>) -> bool {
        let md = method.get();
        if md.impl_map.is_some() {
            return false;
        }
        !self.skip_visibility(md.is_public() && ty.get().is_visible())
    }
}

/// Renames a method's parameter names (sequence ≥ 1; sequence 0 is the return
/// value) to short identifiers over the alphabet for `mode`. Purely cosmetic
/// metadata, so it isn't recorded in the symbol map.
fn rename_param_names(method: &Entry<Method>, mode: NameMode) {
    let params = method.get().params.clone();
    for p in &params {
        let seq = p.get().sequence;
        if seq >= 1 {
            p.get_mut().name = encode_name((seq - 1) as u64, mode);
        }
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

        // Member-refs may name intra-module members (e.g. a generic type's
        // self-references via a type-spec); snapshot them for fixup.
        let member_refs = cx.module.member_refs.clone();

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
            // Original method names, to tell unique names from overloads when
            // fixing up member-refs (which match by name).
            let method_names: Vec<String> = methods.iter().map(|m| m.get().name.clone()).collect();
            let unique = |n: &str| method_names.iter().filter(|x| x.as_str() == n).count() == 1;
            let ty_generic = !ty.get().generic_params.is_empty();

            // In reuse mode, members of this type draw token-equal names from a
            // per-type scope seeded with the names that stay (members we don't
            // rename here), so a reused name never shadows a retained one.
            let mut reuse_scope = self.reuse.then(|| {
                let mut scope = HashSet::new();
                for m in &methods {
                    if !self.can_rename_method(ty, m) {
                        scope.insert(m.get().name.clone());
                    }
                }
                for f in &fields {
                    if !self.can_rename_field(ty, f) {
                        scope.insert(f.get().name.clone());
                    }
                }
                scope
            });

            for method in &methods {
                if self.rename_params && self.can_rename_params(ty, method) {
                    rename_param_names(method, self.mode);
                }
                if !self.can_rename_method(ty, method) {
                    continue;
                }
                let original = method.get().name.clone();
                // A generic type's members are referenced by name via member-refs
                // on type-specs; only rename when the name is unambiguous so the
                // fixup is exact.
                if ty_generic && !unique(&original) {
                    continue;
                }
                let new = match reuse_scope.as_mut() {
                    Some(scope) => generator.generate_reused(scope),
                    None => generator.generate(&original),
                };
                method.get_mut().name = new.clone();
                if unique(&original) {
                    fixup_member_refs(&member_refs, ty, &original, &new, RefKind::Method);
                }
                cx.symbols
                    .push(crate::pipeline::Symbol { old: original, new });
            }
            for field in &fields {
                if !self.can_rename_field(ty, field) {
                    continue;
                }
                let original = field.get().name.clone();
                let new = match reuse_scope.as_mut() {
                    Some(scope) => generator.generate_reused(scope),
                    None => generator.generate(&original),
                };
                field.get_mut().name = new.clone();
                fixup_member_refs(&member_refs, ty, &original, &new, RefKind::Field);
                cx.symbols
                    .push(crate::pipeline::Symbol { old: original, new });
            }
        }

        // Virtual methods: rename safe NewSlot groups together with overrides.
        self.rename_virtual_groups(&order, &mut generator, &member_refs, &mut cx.symbols);
        Ok(())
    }
}

/// Which kind of member a member-ref fixup targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefKind {
    Method,
    Field,
}

/// Renames member-refs that name `old` on `ty` (e.g. a generic type's
/// self-references via a type-spec) so they follow a renamed member.
fn fixup_member_refs(
    refs: &[Entry<MemberRef>],
    ty: &Entry<TypeDef>,
    old: &str,
    new: &str,
    kind: RefKind,
) {
    for mr in refs {
        let matches = {
            let m = mr.get();
            let kind_ok = matches!(
                (&m.signature, kind),
                (MemberRefSig::Method(_), RefKind::Method)
                    | (MemberRefSig::Field(_), RefKind::Field)
            );
            kind_ok
                && m.name == old
                && resolve_parent_type(&m.parent).is_some_and(|t| Entry::ptr_eq(&t, ty))
        };
        if matches {
            mr.get_mut().name = new.to_owned();
        }
    }
}

/// The intra-module `TypeDef` a member-ref parent resolves to, unwrapping a
/// generic-instance type-spec; `None` for external or unresolved parents.
fn resolve_parent_type(parent: &MemberRefParent) -> Option<Entry<TypeDef>> {
    match parent.as_type()? {
        TypeDefOrRef::TypeDef(td) => Some(td),
        TypeDefOrRef::TypeSpec(ts) => {
            let g = ts.get();
            match g.signature.type_def_or_ref() {
                Some(TypeDefOrRef::TypeDef(td)) => Some(td.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Rename {
    /// Renames `NewSlot` virtual methods together with their intra-module
    /// overrides, so the vtable linkage (matched by name+signature) survives.
    ///
    /// Conservative: a group is renamed only when no type in its hierarchy (the
    /// declaring type, its intra-module ancestors, or any intra-module derived
    /// type) implements an interface — otherwise the method might (implicitly)
    /// satisfy an external interface contract that renaming would break. Methods
    /// that override an external base are never `NewSlot`, so they are skipped.
    fn rename_virtual_groups(
        &self,
        types: &[Entry<TypeDef>],
        generator: &mut NameGenerator,
        member_refs: &[Entry<MemberRef>],
        symbols: &mut Vec<crate::pipeline::Symbol>,
    ) {
        for ty in types {
            let roots: Vec<Entry<Method>> = ty
                .get()
                .methods
                .iter()
                .filter(|m| {
                    let md = m.get();
                    md.flags.contains(MethodFlags::Virtual)
                        && md.flags.contains(MethodFlags::NewSlot)
                })
                .cloned()
                .collect();

            for root in roots {
                if !self.can_rename_virtual(ty, &root) {
                    continue;
                }
                let (name, sig) = {
                    let md = root.get();
                    (md.name.clone(), md.signature.clone())
                };

                // This method plus its intra-module overrides.
                let mut group = vec![(ty.clone(), root.clone())];
                for derived in types {
                    if !derives_from(derived, ty) {
                        continue;
                    }
                    for m in &derived.get().methods {
                        let md = m.get();
                        if md.name == name
                            && md.signature == sig
                            && md.flags.contains(MethodFlags::Virtual)
                            && !md.flags.contains(MethodFlags::NewSlot)
                        {
                            group.push((derived.clone(), m.clone()));
                        }
                    }
                }

                // Eligibility: no interface anywhere in the involved hierarchy.
                let interface_free = group.iter().all(|(t, _)| {
                    hierarchy_has_no_interface(t) && derived_are_interface_free(types, t)
                });
                if !interface_free {
                    continue;
                }

                let new = generator.generate(&name);
                for (decl, method) in &group {
                    method.get_mut().name = new.clone();
                    fixup_member_refs(member_refs, decl, &name, &new, RefKind::Method);
                }
                symbols.push(crate::pipeline::Symbol { old: name, new });
            }
        }
    }

    /// Like `can_rename_method` but without the virtual exclusion (the group
    /// pass handles virtuals): skip special names, P/Invoke, and — unless
    /// `rename_public` — externally-visible methods.
    fn can_rename_virtual(&self, ty: &Entry<TypeDef>, method: &Entry<Method>) -> bool {
        let md = method.get();
        if md
            .flags
            .intersects(MethodFlags::SpecialName | MethodFlags::RTSpecialName)
        {
            return false;
        }
        // Delegate `Invoke`/`BeginInvoke`/`EndInvoke` are virtual *and*
        // runtime-implemented; renaming them breaks the runtime's delegate
        // binding ("Unknown runtime implemented delegate method").
        if md.impl_flags.contains(MethodImplFlags::Runtime) {
            return false;
        }
        if md.impl_map.is_some() {
            return false;
        }
        !self.skip_visibility(md.is_public() && ty.get().is_visible())
    }
}

/// The intra-module `TypeDef` a `TypeDefOrRef` resolves to (not a ref/spec).
fn as_type_def(tdr: &TypeDefOrRef) -> Option<Entry<TypeDef>> {
    match tdr {
        TypeDefOrRef::TypeDef(td) => Some(td.clone()),
        _ => None,
    }
}

/// Whether `derived` transitively extends `base` (both intra-module).
fn derives_from(derived: &Entry<TypeDef>, base: &Entry<TypeDef>) -> bool {
    let mut cur = derived.clone();
    loop {
        let next = cur.get().extends.as_ref().and_then(as_type_def);
        match next {
            Some(parent) => {
                if Entry::ptr_eq(&parent, base) {
                    return true;
                }
                cur = parent;
            }
            None => return false,
        }
    }
}

/// Whether `ty` and all its intra-module ancestors implement no interfaces.
fn hierarchy_has_no_interface(ty: &Entry<TypeDef>) -> bool {
    let mut cur = ty.clone();
    loop {
        if !cur.get().interfaces.is_empty() {
            return false;
        }
        let next = cur.get().extends.as_ref().and_then(as_type_def);
        match next {
            Some(parent) => cur = parent,
            None => return true,
        }
    }
}

/// Whether every intra-module type deriving from `ty` implements no interfaces.
fn derived_are_interface_free(types: &[Entry<TypeDef>], ty: &Entry<TypeDef>) -> bool {
    types
        .iter()
        .filter(|d| derives_from(d, ty))
        .all(|d| d.get().interfaces.is_empty())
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
    fn reused_names_recur_across_scopes() {
        let mut g = NameGenerator::new(NameMode::Short, 0);
        let mut scope_a = HashSet::new();
        let mut scope_b = HashSet::new();
        // Each scope hands out the same short names in the same order.
        let a0 = g.generate_reused(&mut scope_a);
        let a1 = g.generate_reused(&mut scope_a);
        let b0 = g.generate_reused(&mut scope_b);
        assert_ne!(a0, a1, "distinct within a scope");
        assert_eq!(a0, b0, "reused across scopes (token-equal)");
        // A globally-unique name never shadows a reused one.
        let unique = g.generate("x");
        assert!(!g.reused_names.contains(&unique));
    }

    #[test]
    fn confusable_names_are_non_ascii() {
        let mut g = NameGenerator::new(NameMode::Confusable, 7);
        let name = g.generate("Thing");
        assert!(!name.is_ascii(), "confusable names use homoglyph letters");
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
