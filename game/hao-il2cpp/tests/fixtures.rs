#![cfg(feature = "test-fixtures")]

//! A game built in code is read through the same entry points as a real one.

use hao::dotnet::{
    md::streams::tables_stream::{FieldFlags, MethodFlags},
    signature::PrimitiveType,
};
use hao_il2cpp::{
    binary::TypeKind,
    fixtures::{FixtureType, GameFixture},
    Error, Game,
};

fn primitive(primitive: PrimitiveType) -> FixtureType {
    FixtureType::Primitive(primitive)
}

/// ```csharp
/// namespace Game {
///     public class Entity { protected int id; public abstract void Tick(); }
///     public struct Vector { public float x; public float y; }
///     public class Player : Entity {
///         private int health;
///         public static string Name;
///         private Vector[] path;
///         public void Heal(int amount) {}
///         public static Player Find(string name, ref Vector near) => default;
///     }
/// }
/// ```
fn fixture() -> GameFixture {
    let mut fixture = GameFixture::new("Game.dll");
    let entity = fixture.add_class("Game", "Entity");
    let vector = fixture.add_value_type("Game", "Vector");
    let player = fixture.add_class("Game", "Player");
    fixture.set_base_class(player, entity);

    fixture.add_field(
        entity,
        "id",
        FieldFlags::Family,
        primitive(PrimitiveType::I4),
    );
    fixture.add_method(
        entity,
        "Tick",
        MethodFlags::Public | MethodFlags::Abstract | MethodFlags::Virtual,
        primitive(PrimitiveType::Void),
        &[],
    );
    for name in ["x", "y"] {
        fixture.add_field(
            vector,
            name,
            FieldFlags::Public,
            primitive(PrimitiveType::R4),
        );
    }
    fixture.add_field(
        player,
        "health",
        FieldFlags::Private,
        primitive(PrimitiveType::I4),
    );
    fixture.add_field(
        player,
        "Name",
        FieldFlags::Public | FieldFlags::Static,
        primitive(PrimitiveType::String),
    );
    fixture.add_field(
        player,
        "path",
        FieldFlags::Private,
        FixtureType::SzArray(Box::new(FixtureType::ValueType(vector))),
    );
    fixture.add_method(
        player,
        "Heal",
        MethodFlags::Public,
        primitive(PrimitiveType::Void),
        &[("amount", primitive(PrimitiveType::I4))],
    );
    fixture.add_method(
        player,
        "Find",
        MethodFlags::Public | MethodFlags::Static,
        FixtureType::Class(player),
        &[
            ("name", primitive(PrimitiveType::String)),
            (
                "near",
                FixtureType::ByReference(Box::new(FixtureType::ValueType(vector))),
            ),
        ],
    );
    fixture
}

