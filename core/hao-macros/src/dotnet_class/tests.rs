//! Which source an error points at.

use super::{expand, DotnetClass};

#[test]
fn a_pinvoke_constructor_points_at_pinvoke() {
    let class = syn::parse_str::<DotnetClass>(
        r#"&mut module => class "App".Native { ctor() = pinvoke("lib", "entry"); }"#,
    );
    let error = class
        .and_then(|class| expand(&class))
        .expect_err("a constructor cannot be extern");
    assert_eq!(error.span().source_text().as_deref(), Some("pinvoke"));
}
