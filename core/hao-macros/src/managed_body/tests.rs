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
fn array_box_cast_forms_lower_to_expected_opcodes() {
    let s = expand_str(quote! {
        module: m,
        types { Foo: class(foo_ty) },
        methods { take: static &t },
        params(o: object, n: i32),
        result: i32 = 0,
        body {
            let a: [object] = array(n);   // newarr
            a[0] = n;                     // auto-box an int into object[]
            take(box n);                  // box a value-type argument
            let i: i32 = o as i32;        // unbox.any
            let f: Foo = o as! Foo;       // castclass
            if o is i32 { result = i; }   // isinst
            return;
        }
    });
    assert!(s.contains("newarr"), "array(n) → newarr: {s}");
    assert!(
        s.matches("box_").count() >= 2,
        "a boxed arg and the object-array auto-box both emit box: {s}"
    );
    assert!(s.contains("unbox_any"), "x as T → unbox.any: {s}");
    assert!(s.contains("castclass"), "x as! T → castclass: {s}");
    assert!(s.contains("isinst"), "x is T → isinst: {s}");
    // Primitive tokens resolve via the module's corlib, named ones via the
    // bound TypeSig — both in the fallible preamble.
    assert!(
        s.contains("corlib_type") && s.contains("type_def_or_ref"),
        "type tokens are resolved in the preamble: {s}"
    );
}

#[test]
fn typeof_and_init_array_lower_to_ldtoken_and_calls() {
    let s = expand_str(quote! {
        module: m,
        types { Holder: class(h) },
        methods { take: static &t },
        params(buf: [u8]),
        result: (),
        body {
            let ty: object = typeof(i32);   // ldtoken + GetTypeFromHandle
            take(typeof(string));           // typeof as an argument
            init_array(buf, Holder::Data);  // ldtoken field + InitializeArray
        }
    });
    assert!(
        s.matches("ldtoken").count() >= 3,
        "two typeofs and one init_array emit ldtoken: {s}"
    );
    assert!(
        s.contains("GetTypeFromHandle") && s.contains("__gettypefromhandle"),
        "typeof imports and calls Type.GetTypeFromHandle: {s}"
    );
    assert!(
        s.contains("InitializeArray") && s.contains("__init_array"),
        "init_array imports and calls RuntimeHelpers.InitializeArray: {s}"
    );
}

#[test]
fn boxed_params_builds_object_array_of_boxed_args() {
    let s = expand_str(quote! {
        module: m,
        params(a: i32, b: object, c: i64),
        result: (),
        body {
            let args: [object] = boxed_params();
            return;
        }
    });
    assert!(
        s.contains("newarr"),
        "boxed_params allocates an object[]: {s}"
    );
    assert_eq!(
        s.matches("box_").count(),
        2,
        "the two value-type params are boxed, the object param is not: {s}"
    );
    assert_eq!(
        s.matches("stelem_ref").count(),
        3,
        "one stelem.ref per param: {s}"
    );
    assert!(
        s.matches("dup").count() >= 3,
        "a dup before each element store: {s}"
    );
}

#[test]
fn shadowed_name_with_conflicting_types_is_not_autoboxed() {
    // `v` is `object` in one case and a value type in another; the object store
    // into the `[object]` array must NOT be auto-boxed (it would need a module,
    // and the boxing would be wrong). Ambiguous names fall back to `stelem.ref`.
    let s = expand_str(quote! {
        params(args: [object]),
        result: (),
        body {
            switch (0) {
                case {
                    let v: object = raw |e| { e.ldnull(); };
                    args[0] = v;
                }
                case {
                    let v: i64 = 7;
                }
                default { }
            }
            return;
        }
    });
    assert!(
        !s.contains("box_"),
        "an ambiguous (object/i64) `v` store must not box: {s}"
    );
    assert!(
        s.contains("store_elem"),
        "the store still lowers to a stelem: {s}"
    );
}

#[test]
fn box_of_reference_local_loads_without_boxing() {
    // A `box` of an already-reference local (object) is a plain load, not a `box`.
    let s = expand_str(quote! {
        module: m,
        methods { take: static &t },
        params(o: object),
        result: (),
        body {
            take(box o);
        }
    });
    assert!(
        !s.contains("box_"),
        "boxing a reference local is a no-op: {s}"
    );
}

#[test]
fn const_expr_static_field_write_lowers_to_ldc_i4_stsfld() {
    // `Type::Field = const <expr>;` evaluates the Rust expression at expansion
    // time and stores it with `ldc.i4; stsfld` (the `const` operand reaching the
    // same `ldc.i4(<expr>)` lowering as a `const` call argument).
    let s = expand_str(quote! {
        module: m,
        types { Holder: class(holder_ty) },
        params(),
        result: (),
        body {
            Holder::Count = const key;
        }
    });
    assert!(
        s.contains("ldc_i4(key)"),
        "const <expr> RHS pushes the Rust expression via ldc.i4: {s}"
    );
    assert!(
        s.contains("stsfld"),
        "the const value is stored into the static field: {s}"
    );
    // The field token is still resolved once against the module.
    assert!(
        s.contains("find_field"),
        "the static field token is resolved against the module: {s}"
    );
}

#[test]
fn const_expr_array_count_lowers_to_ldc_i4_newarr() {
    // `let a: [T] = array(const <expr>);` pushes the compile-time count with
    // `ldc.i4` and allocates with `newarr`, resolving the element token as usual.
    let s = expand_str(quote! {
        module: m,
        params(),
        result: (),
        body {
            let a: [u8] = array(const blob_len);
            return;
        }
    });
    assert!(
        s.contains("ldc_i4(blob_len)"),
        "const <expr> count pushes the Rust expression via ldc.i4: {s}"
    );
    assert!(
        s.contains("newarr"),
        "array(const n) allocates with newarr: {s}"
    );
    // The byte element token still resolves from the module's corlib.
    assert!(
        s.contains("corlib_type"),
        "the [u8] element token resolves against the module: {s}"
    );
}

#[test]
fn const_expr_array_index_lowers_to_ldc_i4_ldelem() {
    // `arr[const <expr>]` pushes the compile-time index with `ldc.i4` before the
    // element load, mirroring the `const` array-count source. This lets a site
    // index with a macro-expansion-time Rust value instead of a `raw` block.
    let s = expand_str(quote! {
        module: m,
        params(xs: [object]),
        result: object,
        body {
            let v: object = xs[const idx];
            return v;
        }
    });
    assert!(
        s.contains("ldc_i4(idx)"),
        "const <expr> index pushes the Rust expression via ldc.i4: {s}"
    );
    assert!(
        s.contains("load_elem"),
        "indexed load emits an element load: {s}"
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
