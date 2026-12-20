//! Reordering the metadata tables other rows point into (InterfaceImpl,
//! GenericParam, GenericParamConstraint, DeclSecurity) must keep those
//! references attached to the same rows: a constraint stays on its parameter
//! and a custom attribute stays on the interface implementation or parameter it
//! was written for.

use hao::dotnet::{
    CodedToken, CustomAttributeTypeToken, HasCustomAttributeToken, MemberRefParentToken,
    MetadataEdit, MetadataTable, TypeDefOrRefToken, WriterHook, WriterOptions,
};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// `Pair<A, B> where A : IComparable, B : IDisposable`, with an attribute on
/// `A` and on its constraint, plus `Impl : IDisposable, IComparable` with an
/// attribute on the `IDisposable` implementation. `IComparable` is imported
/// first so its TypeRef sorts before `IDisposable`'s.
fn sample_module() -> Module {
    let mut module = Module::new("Reorder", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let comparable = module.corlib_type(("System", "IComparable")).unwrap();
    let disposable = module.corlib_type(("System", "IDisposable")).unwrap();
    let serializable = module
        .corlib_attribute(("System", "SerializableAttribute"))
        .unwrap();
    let obsolete = module
        .corlib_attribute(("System", "ObsoleteAttribute"))
        .unwrap();

    let pair = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Pair`2",
        Some(object.clone()),
    ));
    let mut first = GenericParam::new(0, "A").with_constraint(comparable.clone());
    first
        .custom_attributes
        .push(CustomAttribute::without_arguments(serializable.clone()));
    first.constraints[0]
        .custom_attributes
        .push(CustomAttribute::without_arguments(obsolete.clone()));
    let second = GenericParam::new(1, "B").with_constraint(disposable.clone());
    pair.get_mut().generic_params.push(Entry::new(first));
    pair.get_mut().generic_params.push(Entry::new(second));

    let implementer = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Impl",
        Some(object),
    ));
    let mut disposable_impl = InterfaceImpl::new(disposable);
    disposable_impl
        .custom_attributes
        .push(CustomAttribute::without_arguments(serializable));
    implementer.get_mut().interfaces.push(disposable_impl);
    implementer
        .get_mut()
        .interfaces
        .push(InterfaceImpl::new(comparable));
    module
}

fn find_type(module: &Module, name: &str) -> Entry<TypeDef> {
    module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == name)
        .unwrap_or_else(|| panic!("type {name} is missing"))
}

/// Checks every reference in the sample survived the write.
fn assert_references_intact(bytes: &[u8]) {
    let module = Module::from_bytes(bytes).unwrap();

    let pair = find_type(&module, "Pair`2");
    let pair = pair.get();
    let params: Vec<_> = pair
        .generic_params
        .iter()
        .map(|g| g.get().clone())
        .collect();
    let a = params.iter().find(|g| g.name == "A").expect("A");
    let b = params.iter().find(|g| g.name == "B").expect("B");
    assert_eq!(a.constraints.len(), 1, "A's constraints: {a:?}");
    assert_eq!(a.constraints[0].constraint.name(), "IComparable");
    let a_constraint_attrs: Vec<_> = a.constraints[0]
        .custom_attributes
        .iter()
        .map(|c| c.type_name())
        .collect();
    assert_eq!(a_constraint_attrs, ["System.ObsoleteAttribute"]);
    let a_attrs: Vec<_> = a.custom_attributes.iter().map(|c| c.type_name()).collect();
    assert_eq!(a_attrs, ["System.SerializableAttribute"]);
    assert_eq!(b.constraints.len(), 1, "B's constraints: {b:?}");
    assert_eq!(b.constraints[0].constraint.name(), "IDisposable");
    assert!(b.constraints[0].custom_attributes.is_empty());
    assert!(b.custom_attributes.is_empty());

    let implementer = find_type(&module, "Impl");
    let implementer = implementer.get();
    assert_eq!(implementer.interfaces.len(), 2);
    for interface in &implementer.interfaces {
        let attrs: Vec<_> = interface
            .custom_attributes
            .iter()
            .map(|c| c.type_name())
            .collect();
        match interface.interface.name().as_str() {
            "IDisposable" => assert_eq!(attrs, ["System.SerializableAttribute"]),
            "IComparable" => assert!(attrs.is_empty(), "IComparable impl: {attrs:?}"),
            other => panic!("unexpected interface {other}"),
        }
    }
}

#[test]
fn plain_write_keeps_references() {
    assert_references_intact(&sample_module().write().unwrap());
}

#[test]
fn interface_impl_is_sorted_by_class_then_interface() {
    struct Check;
    impl WriterHook for Check {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            let keys: Vec<_> = md
                .interface_impl_rows()
                .iter()
                .map(|r| (r.class.0, r.interface.encode()))
                .collect();
            let mut sorted = keys.clone();
            sorted.sort();
            assert_eq!(keys, sorted, "InterfaceImpl rows are not sorted");
            assert_eq!(keys.len(), 2);
            Ok(())
        }
    }
    let bytes = sample_module()
        .write_with_options(WriterOptions::default().with_hook(&mut Check))
        .unwrap();
    assert_references_intact(&bytes);
}

