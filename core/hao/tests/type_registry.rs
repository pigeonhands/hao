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

    // `Into<&'static str>` (the metadata name) — the conversion strum's
    // `IntoStaticStr` used to provide, now intrinsic to the derive.
    let by_ref: &'static str = (&MyGameType::List).into();
    let by_val: &'static str = MyGameType::Player.into();
    assert_eq!(by_ref, "List`1");
    assert_eq!(by_val, "Player");
}

/// A custom-DLL registry (`assembly = "Name"`): `module()` is the assembly name as a
/// `&'static str`, and both `full_name()` and `module()` are `const fn` — so they can
/// seed a `const`/`static`, which is how hao-godot's method bindings use them.
#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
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

/// A nested registry type (`#[registry(nested_in = Enclosing)]`): empty namespace,
/// `Enclosing/Name` full name, and an import that produces a `TypeRef` scoped to the
/// enclosing type (not a flat `"Ns.Enclosing/Name"` reference).
#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(namespace = "Godot", assembly = "GodotSharp")]
enum NestedDllType {
    Image,
    #[registry(name = "Format", nested_in = Image, value_type)]
    ImageFormat,
}

#[test]
fn nested_type_registry() {
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::module::{ModuleKind, TargetRuntime};

    // Naming: the nested type has an empty namespace; full_name is enclosing/nested.
    assert_eq!(NestedDllType::Image.full_name(), "Godot.Image");
    assert_eq!(NestedDllType::ImageFormat.full_name(), "Godot.Image/Format");
    assert_eq!(
        NestedDllType::ImageFormat.type_name(),
        ("".into(), "Format".into())
    );

    // Import produces a TypeRef scoped to the enclosing type: its own name is the
    // bare "Format" with an empty namespace (a wrong flat import would name it
    // "Image/Format" in namespace "Godot").
    let mut module = hao::Module::new("NestedTest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let sig = RegistryImport::import_into(NestedDllType::ImageFormat, &mut module).unwrap();
    let tdor = sig
        .type_def_or_ref()
        .expect("a value-type sig has a type ref");
    match tdor {
        TypeDefOrRef::TypeRef(r) => {
            let r = r.get();
            assert_eq!(r.name, "Format");
            assert_eq!(r.namespace, "");
        }
        other => panic!("expected a nested TypeRef, got {other:?}"),
    }
    assert_eq!(tdor.full_name(), "Godot.Image/Format");
}

/// A `MethodRegistry` on a custom-DLL type exposes the runtime (native-lookup)
/// surface as `const fn`s — method name, arity, and the declaring type — so a single
/// declaration can seed a `static` binding (runtime) *and* import against a parsed
/// module (static, via `RegistryImport`).
#[derive(hao::MethodRegistry)]
#[registry(on = CustomDllType::Node)]
enum NodeMethod {
    #[sig(instance "GetChild" (i32, bool) -> object)]
    GetChild,
    #[sig(instance "get_Name" () -> object)]
    GetName,
    // Exercises the extended primitive grammar: f32/u8/u64 (not just f64/i32).
    #[sig(instance "Mix" (f32, u8, u64) -> f32)]
    Mix,
    // BCL primitives named as registry types.
    #[sig(instance "Wrap" ({ hao::prelude::well_known::SystemType::Int32 }, { hao::prelude::well_known::SystemType::String }) -> { hao::prelude::well_known::SystemType::Object })]
    Wrap,
}

#[derive(hao::FieldRegistry)]
#[registry(on = CustomDllType::Node)]
enum NodeField {
    #[field("Name" : object)]
    Name,
    #[field(static "Count" : i32)]
    Count,
}

/// The emit API: a registry method/type/field imports and emits IL straight onto an
/// `Emitter`, no body macro. Verifies the right opcodes come out.
#[test]
fn registry_emit_api() {
    use hao::dotnet::il::{EmitCall, EmitType, Emitter, OpCode};
    use hao::dotnet::module::{ModuleKind, TargetRuntime};

    let mut module = hao::Module::new("EmitTest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let mut e = Emitter::new();
    e.ldnull(); // stand-in receiver
    NodeMethod::GetName.emit_call(&mut module, &mut e).unwrap(); // instance on a class -> callvirt
    e.ldnull();
    NodeField::Name.emit_load(&mut module, &mut e).unwrap(); // instance field -> ldfld
    NodeField::Count.emit_load(&mut module, &mut e).unwrap(); // static field -> ldsfld
    e.ldc_i4(1);
    CustomDllType::Node
        .emit_newarr(&mut module, &mut e)
        .unwrap(); // type -> newarr
    e.ret();
    let body = e.finish();

    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(ops.contains(&OpCode::Callvirt));
    assert!(ops.contains(&OpCode::Ldfld));
    assert!(ops.contains(&OpCode::Ldsfld));
    assert!(ops.contains(&OpCode::Newarr));
}

#[test]
fn method_registry_runtime_accessors() {
    // The runtime surface is usable in a `const` (what a lazy binding needs).
    const NAME: &str = NodeMethod::GetChild.method_name();
    const ARITY: i32 = NodeMethod::GetChild.param_count();
    const DECL_FULL: &str = NodeMethod::GetChild.declaring().full_name();
    const DECL_ASM: &str = NodeMethod::GetChild.declaring().module();
    assert_eq!(NAME, "GetChild");
    assert_eq!(ARITY, 2); // (i32, bool) — optional params included
    assert_eq!(DECL_FULL, "Godot.Node");
    assert_eq!(DECL_ASM, "GodotSharp");

    assert_eq!(NodeMethod::GetName.method_name(), "get_Name");
    assert_eq!(NodeMethod::GetName.param_count(), 0);
    // `declaring()` hands back the TypeRegistry value itself.
    assert_eq!(NodeMethod::GetName.declaring(), CustomDllType::Node);

    // The extended-primitive sig (f32/u8/u64) compiles and imports.
    assert_eq!(NodeMethod::Mix.param_count(), 3);
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::module::{ModuleKind, TargetRuntime};
    let mut module = hao::Module::new("PrimTest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    RegistryImport::import_into(NodeMethod::Mix, &mut module).expect("import Mix");
}

/// The registry traits: a token or a type is looked up in any registry, a
/// user's as well as hao's catalog, and code can be generic over registries.
#[test]
fn registry_traits_look_tokens_and_types_up() {
    use hao::dotnet::entries::well_known::{
        MethodRegistry, NamespaceRegistry, RegistryImport, SystemTextType, WellKnown,
        WellKnownMethod, WellKnownNamespace,
    };
    use hao::dotnet::module::{ModuleKind, TargetRuntime};

    let mut module = hao::Module::new("Lookup", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // A call token resolves to the user's method; the overload is picked by its
    // parameters, and hao's own catalog doesn't claim it.
    let get_child = RegistryImport::import_into(NodeMethod::GetChild, &mut module).unwrap();
    assert_eq!(
        get_child
            .token
            .registry_method::<NodeMethod>()
            .map(|m| m.method_name()),
        Some("GetChild")
    );
    assert!(get_child
        .token
        .registry_method::<WellKnownMethod>()
        .is_none());
    assert!(get_child.token.well_known_method().is_none());

    // Types, a nested one through its enclosing type.
    let image = RegistryImport::import_into(NestedDllType::Image, &mut module).unwrap();
    let format = RegistryImport::import_into(NestedDllType::ImageFormat, &mut module).unwrap();
    let image = image.type_def_or_ref().unwrap();
    let format = format.type_def_or_ref().unwrap();
    assert_eq!(
        image.registry_type::<NestedDllType>(),
        Some(NestedDllType::Image)
    );
    assert_eq!(
        format.registry_type::<NestedDllType>(),
        Some(NestedDllType::ImageFormat)
    );
    assert_eq!(format.registry_type::<CustomDllType>(), None);

    // hao's catalog through the same lookups.
    let builder = RegistryImport::import_into(SystemTextType::StringBuilder, &mut module).unwrap();
    let builder = builder.type_def_or_ref().unwrap();
    assert_eq!(
        builder.registry_type::<WellKnown>(),
        Some(WellKnown::from(SystemTextType::StringBuilder))
    );
    assert_eq!(builder.registry_type::<WellKnown>(), builder.well_known());

    // Generic code over registries.
    fn names<N: NamespaceRegistry>() -> Vec<&'static str> {
        N::ALL.iter().map(|n| n.name()).collect()
    }
    fn is_on<M: MethodRegistry>(m: &M, ty: M::Declaring) -> bool
    where
        M::Declaring: PartialEq,
    {
        m.declaring() == ty
    }
    assert!(names::<WellKnownNamespace>().contains(&"System.Text"));
    assert_eq!(
        WellKnownNamespace::of(WellKnown::from(SystemTextType::StringBuilder)),
        WellKnownNamespace::SystemText
    );
    assert!(is_on(&NodeMethod::GetName, CustomDllType::Node));
    assert!(!is_on(&NodeMethod::GetName, CustomDllType::Node2D));
}

/// A BCL primitive named as a registry type (`{ SystemType::Int32 }`) is encoded
/// as its element type in the signature, and a call to it recognizes back.
#[test]
fn primitive_registry_types_encode_as_primitives() {
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::module::{ModuleKind, TargetRuntime};
    use hao::dotnet::signature::TypeSig;

    let mut module = hao::Module::new("Prim", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let wrap = NodeMethod::Wrap.import_into(&mut module).unwrap();
    let sig = wrap.token.method_sig().unwrap();
    assert_eq!(sig.params, [TypeSig::INT32, TypeSig::STRING]);
    assert_eq!(sig.ret, TypeSig::OBJECT);
    assert!(matches!(
        wrap.token.registry_method::<NodeMethod>(),
        Some(NodeMethod::Wrap)
    ));
}

/// Two levels of sibling nesting: `Outer/Middle/Inner`, imported as a chain of
/// nested references (each scoped to the one enclosing it).
#[derive(TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(namespace = "Godot", assembly = "GodotSharp")]
enum DeepNestedType {
    Outer,
    #[registry(name = "Middle", nested_in = Outer)]
    OuterMiddle,
    #[registry(name = "Inner", nested_in = OuterMiddle, value_type)]
    OuterMiddleInner,
}

#[derive(hao::FieldRegistry)]
#[registry(on = DeepNestedType::OuterMiddle)]
enum MiddleField {
    #[field(static "Count" : i32)]
    Count,
}

#[test]
fn two_level_nested_registry_types() {
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::entries::{MemberRefParent, ResolutionScope, TypeDefOrRef};
    use hao::dotnet::il::MemberToken;
    use hao::dotnet::module::{ModuleKind, TargetRuntime};

    assert_eq!(
        DeepNestedType::OuterMiddleInner.full_name(),
        "Godot.Outer/Middle/Inner"
    );
    assert_eq!(
        DeepNestedType::OuterMiddle.full_name(),
        "Godot.Outer/Middle"
    );

    let mut module = hao::Module::new("Deep", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let inner = RegistryImport::import_into(DeepNestedType::OuterMiddleInner, &mut module).unwrap();
    let inner = inner.type_def_or_ref().unwrap().clone();
    assert_eq!(inner.full_name(), "Godot.Outer/Middle/Inner");
    let TypeDefOrRef::TypeRef(inner) = inner else {
        panic!("expected a TypeRef");
    };
    let Some(ResolutionScope::TypeRef(middle)) = inner.get().scope.clone() else {
        panic!("Inner must be scoped to Middle");
    };
    assert_eq!(middle.get().name, "Middle");
    assert_eq!(middle.get().namespace, "");
    assert!(matches!(
        middle.get().scope,
        Some(ResolutionScope::TypeRef(_))
    ));

    // A field of a nested type is referenced on the nested reference, not on a
    // flat top-level `Middle`.
    let count = RegistryImport::import_into(MiddleField::Count, &mut module).unwrap();
    let MemberToken::MemberRef(count) = count else {
        panic!("expected a field MemberRef");
    };
    let MemberRefParent::TypeRef(parent) = count.get().parent.clone() else {
        panic!("expected a TypeRef parent");
    };
    assert_eq!(
        TypeDefOrRef::TypeRef(parent).full_name(),
        "Godot.Outer/Middle"
    );
}
