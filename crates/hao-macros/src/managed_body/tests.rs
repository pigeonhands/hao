//! Token-level tests for the `managed_body!` lowering: they parse a body and
//! assert the opcodes / constant loads the expansion emits. End-to-end IL
//! round-trips live in `hao`'s test suite, since the expansion references
//! `::hao::` paths this crate cannot depend on.

use quote::quote;

use super::model::ManagedBody;

/// Expand a `managed_body!` token body and return the generated Rust source with
/// whitespace stripped, so opcode paths match as `OpCode::Add`, `Const::R8` etc.
fn expand_str(body: proc_macro2::TokenStream) -> String {
    let mb: ManagedBody = syn::parse2(body).expect("parse managed_body");
    super::codegen::expand(&mb)
        .to_string()
        .replace([' ', '\n'], "")
}

#[test]
fn float_binops_use_float_loads_and_arith_opcodes() {
    let s = expand_str(quote! {
        params(a: f64, b: f64),
        result: f64,
        body {
            let sum: f64 = a + b;
            let scaled: f64 = sum * 2.5;
            let diff: f64 = scaled - 1.5;
            let q: f64 = diff / b;
            return q;
        }
    });
    assert!(s.contains("OpCode::Add"), "float + → Add: {s}");
    assert!(s.contains("OpCode::Mul"), "float * → Mul");
    assert!(s.contains("OpCode::Sub"), "float - → Sub");
    assert!(s.contains("OpCode::Div"), "float / → Div");
    // Float literal operands load as r8 constants.
    assert!(s.contains("Const::R8"), "float literal → ldc.r8: {s}");
}

#[test]
fn f32_bare_const_narrows_to_r4() {
    let s = expand_str(quote! {
        params(),
        result: f32,
        body {
            let x: f32 = 1.5;
            return x;
        }
    });
    assert!(s.contains("Const::R4"), "f32 const → ldc.r4: {s}");
}

#[test]
fn f64_bare_const_is_r8() {
    let s = expand_str(quote! {
        params(),
        result: f64,
        body {
            let x: f64 = 3.25;
            return x;
        }
    });
    assert!(s.contains("Const::R8"), "f64 const → ldc.r8: {s}");
}

#[test]
fn float_compound_assign() {
    let s = expand_str(quote! {
        params(a: f64),
        result: f64,
        body {
            a += 0.5;
            return a;
        }
    });
    assert!(
        s.contains("OpCode::Add") && s.contains("Const::R8"),
        "f64 += literal → Add on an r8 load: {s}"
    );
}

#[test]
fn single_leaf_if_still_uses_if_then() {
    let s = expand_str(quote! {
        params(a: i32, b: i32),
        result: i32 = 0,
        body { if a < b { result = a; } }
    });
    assert!(s.contains("if_then"), "a bare leaf if keeps if_then: {s}");
}

#[test]
fn and_condition_short_circuits_with_two_brfalse() {
    let s = expand_str(quote! {
        params(a: i32, b: i32, c: i32, d: i32),
        result: i32 = 0,
        body { if a < b && c < d { result = a; } }
    });
    // Each conjunct jumps to the else/skip label when false; no if_then wrapper.
    let brfalse = s.matches("Brfalse").count();
    assert!(
        brfalse >= 2,
        "a && b → two Brfalse exits, got {brfalse}: {s}"
    );
    assert!(
        !s.contains("if_then"),
        "a composed if does not use if_then: {s}"
    );
}

#[test]
fn or_condition_short_circuits_with_brtrue() {
    let s = expand_str(quote! {
        params(a: i32, b: i32, c: i32, d: i32),
        result: i32 = 0,
        body { if a < b || c < d { result = a; } }
    });
    assert!(
        s.contains("Brtrue"),
        "a || b short-circuits the first with Brtrue: {s}"
    );
    assert!(
        s.contains("Brfalse"),
        "and falls through to a Brfalse on the last operand: {s}"
    );
}

#[test]
fn composed_while_condition() {
    let s = expand_str(quote! {
        params(a: i32, b: i32, c: i32),
        result: i32 = 0,
        body { while a < b && a < c { a += 1; } }
    });
    assert!(
        s.matches("Brfalse").count() >= 2,
        "a composed while test short-circuits to the loop exit: {s}"
    );
}

#[test]
fn negated_leaf_keeps_brtrue_skip() {
    let s = expand_str(quote! {
        params(n: i32),
        result: i32 = 0,
        body { if !n { n = 3; } result = n; }
    });
    assert!(s.contains("Brtrue"), "if !leaf uses the brtrue skip: {s}");
    assert!(
        !s.contains("Brfalse"),
        "a negated leaf must not emit Brfalse: {s}"
    );
}

#[test]
fn null_literal_lowers_to_ldnull_everywhere() {
    // As a bare `let` source, an assignment, a result source and a call arg.
    let s = expand_str(quote! {
        methods { sink: static &m },
        params(o: object),
        result: object,
        body {
            let a: object = null;
            o = null;
            sink(null);
            return null;
        }
    });
    // One ldnull per use site (let, assign, arg, return source).
    assert!(
        s.matches("ldnull").count() >= 4,
        "each null use lowers to ldnull: {s}"
    );
}

#[test]
fn field_addr_lowers_to_ldflda() {
    let s = expand_str(quote! {
        module: m,
        params(o: bind(T)),
        result: i32 = 0,
        body {
            let p: &i32 = &o.Value;
            return;
        }
    });
    assert!(s.contains("ldflda"), "&obj.Field lowers to ldflda: {s}");
    assert!(
        !s.contains(".ldfld("),
        "it must not emit a plain ldfld: {s}"
    );
}

#[test]
fn static_field_read_write_lower_to_ldsfld_stsfld() {
    let s = expand_str(quote! {
        module: m,
        types { Holder: class(holder_ty) },
        params(v: i32),
        result: i32 = 0,
        body {
            let cur: i32 = Holder::Count;   // ldsfld
            Holder::Count = v;              // stsfld
            Holder::Count = cur + v;        // stsfld of a binop
            return;
        }
    });
    assert!(s.contains("ldsfld"), "Type::Field read → ldsfld: {s}");
    assert!(
        s.matches("stsfld").count() >= 2,
        "Type::Field = v and = a+b → two stsfld: {s}"
    );
    // The field token is resolved once in the fallible preamble.
    assert!(
        s.contains("find_field"),
        "the static field token is resolved against the module: {s}"
    );
}

#[test]
fn mixed_and_or_precedence_parses() {
    // `a < z || b < z && c < z` parses as `a < z || (b < z && c < z)`.
    let s = expand_str(quote! {
        params(a: i32, b: i32, c: i32, z: i32),
        result: i32 = 0,
        body { if a < z || b < z && c < z { result = a; } }
    });
    assert!(
        s.contains("Brtrue") && s.contains("Brfalse"),
        "mixed &&/|| lowers to a short-circuit chain: {s}"
    );
}
