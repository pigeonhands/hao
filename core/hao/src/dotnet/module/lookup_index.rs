//! Hash indexes over a [`Module`](super::Module)'s entry lists, so finding a
//! type by name or an equal reference to reuse doesn't scan the whole list.
//!
//! The lists are public and entries are edited in place, so the indexes are
//! only hints: they are built on first use, extended when entries are
//! appended, rebuilt when a list shrinks or its indexed end changes, and every
//! hit is checked against the entry as it is now, so an edited or removed
//! entry is never returned. An entry that is mutably borrowed while a lookup
//! runs can't be read, so it is passed over: it is not found until the borrow
//! ends. A miss can be wrong after an indexed entry was
//! renamed in place: the `find_*` lookups confirm it with a scan, so they
//! never miss an entry that is there; the `known_*` ones, used to reuse an equal
//! reference before adding one, don't, and an equal reference may then be
//! added again.

use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    hash::{Hash, Hasher},
};

use crate::{
    dotnet::entries::{
        Entry, ExportedType, MemberRef, MemberRefParent, MethodDefOrRef, MethodSpec, TypeDef,
        TypeRef, TypeSpec,
    },
    dotnet::signature::{MemberRefSig, TypeSig},
    sync::{self, Lock},
};

/// The hash of a lookup key.
fn hash_of(key: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

/// What an index says about a key.
enum Indexed<T> {
    /// The first entry matching it.
    Found(Entry<T>),
    /// No indexed entry matches it.
    Missing,
    /// The list couldn't be indexed (an entry is mutably borrowed); scan it.
    Unavailable,
}

/// Positions of one list's entries by the hash of their key.
#[derive(Debug, Default)]
struct ListIndex {
    /// Positions `0..indexed` are in `positions`.
    indexed: usize,
    /// The entry key at `indexed - 1`, to notice when the list was rearranged.
    last_indexed: usize,
    positions: HashMap<u64, Vec<usize>>,
}

impl ListIndex {
    fn covers<T>(&self, list: &[Entry<T>]) -> bool {
        self.indexed == list.len() && self.ends_as_indexed(list)
    }

    fn ends_as_indexed<T>(&self, list: &[Entry<T>]) -> bool {
        self.indexed == 0 || list[self.indexed - 1].key() == self.last_indexed
    }

    /// Indexes entries added since, rebuilding if the list was cut short or
    /// rearranged. `false` if an entry is mutably borrowed.
    fn extend<T>(&mut self, list: &[Entry<T>], hash: impl Fn(&T) -> u64) -> bool {
        if self.indexed > list.len() || !self.ends_as_indexed(list) {
            *self = Self::default();
        }
        for entry in &list[self.indexed..] {
            let Some(value) = entry.try_get() else {
                return false;
            };
            self.positions
                .entry(hash(&value))
                .or_default()
                .push(self.indexed);
            self.indexed += 1;
            self.last_indexed = entry.key();
        }
        true
    }
}

/// The index of `list`, behind the lock a `&Module` lookup needs.
#[derive(Debug, Default)]
struct SharedIndex(Lock<ListIndex>);

impl SharedIndex {
    /// The first entry of `list` whose key hashes to `key` and `matches`.
    fn find<T>(
        &self,
        list: &[Entry<T>],
        hash: impl Fn(&T) -> u64,
        key: u64,
        matches: impl Fn(&T) -> bool,
    ) -> Indexed<T> {
        // Candidates are only ever tried, never waited for, so reading them
        // with the index locked can't block; one that is being edited is
        // passed over.
        let first_match = |index: &ListIndex| {
            index
                .positions
                .get(&key)
                .into_iter()
                .flatten()
                .filter_map(|position| list.get(*position))
                .find(|entry| readable_and(entry, &matches))
                .map_or(Indexed::Missing, |entry| Indexed::Found(entry.clone()))
        };
        if let Some(index) = sync::try_read(&self.0).filter(|index| index.covers(list)) {
            return first_match(&index);
        }
        let mut index = sync::write(&self.0);
        if !index.extend(list, hash) {
            return Indexed::Unavailable;
        }
        first_match(&index)
    }

    /// Forgets the index, so the next lookup rebuilds it.
    fn reset(&self) {
        if let Some(mut index) = sync::try_write(&self.0) {
            *index = ListIndex::default();
        }
    }
}

/// The lookup indexes of one [`Module`](super::Module), one per entry list.
#[derive(Debug, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub(crate) struct LookupIndexes {
    types: SharedIndex,
    exported_types: SharedIndex,
    type_refs: SharedIndex,
    type_specs: SharedIndex,
    member_refs: SharedIndex,
    method_specs: SharedIndex,
}

