//! The `hao::testing` helpers run a written module under `dotnet`.

use hao::prelude::{well_known::ConsoleMethod, *};
use hao::testing::{dotnet_available, run_under_dotnet};

fn hello(text: &str) -> Vec<u8> {
    let mut module = Module::new("Hello", ModuleKind::Console, TargetRuntime::NetCore(9));
    let write_line = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let program = module.add_static_class("Hello", "Program").unwrap();
    let text = text.to_owned();
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr(text).call(write_line).ret();
            }),
        ),
    );
    module.entry_point = Some(main);
    module.write().unwrap()
}

#[test]
fn runs_a_written_module_and_captures_its_output() {
    if !dotnet_available() {
        eprintln!("skipping: dotnet not installed");
        return;
    }
    // Two runs of one name don't share a directory.
    let first = run_under_dotnet(&hello("first"), "Hello").unwrap();
    let second = run_under_dotnet(&hello("second"), "Hello").unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&first.stdout), "first\n");
    assert_eq!(String::from_utf8_lossy(&second.stdout), "second\n");
}

#[test]
fn a_bad_image_fails_rather_than_erroring() {
    if !dotnet_available() {
        eprintln!("skipping: dotnet not installed");
        return;
    }
    let output = run_under_dotnet(b"not an assembly", "Broken").unwrap();
    assert!(!output.status.success());
}