fn check(game: &Game) {
    assert_eq!(game.image_names().collect::<Vec<_>>(), ["Game.dll"]);
    let names: Vec<String> = game.types().map(|ty| ty.full_name()).collect();
    assert_eq!(names, ["Game.Entity", "Game.Vector", "Game.Player"]);

    let player = game.find_type("Game.Player").unwrap();
    assert_eq!(player.image_name(), "Game.dll");
    assert_eq!(player.base_type_name().as_deref(), Some("Game.Entity"));
    let fields: Vec<String> = player.fields().map(|field| field.to_string()).collect();
    assert_eq!(
        fields,
        ["int health", "static string Name", "Game.Vector[] path"]
    );
    assert!(player.find_field("Name").unwrap().is_static());
    let methods: Vec<String> = player.methods().map(|method| method.to_string()).collect();
    assert_eq!(
        methods,
        [
            "void Heal(int amount)",
            "static Game.Player Find(string name, ref Game.Vector near)"
        ]
    );

    // Each type definition's own type points back at it.
    for ty in game.types() {
        let own = game.binary().type_at(ty.definition().byval_type_index);
        match own.map(|own| &own.kind) {
            Some(TypeKind::Class(index) | TypeKind::ValueType(index)) => {
                assert_eq!(*index, ty.index())
            }
            other => panic!("{} has the type {other:?}", ty.full_name()),
        }
    }
    let vector = game.find_type("Game.Vector").unwrap();
    assert!(matches!(
        game.binary()
            .type_at(vector.definition().byval_type_index)
            .unwrap()
            .kind,
        TypeKind::ValueType(_)
    ));

    // A method with code has its own address, where one `ret` is; an
    // abstract one has none.
    let heal = player.find_method("Heal").unwrap();
    let find = player.find_method("Find").unwrap();
    let (heal_code, find_code) = (heal.code_address().unwrap(), find.code_address().unwrap());
    assert_ne!(heal_code, find_code);
    assert_eq!(game.bytes_at(heal_code, 1), Some(vec![0xC3]));
    assert_eq!(game.bytes_at(find_code, 1), Some(vec![0xC3]));
    assert_eq!(
        game.binary()
            .method_pointer("Game.dll", heal.definition().token),
        Some(heal_code)
    );
    let tick = game
        .find_type("Game.Entity")
        .unwrap()
        .find_method("Tick")
        .unwrap();
    assert_eq!(tick.code_address(), None);
}

#[test]
fn a_fixture_is_read_from_its_bytes() {
    let fixture = fixture();
    check(&fixture.game().unwrap());
    check(&Game::from_bytes(fixture.metadata_bytes(), &fixture.binary_bytes()).unwrap());
}

#[test]
fn a_fixture_is_opened_as_a_game_folder() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("il2cpp_fixture_game");
    let fixture = fixture();
    fixture.write_to(&dir).unwrap();
    check(&Game::open(&dir).unwrap());
    let metadata = dir.join("Game_Data/il2cpp_data/Metadata/global-metadata.dat");
    check(&Game::from_files(metadata, dir.join("GameAssembly.so")).unwrap());
}

#[test]
fn a_method_s_token_is_the_one_the_game_gives_it() {
    let mut fixture = GameFixture::new("Game.dll");
    let first = fixture.add_class("", "First");
    let second = fixture.add_class("", "Second");
    let void = || primitive(PrimitiveType::Void);
    let run = fixture.add_method(second, "Run", MethodFlags::Public, void(), &[]);
    let stop = fixture.add_method(second, "Stop", MethodFlags::Public, void(), &[]);
    assert_eq!((run, stop), (0x0600_0001, 0x0600_0002));
    let game = fixture.game().unwrap();
    let second_type = game.find_type("Second").unwrap();
    assert_eq!(
        second_type.find_method("Stop").unwrap().definition().token,
        stop
    );

    // A method added to an earlier type comes before them.
    let start = fixture.add_method(first, "Start", MethodFlags::Public, void(), &[]);
    assert_eq!(start, 0x0600_0001);
    let game = fixture.game().unwrap();
    let token = |type_name: &str, method: &str| {
        let ty = game.find_type(type_name).unwrap();
        ty.find_method(method).unwrap().definition().token
    };
    assert_eq!(token("First", "Start"), 0x0600_0001);
    assert_eq!(token("Second", "Run"), 0x0600_0002);
}

#[test]
fn a_fixture_with_no_types_is_not_a_game() {
    assert!(matches!(
        GameFixture::new("Empty.dll").game(),
        Err(Error::Binary(_))
    ));
}

#[test]
fn a_fixture_generates_a_declaration_assembly() {
    let assemblies = fixture().game().unwrap().generate().unwrap();
    assert_eq!(assemblies.len(), 1);
    assert_eq!(assemblies[0].file_name, "Game.dll");
    let module = &assemblies[0].module;
    let player = module.find_type(("Game", "Player")).unwrap();
    assert!(player.get().find_field("health").is_some());
    assert!(player.get().find_method("Heal").is_some());
}