/// Resolves the references straight from the assembled rows (the loader
/// expects GenericParam rows in order, so an unsorted table is checked here
/// rather than by reloading).
struct RowReferences {
    /// `(parameter, constraint)` names, one per GenericParamConstraint row.
    constraints: Vec<(String, String)>,
    /// `(owner description, attribute name)`, one per CustomAttribute row on a
    /// GenericParam, GenericParamConstraint or InterfaceImpl.
    attributes: Vec<(String, String)>,
}

impl RowReferences {
    fn read(md: &MetadataEdit) -> Self {
        let strings = md.strings_bytes();
        let string = |offset: u32| {
            let rest = &strings[offset as usize..];
            let end = rest.iter().position(|&b| b == 0).unwrap();
            String::from_utf8(rest[..end].to_vec()).unwrap()
        };
        let type_name = |token: CodedToken<TypeDefOrRefToken>| match token.target {
            TypeDefOrRefToken::TypeRef => string(md.type_ref_rows()[token.rid as usize - 1].name.0),
            TypeDefOrRefToken::TypeDef => string(md.type_def_rows()[token.rid as usize - 1].name.0),
            TypeDefOrRefToken::TypeSpec => "<spec>".to_string(),
        };
        let param_name = |rid: u32| string(md.generic_param_rows()[rid as usize - 1].name.0);
        let constraint = |rid: u32| {
            let row = &md.generic_param_constraint_rows()[rid as usize - 1];
            (param_name(row.owner.0), type_name(row.constraint))
        };

        let mut constraints: Vec<_> = (1..=md.generic_param_constraint_rows().len() as u32)
            .map(constraint)
            .collect();
        constraints.sort();

        let mut attributes = Vec::new();
        for row in md.custom_attribute_rows() {
            let owner = match row.parent.target {
                HasCustomAttributeToken::GenericParam => {
                    format!("param {}", param_name(row.parent.rid))
                }
                HasCustomAttributeToken::GenericParamConstraint => {
                    let (param, ty) = constraint(row.parent.rid);
                    format!("constraint {param}: {ty}")
                }
                HasCustomAttributeToken::InterfaceImpl => {
                    let interface = &md.interface_impl_rows()[row.parent.rid as usize - 1];
                    let class = string(md.type_def_rows()[interface.class.0 as usize - 1].name.0);
                    format!("impl {class}: {}", type_name(interface.interface))
                }
                _ => continue,
            };
            let CustomAttributeTypeToken::MemberRef = row.ty.target else {
                panic!("sample attributes are MemberRef constructors");
            };
            let ctor = &md.member_ref_rows()[row.ty.rid as usize - 1];
            let MemberRefParentToken::TypeRef = ctor.class.target else {
                panic!("sample attribute constructors live on TypeRefs");
            };
            let attribute = string(md.type_ref_rows()[ctor.class.rid as usize - 1].name.0);
            attributes.push((owner, attribute));
        }
        attributes.sort();
        Self {
            constraints,
            attributes,
        }
    }

    fn assert_intact(&self) {
        let pairs = |items: &[(&str, &str)]| -> Vec<(String, String)> {
            items
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        assert_eq!(
            self.constraints,
            pairs(&[("A", "IComparable"), ("B", "IDisposable")])
        );
        assert_eq!(
            self.attributes,
            pairs(&[
                ("constraint A: IComparable", "ObsoleteAttribute"),
                ("impl Impl: IDisposable", "SerializableAttribute"),
                ("param A", "SerializableAttribute"),
            ])
        );
    }
}

/// Runs after the reordering hooks and checks the rows they left.
struct CheckRowReferences;
impl WriterHook for CheckRowReferences {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
        RowReferences::read(md).assert_intact();
        Ok(())
    }
}

#[test]
fn unsorted_tables_hook_keeps_references() {
    let mut check = CheckRowReferences;
    sample_module()
        .write_with_options(
            WriterOptions::default()
                .with_unsorted_tables()
                .with_hook(&mut check),
        )
        .unwrap();
}

/// Reverses then re-sorts each referenced table: both must carry the referrers
/// along.
struct ReverseThenSort;
impl WriterHook for ReverseThenSort {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
        for table in [
            MetadataTable::InterfaceImpl,
            MetadataTable::GenericParam,
            MetadataTable::GenericParamConstraint,
            MetadataTable::DeclSecurity,
        ] {
            md.reverse_table(table);
            md.sort_table(table);
        }
        md.sort_table(MetadataTable::CustomAttribute);
        Ok(())
    }
}

#[test]
fn reverse_then_sort_keeps_references() {
    let bytes = sample_module()
        .write_with_options(WriterOptions::default().with_hook(&mut ReverseThenSort))
        .unwrap();
    assert_references_intact(&bytes);
}

/// A referrer left pointing past the end of the table it indexes (here a
/// constraint whose parameter row was popped) is dangling, not the legal
/// one-past run-list sentinel, and validation must reject it.
#[test]
fn validate_rejects_a_dangling_referrer() {
    struct PopParam;
    impl WriterHook for PopParam {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            md.generic_param_rows_mut().pop();
            Ok(())
        }
    }
    let error = sample_module()
        .write_with_options(WriterOptions::default().with_hook(&mut PopParam))
        .expect_err("a dangling GenericParamConstraint.Owner must fail validation");
    assert!(
        error.to_string().contains("GenericParam"),
        "unexpected error: {error}"
    );
}
