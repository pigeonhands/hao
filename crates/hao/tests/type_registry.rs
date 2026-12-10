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

    // `full_name()` concatenates namespace + metadata name (arity suffix kept).
    assert_eq!(MyGameType::Player.full_name(), "MyGame.Core.Player");
    assert_eq!(MyGameType::List.full_name(), "MyGame.Core.List`1");
}

/// A custom-DLL registry (`assembly = "Name"`): `module()` is the assembly name as a
/// `&'static str`, and both `full_name()` and `module()` are `const fn` — so they can
/// seed a `const`/`static`, which is how hao-godot's method bindings use them.
#[derive(TypeRegistry, Clone, Copy)]
#[registry(namespace = "Godot", assembly = "GodotSharp")]
enum CustomDllType {
    Node,
    Node2D,
}

#[test]
fn custom_assembly_registry_const_usable() {
    // Usable in a `const` context, not just at runtime.
    const NODE_FULL: &str = CustomDllType::Node.full_name();
    const NODE_ASM: &str = CustomDllType::Node.module();
    assert_eq!(NODE_FULL, "Godot.Node");
    assert_eq!(NODE_ASM, "GodotSharp");

    assert_eq!(CustomDllType::Node2D.full_name(), "Godot.Node2D");
    assert_eq!(CustomDllType::Node2D.module(), "GodotSharp");
}