/// Whether `entry` can be read right now and `matches`. An entry that is
/// mutably borrowed (being edited by the caller) matches nothing.
fn readable_and<T>(entry: &Entry<T>, matches: impl Fn(&T) -> bool) -> bool {
    entry.try_get().is_some_and(|value| matches(&value))
}

/// The first readable entry of `list` that `matches`.
fn scan<T>(list: &[Entry<T>], matches: impl Fn(&T) -> bool) -> Option<Entry<T>> {
    list.iter()
        .find(|entry| readable_and(entry, &matches))
        .cloned()
}

/// The entry an index lookup in `list` finds, taking a miss as is; an
/// unavailable index falls back to a scan.
fn trust_miss<T>(
    found: Indexed<T>,
    list: &[Entry<T>],
    matches: impl Fn(&T) -> bool,
) -> Option<Entry<T>> {
    match found {
        Indexed::Found(entry) => Some(entry),
        Indexed::Missing => None,
        Indexed::Unavailable => scan(list, matches),
    }
}

/// The entry a lookup in `list` finds: the index's hit, or for a miss or an
/// unavailable index the first match of a scan, which also resets an index
/// that missed it. The same entry a scan alone would find, except that when
/// in-place edits left several entries matching, it may be a later one.
fn confirm_miss<T>(
    index: &SharedIndex,
    found: Indexed<T>,
    list: &[Entry<T>],
    matches: impl Fn(&T) -> bool,
) -> Option<Entry<T>> {
    let missed = match found {
        Indexed::Found(entry) => return Some(entry),
        Indexed::Missing => true,
        Indexed::Unavailable => false,
    };
    let scanned = scan(list, matches);
    if missed && scanned.is_some() {
        index.reset();
    }
    scanned
}

impl LookupIndexes {
    fn index_type(
        &self,
        types: &[Entry<TypeDef>],
        namespace: &str,
        name: &str,
    ) -> Indexed<TypeDef> {
        self.types.find(
            types,
            |t| hash_of(&(t.namespace.as_str(), t.name.as_str())),
            hash_of(&(namespace, name)),
            |t| t.full_name_is((namespace, name)),
        )
    }

    /// The first top-level type `namespace.name`.
    pub fn find_type(
        &self,
        types: &[Entry<TypeDef>],
        namespace: &str,
        name: &str,
    ) -> Option<Entry<TypeDef>> {
        let found = self.index_type(types, namespace, name);
        confirm_miss(&self.types, found, types, |t| {
            t.full_name_is((namespace, name))
        })
    }

    /// The first top-level type `namespace.name`, unless it was renamed to
    /// that since it was indexed.
    pub fn known_type(
        &self,
        types: &[Entry<TypeDef>],
        namespace: &str,
        name: &str,
    ) -> Option<Entry<TypeDef>> {
        let found = self.index_type(types, namespace, name);
        trust_miss(found, types, |t| t.full_name_is((namespace, name)))
    }

    /// The first exported type `namespace.name`.
    pub fn find_exported_type(
        &self,
        exported_types: &[Entry<ExportedType>],
        namespace: &str,
        name: &str,
    ) -> Option<Entry<ExportedType>> {
        let matches = |e: &ExportedType| e.namespace == namespace && e.name == name;
        let found = self.exported_types.find(
            exported_types,
            |e| hash_of(&(e.namespace.as_str(), e.name.as_str())),
            hash_of(&(namespace, name)),
            matches,
        );
        confirm_miss(&self.exported_types, found, exported_types, matches)
    }

