//! The `dotnet_class!` expression form returns a handle that Derefs to the
//! `Entry<TypeDef>` and exposes each declared method as a field.

use hao::dotnet::entries::{Entry, TypeDef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::module::{ModuleKind, TargetRuntime};
use hao::Module;

#[test]
fn expression_form_exposes_method_handles_and_derefs() {
    let mut module = Module::new(
        "Handles",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let class = hao::dotnet_class! { &mut module =>
        static class "H.Test".Ops {
            fn First() -> () = managed { body { }, };
            fn Second(x: i32) -> i32 = managed { body { return x; }, };
        }
    }
    .unwrap();

    // Each declared method is a field on the returned handle (a `MemberToken`),
    // naming the method the type actually holds.
    assert!(matches!(class.First, MemberToken::Method(_)));
    assert!(matches!(class.Second, MemberToken::Method(_)));
    assert_eq!(class.First.name(), "First");
    assert_eq!(class.Second.name(), "Second");

    // Deref still gives the whole Entry<TypeDef> API, and the field handle names a
    // method the type actually declares.
    assert_eq!(class.get().methods.len(), 2);
    assert!(class.get().methods.iter().any(|m| m.get().name == "Second"));

    // From recovers the Entry<TypeDef> by value.
    let ty: Entry<TypeDef> = class.into();
    assert_eq!(ty.get().name, "Ops");
}
