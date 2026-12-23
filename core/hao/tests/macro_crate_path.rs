//! The `crate = <path>` argument of the macros and derives: an expansion reaches
//! the `hao` crate through the given path.

use hao::prelude::*;

/// Another route to the `hao` crate, as a crate re-exporting it has.
mod reexport {
    pub use hao as inner;
}

/// A leading `crate = <path>,` makes an expansion reach `hao` through that
/// path, nested `managed { .. }` bodies of a class included.
#[test]
fn macros_reach_hao_through_a_given_path() {
    let body = hao::managed_body! {
        crate = crate::reexport::inner,
        params(a: i32),
        result: i32,
        body {
            let doubled: i32 = a + a;
            return doubled;
        },
    };
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Add));

    let mut module = Module::new("CratePath", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let class = hao::dotnet_class! {
        crate = crate::reexport::inner,
        &mut module =>
        static class "App".Maths {
            fn Twice(a: i32) -> i32 = managed {
                body {
                    let doubled: i32 = a + a;
                    return doubled;
                },
            };
        }
    }
    .unwrap();
    assert!(module.find_method("App.Maths", "Twice").is_some());
    let _ = class;
}

#[derive(Debug, Clone, Copy, PartialEq, hao::TypeRegistry)]
#[registry(crate = crate::reexport::inner, namespace = "Game", assembly = "Game")]
enum GameType {
    Player,
}

#[derive(Debug, Clone, Copy, hao::MethodRegistry)]
#[registry(on = GameType::Player, crate = crate::reexport::inner)]
enum PlayerMethod {
    #[sig(instance "Heal" (i32) -> void)]
    Heal,
}

#[derive(Debug, Clone, Copy, hao::FieldRegistry)]
#[registry(on = GameType::Player, crate = crate::reexport::inner)]
enum PlayerField {
    #[field("Health" : i32)]
    Health,
}

#[derive(hao::dotnet::bind::DotnetObject)]
#[dotnet(crate = crate::reexport::inner, name = "Game.Player")]
struct Player {
    health: i32,
}

/// The derives take the same path in the attribute they already read.
#[test]
fn derives_reach_hao_through_a_given_path() {
    use hao::dotnet::bind::DotnetObject;
    use hao::dotnet::entries::well_known::RegistryImport;

    let mut module = Module::new("CratePath", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let heal = PlayerMethod::Heal.import_into(&mut module).unwrap();
    assert!(matches!(heal.token, MemberToken::MemberRef(_)));
    let health = PlayerField::Health.import_into(&mut module).unwrap();
    assert!(matches!(health, MemberToken::MemberRef(_)));
    let player = Player { health: 5 }.dotnet_object();
    assert_eq!(player.type_name, "Game.Player");
}