    /// A type reference `namespace.name` that also `matches`, if known.
    pub fn known_type_ref(
        &self,
        type_refs: &[Entry<TypeRef>],
        namespace: &str,
        name: &str,
        matches: impl Fn(&TypeRef) -> bool,
    ) -> Option<Entry<TypeRef>> {
        let matches = |t: &TypeRef| t.full_name_is((namespace, name)) && matches(t);
        let found = self.type_refs.find(
            type_refs,
            |t| hash_of(&(t.namespace.as_str(), t.name.as_str())),
            hash_of(&(namespace, name)),
            matches,
        );
        trust_miss(found, type_refs, matches)
    }

    /// A type spec with `signature`, if known.
    pub fn known_type_spec(
        &self,
        type_specs: &[Entry<TypeSpec>],
        signature: &TypeSig,
    ) -> Option<Entry<TypeSpec>> {
        let matches = |t: &TypeSpec| t.signature == *signature;
        let found = self.type_specs.find(
            type_specs,
            |t| hash_of(&t.signature),
            hash_of(signature),
            matches,
        );
        trust_miss(found, type_specs, matches)
    }

    /// A member reference equal to `parent`, `name` and `signature`, if known.
    pub fn known_member_ref(
        &self,
        member_refs: &[Entry<MemberRef>],
        parent: &MemberRefParent,
        name: &str,
        signature: &MemberRefSig,
    ) -> Option<Entry<MemberRef>> {
        let matches =
            |m: &MemberRef| m.parent == *parent && m.name == name && m.signature == *signature;
        let found = self.member_refs.find(
            member_refs,
            |m| hash_of(&(&m.parent, m.name.as_str(), &m.signature)),
            hash_of(&(parent, name, signature)),
            matches,
        );
        trust_miss(found, member_refs, matches)
    }

    /// A method spec instantiating `method` with `instantiation`, if known.
    pub fn known_method_spec(
        &self,
        method_specs: &[Entry<MethodSpec>],
        method: &MethodDefOrRef,
        instantiation: &[TypeSig],
    ) -> Option<Entry<MethodSpec>> {
        let matches = |s: &MethodSpec| s.method == *method && s.instantiation == instantiation;
        let found = self.method_specs.find(
            method_specs,
            |s| hash_of(&(&s.method, s.instantiation.as_slice())),
            hash_of(&(method, instantiation)),
            matches,
        );
        trust_miss(found, method_specs, matches)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        dotnet::{
            entries::{well_known::SystemType, Entry, TypeDef, TypeDefOrRef},
            md::streams::tables_stream::TypeAttributes,
            module::{ModuleKind, TargetRuntime},
            signature::{MethodSig, TypeSig},
        },
        Module,
    };

    fn module_with_types(names: &[&str]) -> Module {
        let mut module = Module::new("Index", ModuleKind::Dll, TargetRuntime::NetCore(9));
        for name in names {
            module.add_type(TypeDef::new(TypeAttributes::Public, "NS", *name, None));
        }
        module
    }

    fn found(module: &Module, name: &str) -> Option<Entry<TypeDef>> {
        module.find_type(("NS", name))
    }

    #[test]
    fn finds_what_a_scan_finds_as_types_change() {
        let mut module = module_with_types(&["A", "B", "C"]);
        let (a, b, c) = (
            found(&module, "A").unwrap(),
            found(&module, "B").unwrap(),
            found(&module, "C").unwrap(),
        );

        // Renamed in place: the old name misses, the new one is found.
        b.get_mut().name = "Renamed".into();
        assert!(found(&module, "B").is_none());
        assert!(found(&module, "Renamed").unwrap().ptr_eq(&b));

        // Appended.
        let d = module.add_type(TypeDef::new(TypeAttributes::Public, "NS", "D", None));
        assert!(found(&module, "D").unwrap().ptr_eq(&d));

        // Removed from the middle, so later positions move.
        assert!(module.remove_type(&a));
        assert!(found(&module, "A").is_none());
        assert!(found(&module, "C").unwrap().ptr_eq(&c));

        // Replaced without changing the length.
        let last = module.types.len() - 1;
        module.types[last] = Entry::new(TypeDef::new(TypeAttributes::Public, "NS", "E", None));
        assert!(found(&module, "D").is_none());
        assert!(found(&module, "E").is_some());

        // Reordered without changing the length or the last entry.
        module.types.swap(1, 2);
        assert!(found(&module, "C").unwrap().ptr_eq(&c));
        assert!(found(&module, "Renamed").unwrap().ptr_eq(&b));
    }

