//! Loaded dependencies live exactly as long as the module that loaded them,
//! even when they reference each other in a cycle.

use hao::prelude::*;
use hao::sync::Shared;

/// Writes `name.dll` referencing `references` into `dir`.
fn write_assembly(dir: &std::path::Path, name: &str, references: &[&str]) {
    let mut module = Module::new(name, ModuleKind::Dll, TargetRuntime::NetCore(9));
    for reference in references {
        module.add_assembly_ref(*reference);
    }
    std::fs::write(dir.join(format!("{name}.dll")), module.write().unwrap()).unwrap();
}

#[test]
fn circular_dependencies_are_freed_with_their_root() {
    let dir = std::env::temp_dir().join(format!("hao-dependency-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Root -> A -> B -> A, the shape of System <-> System.Xml.
    write_assembly(&dir, "CycleA", &["CycleB"]);
    write_assembly(&dir, "CycleB", &["CycleA"]);
    write_assembly(&dir, "CycleRoot", &["CycleA"]);

    let root = Module::from_path(dir.join("CycleRoot.dll")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let a = root
        .find_assembly_ref("CycleA")
        .unwrap()
        .get()
        .resolved_module()
        .unwrap();
    let b = a
        .find_assembly_ref("CycleB")
        .unwrap()
        .get()
        .resolved_module()
        .unwrap();
    // The cycle is intact while the root is alive.
    let a_again = b
        .find_assembly_ref("CycleA")
        .unwrap()
        .get()
        .resolved_module()
        .unwrap();
    assert!(Shared::ptr_eq(&a, &a_again));
    let (weak_a, weak_b) = (Shared::downgrade(&a), Shared::downgrade(&b));
    drop((a, b, a_again));

    drop(root);
    assert!(weak_a.upgrade().is_none(), "CycleA leaked");
    assert!(weak_b.upgrade().is_none(), "CycleB leaked");
}
