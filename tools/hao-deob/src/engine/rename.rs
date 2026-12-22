//! Symbol recovery: restore original member names from an hao-obf `symbols.map`.
//!
//! hao-obf's rename protection replaces type/method/field names with generated,
//! module-wide-unique identifiers and records each change as an `original\tnew`
//! line in a `symbols.map` (see `hao_obf::Report::symbols_map`). Because every
//! generated name is unique across the whole module — the generator reserves all
//! retained names first — the map inverts unambiguously: a member currently named
//! `new` can only be the one whose rename produced that `new`.
//!
//! This pass parses that file into a reverse map and renames every type, method,
//! field and member-ref back. It is purely metadata (no IL is touched), and it
//! is opt-in: you supply the map you captured at obfuscation time, as a
//! [`Deobfuscator`] on a [`Pipeline`] or via the CLI's
//! `--symbols` flag.

use std::collections::HashMap;

use crate::prelude::*;

/// A parsed hao-obf `symbols.map`: the inverse (generated → original) of the
/// `original\tgenerated` lines the obfuscator writes.
#[derive(Debug, Clone, Default)]
pub struct SymbolMap {
    /// Generated (obfuscated) name -> original name.
    reverse: HashMap<String, String>,
}

impl SymbolMap {
    /// Parses a `symbols.map`: one `original<TAB>generated` line per rename.
    /// Lines without a tab (or with an empty generated name) are ignored, and a
    /// trailing `\r` is tolerated so CRLF files parse. A later line for the same
    /// generated name wins.
    pub fn parse(text: &str) -> Self {
        let mut reverse = HashMap::new();
        for line in text.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some((old, new)) = line.split_once('\t') {
                if !new.is_empty() {
                    reverse.insert(new.to_owned(), old.to_owned());
                }
            }
        }
        Self { reverse }
    }

    /// The original name for a generated one, if the map records it.
    fn original(&self, generated: &str) -> Option<&str> {
        self.reverse.get(generated).map(String::as_str)
    }

    /// Whether the map has no entries (nothing to restore).
    pub fn is_empty(&self) -> bool {
        self.reverse.is_empty()
    }

    /// The number of recorded renames.
    pub fn len(&self) -> usize {
        self.reverse.len()
    }
}

/// Splits a recorded type full-name back into `(namespace, simple name)`.
///
/// `hao::TypeDef::full_name` writes `Namespace.Name` for a top-level type and
/// `.../Outer/Inner` for a nested one, so a `/` marks a nested type (whose own
/// namespace is empty); otherwise the namespace is everything before the last
/// `.` (type names never contain `.`).
fn split_type_name(full: &str) -> (String, String) {
    if let Some((_, inner)) = full.rsplit_once('/') {
        (String::new(), inner.to_owned())
    } else if let Some((namespace, name)) = full.rsplit_once('.') {
        (namespace.to_owned(), name.to_owned())
    } else {
        (String::new(), full.to_owned())
    }
}

/// Restores original names in `module` from `symbols`, renaming every type,
/// method, field and member-ref whose current name is a recorded generated one.
/// Returns how many type/method/field definitions were renamed (member-ref
/// fixups follow the member they name and are not counted). Metadata only — no
/// method body is touched.
pub fn rename_back(module: &mut Module, symbols: &SymbolMap) -> usize {
    if symbols.is_empty() {
        return 0;
    }
    let mut renamed = 0usize;

    for ty in module.all_types() {
        let current = ty.get().name.clone();
        if let Some(old) = symbols.original(&current) {
            let (namespace, name) = split_type_name(old);
            let mut td = ty.get_mut();
            td.namespace = namespace;
            td.name = name;
            renamed += 1;
        }

        // Snapshot member handles before mutating (drops the borrow).
        let (methods, fields) = {
            let td = ty.get();
            (td.methods.clone(), td.fields.clone())
        };
        for method in &methods {
            let current = method.get().name.clone();
            if let Some(old) = symbols.original(&current) {
                method.get_mut().name = old.to_owned();
                renamed += 1;
            }
        }
        for field in &fields {
            let current = field.get().name.clone();
            if let Some(old) = symbols.original(&current) {
                field.get_mut().name = old.to_owned();
                renamed += 1;
            }
        }
    }

    // Member-refs that still carry a generated name reference a renamed member;
    // restore them so references stay consistent with the definitions.
    for mr in &module.member_refs {
        let current = mr.get().name.clone();
        if let Some(old) = symbols.original(&current) {
            mr.get_mut().name = old.to_owned();
        }
    }

    renamed
}