    #[test]
    fn lookups_work_while_another_type_is_being_edited() {
        let module = module_with_types(&["A", "B"]);
        let b = found(&module, "B").unwrap();
        // Unindexed since: `B` can't be read while it is mutably borrowed.
        let fresh = module_with_types(&["A", "B"]);
        let fresh_b = fresh.types.last().unwrap().clone();
        let editing = fresh_b.get_mut();
        assert!(found(&fresh, "A").is_some());
        drop(editing);
        let editing = b.get_mut();
        assert!(found(&module, "A").is_some());
        drop(editing);
    }

    #[test]
    fn a_type_being_edited_is_passed_over_instead_of_borrowed() {
        let module = module_with_types(&["A", "B"]);
        let a = module.types[1].clone();
        assert!(a.get().full_name_is(("NS", "A")));

        // Not indexed yet: the scan passes over the borrowed `A`.
        let editing = a.get_mut();
        assert!(found(&module, "B").is_some());
        assert!(found(&module, "A").is_none());
        drop(editing);

        // Indexed: `A` is a candidate that can't be read.
        assert!(found(&module, "A").is_some());
        let editing = a.get_mut();
        assert!(found(&module, "A").is_none());
        assert!(found(&module, "B").is_some());
        drop(editing);
    }

    #[test]
    fn imports_reuse_equal_references_and_see_renamed_types() {
        let mut module = module_with_types(&["Local"]);
        module.add_assembly_ref("System.Runtime");
        let write = |module: &mut Module| {
            module
                .import_type_from("System.Runtime", SystemType::Object)
                .and_then(|object| {
                    module.import_method_on(
                        &object,
                        "ToString",
                        MethodSig::new_instance(TypeSig::STRING, vec![]),
                    )
                })
                .unwrap()
        };
        let first = write(&mut module);
        let refs = (module.type_refs.len(), module.member_refs.len());
        assert_eq!(write(&mut module), first);
        assert_eq!((module.type_refs.len(), module.member_refs.len()), refs);
        // A renamed member reference no longer matches, so a new one is added.
        let hao_member = module.member_refs.last().unwrap().clone();
        hao_member.get_mut().name = "GetHashCode".into();
        assert_ne!(write(&mut module), first);

        let list = module.add_type(TypeDef::new(TypeAttributes::Public, "NS", "T", None));
        assert!(module.import_type(("NS", "T")).is_ok());
        // Renamed to a name no reference has: still resolved to the definition.
        list.get_mut().name = "Fresh".into();
        assert_eq!(
            module.import_type(("NS", "Fresh")).unwrap(),
            TypeDefOrRef::TypeDef(list.clone())
        );
    }

    #[test]
    fn generic_instances_and_method_specs_are_reused() {
        let mut module = module_with_types(&[]);
        let list = module.corlib_type(SystemType::Object).unwrap();
        let a = module.import_generic_instance(list.clone(), vec![TypeSig::INT32]);
        let b = module.import_generic_instance(list.clone(), vec![TypeSig::INT32]);
        let c = module.import_generic_instance(list, vec![TypeSig::STRING]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        let method = module
            .import_method_on(&a, "M", MethodSig::new_static(TypeSig::VOID, vec![]))
            .unwrap();
        let first = module
            .import_method_spec(method.clone(), vec![TypeSig::INT32])
            .unwrap();
        let second = module
            .import_method_spec(method, vec![TypeSig::INT32])
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(module.method_specs.len(), 1);
    }
}
