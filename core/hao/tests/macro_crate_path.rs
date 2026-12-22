//! The `crate = <path>,` argument of the IL macros: an expansion reaches the
//! `hao` crate through the given path.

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
