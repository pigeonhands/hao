//! `SceneTree` and `Node` on objects the collector moves: every
//! managed method of the stand-in compacts the heap before it does anything.
//! One test: the runtime and the bindings are the process's.

mod common;

use hao_godot::{Node, SceneTree};
use hao_runtime::{
    Error, HandleCallArgument, HandleCallResultKind, ObjectHandle, Runtime, SharedObjectHandle,
};

fn set_main_loop(runtime: &Runtime, main_loop: &ObjectHandle) {
    let arguments = [HandleCallArgument::Handle(main_loop)];
    common::probe(
        runtime,
        "SetMainLoop",
        &arguments,
        HandleCallResultKind::Nothing,
    );
}

fn is_disposed<T: std::fmt::Debug>(result: hao_runtime::Result<T>) {
    match result {
        Err(Error::Managed { type_name, .. }) => assert_eq!(type_name, common::DISPOSED),
        other => panic!("a freed object answered {other:?}"),
    }
}

#[test]
fn a_tree_is_walked_while_its_objects_move() {
    assert!(
        matches!(SceneTree::current(), Err(Error::NotFound(_))),
        "no runtime yet"
    );
    let Some(runtime) = common::start() else {
        return;
    };
    assert!(matches!(SceneTree::current(), Err(Error::NotFound(_))));
    let class_name = runtime.new_string_handle("MainLoop").unwrap();
    let arguments = [HandleCallArgument::Handle(&class_name)];
    set_main_loop(&runtime, &common::make(&runtime, "MakeObject", &arguments));
    assert!(
        matches!(SceneTree::current(), Err(Error::NotFound(_))),
        "a main loop that is no scene tree"
    );

    let made = common::make(&runtime, "MakeTree", &[]);
    let address = made.target_address().unwrap();
    set_main_loop(&runtime, &made);
    let tree = SceneTree::current().unwrap();
    assert!(tree.handle().is_same_object(&made).unwrap());
    let root = tree.root().unwrap();
    assert_eq!(root.name().unwrap(), "root");
    assert_ne!(
        made.target_address().unwrap(),
        address,
        "the collections moved nothing: this test shows nothing"
    );
    assert!(root.parent().unwrap().is_none());
    assert_eq!(root.child_count().unwrap(), 2);
    let names = |nodes: Vec<Node>| -> Vec<String> {
        nodes.iter().map(|node| node.name().unwrap()).collect()
    };
    assert_eq!(names(root.children().unwrap()), ["Main", "Other"]);
    assert!(root.child(2).unwrap().is_none());

    let scene = tree.current_scene().unwrap().unwrap();
    let main = root.child(0).unwrap().unwrap();
    assert!(scene.handle().is_same_object(main.handle()).unwrap());
    let parent = main.parent().unwrap().unwrap();
    assert!(parent.handle().is_same_object(root.handle()).unwrap());
    assert!(main.children().unwrap().is_empty());

    // Clones share the handle, and the last one goes on any thread.
    let elsewhere = main.clone();
    drop(main);
    std::thread::spawn(move || assert_eq!(elsewhere.name().unwrap(), "Main"))
        .join()
        .unwrap();

    // The engine freed it; the C# object is still held here.
    let freed = [HandleCallArgument::Handle(scene.handle())];
    common::probe(&runtime, "Free", &freed, HandleCallResultKind::Nothing);
    is_disposed(scene.name());
    is_disposed(scene.parent());
    is_disposed(scene.child_count());
    is_disposed(scene.child(0));
    is_disposed(scene.children());
    assert_eq!(root.name().unwrap(), "root", "the others go on");

    // SAFETY: a null handle.
    let null: SharedObjectHandle = unsafe { ObjectHandle::from_raw(&runtime, 0) }.into();
    // SAFETY: null is allowed.
    let nothing = unsafe { Node::from_handle(null) };
    assert!(nothing.name().is_err());
    assert!(nothing.children().is_err());
}
