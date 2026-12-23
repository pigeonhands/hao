//! Which source each error points at.

use super::codegen::imports_decl;
use super::parse::CallChain;

/// The source text a rejected invocation's error points at.
fn error_source(invocation: &str) -> String {
    let error = match syn::parse_str::<CallChain>(invocation) {
        Ok(chain) => imports_decl(&chain).expect_err("a rejected import"),
        Err(error) => error,
    };
    error.span().source_text().expect("a source location")
}

#[test]
fn a_missing_import_source_points_at_what_stands_in_its_place() {
    assert_eq!(
        error_source("methods { f: ptr }, errors {}, chain {}"),
        "methods"
    );
}

#[test]
fn imports_next_to_a_module_points_at_imports() {
    assert_eq!(
        error_source("module: m, imports: &i, errors {}, chain {}"),
        "imports"
    );
}

#[test]
fn import_overrides_without_a_module_point_at_import() {
    assert_eq!(
        error_source("import { type exception = E; } imports: &i, errors {}, chain {}"),
        "import"
    );
}

#[test]
fn an_incomplete_import_points_at_import() {
    assert_eq!(
        error_source("module: m, import { type exception = E; }, errors {}, chain {}"),
        "import"
    );
}
