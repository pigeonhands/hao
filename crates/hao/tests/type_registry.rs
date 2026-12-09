//! `#[derive(TypeRegistry)]` — a user's own type registry for a custom DLL works
//! through the same `TypeName` surface as hao's built-in BCL catalog, and carries
//! value-type-ness inline via `#[registry(value_type)]`.

use hao::dotnet::entries::well_known::{TypeName, WellKnownModule};
use hao::TypeRegistry;

#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq)]
#[registry(namespace = "MyGame.Core", module = SystemRuntime)]
enum MyGameType {
    Player,
    #[registry(value_type)]
    Vector3,
    #[registry(name = "List`1")]
    List,
    #[registry(module = SystemConsole)]
    Elsewhere,
}

#[test]
fn custom_type_registry() {
    // TypeName: namespace from the container, name (with arity) from the variant.
    assert_eq!(
        MyGameType::Player.type_name(),
        ("MyGame.Core".into(), "Player".into())
    );
    assert_eq!(
        MyGameType::List.type_name(),
        ("MyGame.Core".into(), "List`1".into())
    );
    assert_eq!(MyGameType::List.name(), "List"); // arity stripped for display
    assert_eq!(MyGameType::List.metadata_name(), "List`1");

    // Value-type-ness is inline and reaches through `TypeName`.
    assert!(MyGameType::Vector3.is_value_type());
    assert!(!MyGameType::Player.is_value_type());
    assert!((&MyGameType::Vector3 as &dyn TypeName).is_value_type());

    // Round-trip by metadata name.
    assert_eq!(
        MyGameType::from_type_name("Vector3"),
        Some(MyGameType::Vector3)
    );
    assert_eq!(MyGameType::from_type_name("List`1"), Some(MyGameType::List));
    assert_eq!(MyGameType::from_type_name("Nope"), None);

    // Default module from the container; per-variant override.
    assert_eq!(MyGameType::Player.module(), WellKnownModule::SystemRuntime);
    assert_eq!(
        MyGameType::Elsewhere.module(),
        WellKnownModule::SystemConsole
    );
}
