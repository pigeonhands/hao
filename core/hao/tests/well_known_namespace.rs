//! `WellKnownNamespace`: the namespace enum the `WellKnown` aggregate is generated
//! from, how a type or method maps back to it (nested types to their enclosing
//! type's), and `#[derive(NamespaceRegistry)]` on a user's own registries.

use hao::dotnet::entries::well_known::{
    ListEnumeratorMethod, ListNestedType, StringBuilderNestedType, StringMethod,
    SystemCollectionsGenericType, SystemIoType, SystemTextType, SystemType, TypeName, WellKnown,
    WellKnownMethod, WellKnownNamespace,
};
use hao::{NamespaceRegistry, TypeRegistry};

#[test]
fn namespaces_name_and_parse() {
    for &ns in WellKnownNamespace::ALL {
        assert_eq!(WellKnownNamespace::from_name(ns.name()), Some(ns));
    }
    assert_eq!(
        WellKnownNamespace::from_name("System.IO"),
        Some(WellKnownNamespace::SystemIo)
    );
    assert_eq!(WellKnownNamespace::from_name("System.Nope"), None);
    assert_eq!(WellKnownNamespace::SystemText.to_string(), "System.Text");
    // A registry's namespace is its variant's name, still a const.
    const NS: &str = SystemTextType::NAMESPACE;
    assert_eq!(NS, "System.Text");
    const FULL: &str = SystemType::Object.full_name();
    assert_eq!(FULL, "System.Object");
}

#[test]
fn types_and_methods_map_to_their_namespace() {
    use WellKnownNamespace as N;
    assert_eq!(
        WellKnown::from(SystemTextType::StringBuilder).namespace(),
        N::SystemText
    );
    assert_eq!(WellKnownNamespace::from(SystemIoType::Stream), N::SystemIo);
    assert_eq!(N::from(WellKnown::from(SystemType::String)), N::System);
    // A nested type is in its enclosing type's namespace.
    assert_eq!(
        WellKnown::from(ListNestedType::Enumerator).namespace(),
        N::SystemCollectionsGeneric
    );
    assert_eq!(
        WellKnown::from(StringBuilderNestedType::AppendInterpolatedStringHandler).namespace(),
        N::SystemText
    );
    let concat = WellKnownMethod::from(StringMethod::Concat2);
    assert_eq!(concat.namespace(), N::System);
    assert_eq!(N::from(concat), N::System);
    assert_eq!(
        WellKnownMethod::from(ListEnumeratorMethod::MoveNext).namespace(),
        N::SystemCollectionsGeneric
    );
}

#[test]
fn lookups_on_the_aggregate_and_the_registries() {
    let list = WellKnown::from(SystemCollectionsGenericType::List_1);
    assert_eq!(
        WellKnown::from_full_name("System.Collections.Generic", "List`1"),
        Some(list)
    );
    assert_eq!(
        SystemCollectionsGenericType::from_full_name("System.Collections.Generic", "List`1"),
        Some(SystemCollectionsGenericType::List_1)
    );
    assert_eq!(
        SystemTextType::from_full_name("System", "StringBuilder"),
        None
    );
    // Nested: reached through the enclosing type, never by full name.
    let enumerator = WellKnown::from(ListNestedType::Enumerator);
    assert_eq!(WellKnown::from_nested(list, "Enumerator"), Some(enumerator));
    assert_eq!(
        ListNestedType::from_nested(list, "Enumerator"),
        Some(ListNestedType::Enumerator)
    );
    assert_eq!(ListNestedType::Enumerator.enclosing(), Some(list));
    assert_eq!(enumerator.enclosing(), Some(list));
    assert_eq!(list.enclosing(), None);
    assert_eq!(enumerator.metadata_full_name(), ("", "Enumerator"));
    assert_eq!(WellKnown::from_full_name("", "Enumerator"), None);
}

// A user's own namespaces, one with a nested registry.
#[derive(Debug, Copy, Clone, PartialEq, Eq, NamespaceRegistry)]
#[registry(types = GameType)]
#[aggregate(derive(Debug, Copy, Clone, PartialEq))]
enum GameNamespace {
    #[registry(name = "Game.Core", types = CoreType, nested(PlayerNested(PlayerNestedType)))]
    Core,
    #[registry(name = "Game.Ui", types = UiType)]
    Ui,
}

#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
#[registry(namespace = GameNamespace::Core, module = SystemRuntime)]
enum CoreType {
    Player,
    #[registry(name = "List`1")]
    List,
}

#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
#[registry(namespace = GameNamespace::Core, member_of = GameType, module = SystemRuntime)]
enum PlayerNestedType {
    #[registry(nested_in = CoreType::Player, value_type)]
    Stats,
}

#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
#[registry(namespace = GameNamespace::Ui, module = SystemRuntime)]
enum UiType {
    Button,
}

#[test]
fn a_user_namespace_registry() {
    assert_eq!(CoreType::Player.full_name(), "Game.Core.Player");
    assert_eq!(CoreType::List.full_name(), "Game.Core.List`1");
    assert_eq!(
        UiType::Button.type_name(),
        ("Game.Ui".into(), "Button".into())
    );
    let player = GameType::from(CoreType::Player);
    let stats = GameType::from(PlayerNestedType::Stats);
    assert_eq!(
        GameType::from_full_name("Game.Ui", "Button"),
        Some(UiType::Button.into())
    );
    assert_eq!(GameType::from_nested(player, "Stats"), Some(stats));
    assert_eq!(stats.enclosing(), Some(player));
    assert_eq!(stats.namespace(), GameNamespace::Core);
    assert_eq!(GameNamespace::from(UiType::Button), GameNamespace::Ui);
    assert!(stats.is_value_type());
    assert_eq!(stats.full_name(), ("", "Stats"));
}