/// An opt-in [`Deobfuscator`] that restores original names from a `symbols.map`.
///
/// Register it on a [`Pipeline`] with the map you captured when
/// you obfuscated the assembly; it detects ([`Detection::Certain`]) whenever it
/// has any renames to apply, so `.with` runs it, and is otherwise a no-op.
///
/// ```no_run
/// use hao::Module;
/// use hao_deob::{Pipeline, SymbolMap, SymbolRename};
///
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     let map = SymbolMap::parse(&std::fs::read_to_string("symbols.map")?);
///     let module = Module::from_path("Obfuscated.dll")?;
///     let clean = Pipeline::with_builtins().with(SymbolRename::new(map)).run(module)?;
///     let _ = clean;
///     Ok(())
/// }
/// ```
pub struct SymbolRename {
    symbols: SymbolMap,
}

impl SymbolRename {
    /// Wraps a parsed [`SymbolMap`] as a deobfuscator pass.
    pub fn new(symbols: SymbolMap) -> Self {
        Self { symbols }
    }
}

impl Deobfuscator for SymbolRename {
    fn name(&self) -> &str {
        "symbol-rename"
    }

    fn detect(&self, _module: &Module) -> Detection {
        // Not a protector fingerprint: it "detects" exactly when it has work to
        // do, so adding it with `.with` is enough to opt in.
        if self.symbols.is_empty() {
            Detection::NotDetected
        } else {
            Detection::Certain
        }
    }

    fn deobfuscate(&mut self, module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
        Ok(rename_back(module, &self.symbols) > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn parses_tab_separated_map() {
        let map = SymbolMap::parse("My.Ns.Orig\ta\nDoThing\tb\r\nbad line\nkeep\t");
        assert_eq!(map.len(), 2); // "bad line" (no tab) and "keep\t" (empty gen) skipped
        assert_eq!(map.original("a"), Some("My.Ns.Orig"));
        assert_eq!(map.original("b"), Some("DoThing")); // CRLF tolerated
        assert_eq!(map.original("missing"), None);
    }

    #[test]
    fn splits_type_names() {
        assert_eq!(split_type_name("Foo"), (String::new(), "Foo".into()));
        assert_eq!(
            split_type_name("My.Deep.Ns.Foo"),
            ("My.Deep.Ns".into(), "Foo".into())
        );
        assert_eq!(
            split_type_name("My.Ns.Outer/Inner"),
            (String::new(), "Inner".into())
        );
    }

    #[test]
    fn renames_type_method_and_field_back() {
        // Build a module with obfuscated names, then restore from a small map.
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let ty = module.add_static_class("", "a").unwrap();
        let method = ty.add_method(Method::public_static(
            "b",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        ));
        let field = ty.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "c",
            FieldSig { ty: TypeSig::INT32 },
        ));

        let map = SymbolMap::parse("Helpers.Util\ta\nCompute\tb\nCounter\tc");
        assert_eq!(rename_back(&mut module, &map), 3);

        assert_eq!(ty.get().namespace, "Helpers");
        assert_eq!(ty.get().name, "Util");
        assert_eq!(method.get().name, "Compute");
        assert_eq!(field.get().name, "Counter");
    }

    #[test]
    fn leaves_unmapped_names_untouched() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let ty = module.add_static_class("", "Kept").unwrap();
        let map = SymbolMap::parse("Orig\tgenerated");
        assert_eq!(rename_back(&mut module, &map), 0);
        assert_eq!(ty.get().name, "Kept");
    }

    #[test]
    fn detect_reflects_map_contents() {
        let module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        assert_eq!(
            SymbolRename::new(SymbolMap::default()).detect(&module),
            Detection::NotDetected
        );
        assert_eq!(
            SymbolRename::new(SymbolMap::parse("A\tb")).detect(&module),
            Detection::Certain
        );
    }
}
