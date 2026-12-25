//! Token-level tests for the `managed_body!` lowering: they parse a body and
//! assert the opcodes / constant loads the expansion emits. End-to-end IL
//! round-trips live in `hao`'s test suite, since the expansion references
//! `::hao::` paths this crate cannot depend on.

use quote::quote;

use super::model::{IlEmit, ManagedBody};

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
    // `v` is `object` in one case and a value type in another; the store in the
    // `object` case must NOT be auto-boxed (it would need a module, and the
    // boxing would be wrong). Each case sees its own `v`.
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
        "the object-typed `v` store must not box: {s}"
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

#[test]
fn autobox_uses_the_type_in_scope() {
    // The same name is `object` in one case and `i64` in the other: only the
    // `i64` store boxes, with the `Int64` token.
    let s = expand_str(quote! {
        module: m,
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
                    args[1] = v;
                }
                default { }
            }
            return;
        }
    });
    assert_eq!(
        s.matches("box_").count(),
        1,
        "only the i64 store boxes: {s}"
    );
    assert!(s.contains("SystemType::Int64"), "boxed as Int64: {s}");
}

#[test]
fn receiver_dispatch_follows_every_let_form_and_scope() {
    // `a` is declared by a cast in one branch (an `Asm` group receiver) and as a
    // plain object in the other; a static-field read declares `b` as `Asm`.
    let grouped = super::codegen::group_method_ident("Asm", "GetName").to_string();
    let s = expand_str(quote! {
        module: m,
        import { class AsmPath::Asm { virtual AsmMethod::GetName } }
        types { Holder: class(holder_ty) },
        params(o: object, flag: bool),
        result: (),
        body {
            if flag {
                let a: Asm = o as! Asm;
                let n: string = a.GetName();
            } else {
                let a: object = raw |e| { e.ldnull(); };
                let n: string = a.GetName();
            }
            let b: Asm = Holder::Current;
            let m: string = b.GetName();
            return;
        }
    });
    assert_eq!(
        s.matches(&format!("{grouped}.emit_call")).count(),
        2,
        "the cast and static-field locals dispatch through the group: {s}"
    );
    assert_eq!(
        s.matches("GetName.emit_call").count() - 2,
        1,
        "the object-typed `a` calls the flat `GetName`: {s}"
    );
}

#[test]
fn generated_names_do_not_collide() {
    // `A_B::C` and `A::B_C` would both be `__sfield_A_B_C` without
    // length-prefixed parts.
    let s = expand_str(quote! {
        module: m,
        types { A_B: class(t1), A: class(t2) },
        params(),
        result: i32 = 0,
        body {
            let x: i32 = A_B::C;
            let y: i32 = A::B_C;
            return;
        }
    });
    assert!(s.contains("__sfield_3A_B_1C"), "{s}");
    assert!(s.contains("__sfield_1A_3B_C"), "{s}");
}

#[test]
fn literals_take_the_operand_width() {
    let s = expand_str(quote! {
        params(a: i64, f: f32, u: u32),
        result: (),
        body {
            let b: i64 = a + 1;
            a += 2;
            a = 3;
            let g: f32 = f * 2;
            let big: u32 = 4294967295;
            let q: u32 = u / 3;
            let lt: bool = u < big;
            return;
        }
    });
    assert_eq!(s.matches("ldc_i8").count(), 3, "i64 literals → ldc.i8: {s}");
    assert!(s.contains("Const::R4(2asf32)"), "f32 literal → ldc.r4: {s}");
    assert!(
        s.contains("(4294967295asu32)asi32"),
        "large uint literal: {s}"
    );
    assert!(
        s.contains("Div_Un") && s.contains("Clt_Un"),
        "unsigned ops: {s}"
    );
}

#[test]
fn this_shifts_params_to_argument_one() {
    let s = expand_str(quote! {
        module: m,
        this: object,
        params(a: i32, b: i32),
        result: i32 = 0,
        body {
            let o: object = boxed_params();
            result = b;
        }
    });
    assert!(
        s.contains("ManagedLocal::argument(__e,0,"),
        "this from argument 0: {s}"
    );
    assert!(
        s.contains("ManagedLocal::argument(__e,1u16,")
            && s.contains("ManagedLocal::argument(__e,2u16,"),
        "params bound to argument 1 on: {s}"
    );
    assert!(
        s.contains("ldarg(1u16)") && s.contains("ldarg(2u16)"),
        "boxed params read from argument 1 on: {s}"
    );
    assert!(!s.contains("ldarg(0u16)"), "no param reads argument 0: {s}");
}

#[test]
fn catch_without_exception_is_an_error() {
    let s = expand_str(quote! {
        params(),
        result: i32 = 0,
        body { return; },
        catch |e| { e.pop(); }
    });
    assert!(
        s.contains("compile_error") && s.contains("exception"),
        "a catch with nothing to catch is rejected: {s}"
    );
}

#[test]
fn malformed_strum_serialize_is_reported() {
    let input: syn::DeriveInput = syn::parse_quote! {
        #[registry(namespace = "Ns", assembly = "Lib")]
        enum Broken {
            #[strum(serialize = 5)]
            Thing,
        }
    };
    let s = crate::registry::expand_type_registry(&input).to_string();
    assert!(s.contains("compile_error"), "{s}");
}

/// The lowered body of `body`, up to the epilogue, for comparing two spellings.
fn lowered(body: proc_macro2::TokenStream) -> String {
    expand_str(quote! {
        module: m,
        types { T: class(t) },
        params(o: bind(P), p: bind(P), xs: [i32], objs: [object], i: i32, n: i64, x: f64),
        result: i64,
        body { #body }
    })
}

#[test]
fn every_target_takes_every_right_hand_side() {
    for target in [
        quote!(let v: i32 =),
        quote!(i =),
        quote!(o.F =),
        quote!(T::F =),
        quote!(xs[i] =),
        quote!(result =),
        quote!(_ =),
        quote!(return),
    ] {
        for rhs in [
            quote!(i),
            quote!(7),
            quote!(const N),
            quote!(null),
            quote!(i + 1),
            quote!(1 + i),
            quote!(xs[i]),
            quote!(p.G),
            quote!(&p.G),
            quote!(xs.Length),
            quote!(T::G),
            quote!(g(i)),
            quote!(o.g(i)),
            quote!("text"),
            quote!(str TEXT),
            quote!(box i),
            quote!(o as i32),
            quote!(o as! T),
            quote!(typeof(T)),
            quote!(boxed_params()),
            quote!(
                raw | e | {
                    e.dup();
                }
            ),
        ] {
            let s = lowered(quote!(#target #rhs;));
            assert!(!s.contains("compile_error"), "{target} {rhs}: {s}");
        }
    }
}

#[test]
fn a_statement_reading_and_writing_a_field_names_two_tokens() {
    let s = lowered(quote!(o.F = p.G;));
    assert!(
        s.contains("ldfld(__field_0_1.clone())") && s.contains("stfld(__field_0.clone())"),
        "{s}"
    );
}

#[test]
fn literal_results_load_at_the_result_type() {
    let s = lowered(quote!(return 5000000000;));
    assert!(s.contains("ldc_i8(5000000000)"), "{s}");
    assert!(!s.contains("Conv_I8"), "already an int64: {s}");
    // A narrower operation is widened to the result type.
    assert!(lowered(quote!(return i + 1;)).contains("Conv_I8"));
}

#[test]
fn values_of_known_type_are_boxed_into_object_arrays() {
    for rhs in [
        quote!(i),
        quote!(i + 1),
        quote!(xs[0]),
        quote!(xs.Length),
        quote!(o as i32),
    ] {
        let s = lowered(quote!(objs[0] = #rhs;));
        assert!(s.contains("box_(__tt_"), "{rhs}: {s}");
    }
    assert!(!lowered(quote!(objs[0] = "text";)).contains("box_("));
}

/// `new`, `str`, `raw`, `len` and `array` stay usable as names outside a `let`.
#[test]
fn form_names_are_still_valid_names_in_assignments() {
    let s = expand_str(quote! {
        params(new: i32, str: i32, raw: i32),
        result: i32 = 0,
        body {
            new = str;
            str = raw | new;
            new = str + 1;
            new = len(raw);
            new = array(raw);
            return new;
        }
    });
    assert!(!s.contains("compile_error"), "{s}");
    assert!(s.contains("len.emit_call") && s.contains("array.emit_call"));
}

#[test]
fn only_a_call_stands_alone() {
    for stmt in [quote!(i;), quote!(i + 1;), quote!(o.F;), quote!(xs[0];)] {
        let body = quote! { params(o: object, i: i32, xs: [i32]), result: (), body { #stmt } };
        assert!(syn::parse2::<ManagedBody>(body).is_err(), "{stmt}");
    }
}

#[test]
fn try_blocks_leave_and_register_their_handlers() {
    let s = expand_str(quote! {
        types { Failure: class(failure) },
        params(n: i32),
        result: i32,
        body {
            loop {
                try {
                    if n == 0 { break; }
                    return n;
                } catch (Failure) |caught| {
                    throw caught;
                } finally {
                    n -= 1;
                }
            }
            return 0;
        }
    });
    assert!(s.contains("try_finally"), "finally wraps the region: {s}");
    assert!(s.contains("exception_handler"), "catch clause: {s}");
    assert!(
        s.contains("__e.branch(::hao::dotnet::il::OpCode::Leave,__break)"),
        "break leaves the try: {s}"
    );
    assert!(
        s.contains("__e.branch(::hao::dotnet::il::OpCode::Leave,__done)"),
        "return leaves the try: {s}"
    );
    assert!(
        s.contains("__e.branch(::hao::dotnet::il::OpCode::Br,__done)"),
        "return outside the try branches: {s}"
    );
    assert!(s.contains("caught.load(__e);__e.throw()"), "throw: {s}");
}

#[test]
fn misplaced_jumps_and_rethrows_are_errors() {
    let in_finally = expand_str(quote! {
        params(),
        result: i32,
        body {
            loop {
                try { return 1; } finally { break; }
            }
        }
    });
    assert!(
        in_finally.contains("`break;`cannotleavea`finally`or`fault`block"),
        "{in_finally}"
    );
    let returning = expand_str(quote! {
        params(),
        result: i32,
        body {
            try { return 1; } fault { return 2; }
        }
    });
    assert!(
        returning.contains("`return`cannotleavea`finally`or`fault`block"),
        "{returning}"
    );
    let outside = expand_str(quote! {
        params(),
        result: (),
        body { break; throw; }
    });
    assert!(
        outside.contains("`break;`isonlyvalidinsidealoop"),
        "{outside}"
    );
    assert!(
        outside.contains("`throw;`isonlyvalidinsidea`catch`block"),
        "{outside}"
    );
}

#[test]
fn a_try_needs_a_handler() {
    let parsed = syn::parse2::<ManagedBody>(quote! {
        params(),
        result: (),
        body { try { return; } }
    });
    let message = parsed.err().expect("a bare `try` is rejected").to_string();
    assert!(
        message.contains("needs a `catch`, `finally` or `fault`"),
        "{message}"
    );
}

#[test]
fn comparisons_take_literal_operands_at_the_local_width() {
    let s = expand_str(quote! {
        params(wide: i64, small: u32),
        result: i32,
        body {
            if wide < 5 { return 1; }
            if 7 >= small { return 2; }
            wide /= 3;
            small >>= 2;
            return 0;
        }
    });
    assert!(s.contains("ldc_i8(5)"), "literal beside an i64: {s}");
    assert!(s.contains("Clt_Un"), "unsigned >= compares unsigned: {s}");
    assert!(s.contains("OpCode::Div") && s.contains("Shr_Un"), "{s}");
}

/// Expand an `il_emit!` token body, whitespace stripped. The `emitter:` clause
/// is prepended so tests give only the sections that differ.
fn expand_il_emit_str(sections: proc_macro2::TokenStream) -> String {
    let full = quote! { emitter: __target, #sections };
    let ie: IlEmit = syn::parse2(full).expect("parse il_emit");
    super::codegen::expand_il_emit(&ie)
        .to_string()
        .replace([' ', '\n'], "")
}

#[test]
fn il_emit_without_a_return_emits_no_ret() {
    // A plain fragment falls through: no `__done`/`ret` epilogue, and the
    // emitter it targets is the one named in `emitter:`.
    let s = expand_il_emit_str(quote! {
        params(a: i32),
        body { a = a + a; },
    });
    assert!(s.contains("=__target"), "emits into the given emitter: {s}");
    assert!(
        !s.contains(".ret()"),
        "no automatic ret without a return: {s}"
    );
    assert!(!s.contains("Emitter::build"), "no fresh body is built: {s}");
}

#[test]
fn il_emit_with_a_return_emits_the_leave_epilogue() {
    let s = expand_il_emit_str(quote! {
        params(n: i32),
        result: i32,
        body { if n < 0 { return 0; } },
    });
    // The epilogue: fall-through branches past the `ret`, a `return` jumps to it.
    assert!(s.contains("__done"), "a return target is marked: {s}");
    assert!(
        s.contains(".ret()"),
        "the return loads the result and rets: {s}"
    );
}

#[test]
fn il_emit_returning_a_value_without_a_result_type_is_rejected() {
    let s = expand_il_emit_str(quote! {
        params(n: i32),
        body { if n < 0 { return 0; } },
    });
    assert!(s.contains("compile_error"), "void result + `return v`: {s}");
    assert!(s.contains("resulttypeis`()`"), "names the cause: {s}");
}

#[test]
fn il_emit_rejects_the_exception_clause() {
    let s = expand_il_emit_str(quote! {
        exception: some_type,
        params(),
        body { return; },
    });
    assert!(s.contains("compile_error"), "exception: is rejected: {s}");
    assert!(
        s.contains("trystatement") || s.contains("try{"),
        "points at try: {s}"
    );
}

#[test]
fn il_emit_import_without_a_module_is_rejected() {
    let s = expand_il_emit_str(quote! {
        import { class SystemType::Console { ConsoleMethod::WriteLineStr } }
        params(),
        body { Console.WriteLineStr("hi"); },
    });
    assert!(s.contains("compile_error"), "import needs a module: {s}");
    assert!(s.contains("module:<expr>"), "names the fix: {s}");
}

#[test]
fn il_emit_with_a_module_is_fallible() {
    let s = expand_il_emit_str(quote! {
        module: &mut module,
        import { class SystemType::Console { ConsoleMethod::WriteLineStr } }
        params(),
        body { Console.WriteLineStr("hi"); },
    });
    assert!(
        s.contains("Result<()>"),
        "module form returns Result<()>: {s}"
    );
    assert!(!s.contains("compile_error"), "resolves cleanly: {s}");
}

#[test]
fn a_pointer_local_is_read_and_written_through() {
    let s = expand_str(quote! {
        params(p: *i64, r: &object, o: object),
        result: i64,
        body {
            *p = 5;
            *r = o;
            return *p;
        }
    });
    assert!(!s.contains("compile_error"), "{s}");
    assert_eq!(s.matches("store_indirect").count(), 2, "{s}");
    assert_eq!(s.matches("load_indirect").count(), 1, "{s}");
    assert!(
        s.contains("ldc_i8"),
        "the literal takes the pointee's width: {s}"
    );
}

#[test]
fn only_a_pointer_is_dereferenced() {
    for body in [
        quote! { params(n: i32), result: i32, body { return *n; } },
        quote! { params(n: i32), result: (), body { *n = 1; } },
    ] {
        let s = expand_str(body);
        assert!(s.contains("compile_error") && s.contains("`*n`"), "{s}");
    }
}

#[test]
fn a_cast_between_numbers_converts() {
    for (from, to, opcode) in [
        ("i32", "i64", "Conv_I8"),
        ("u32", "i64", "Conv_U8"),
        ("i32", "u64", "Conv_I8"),
        ("i64", "i32", "Conv_I4"),
        ("i64", "u8", "Conv_U1"),
        ("i32", "f64", "Conv_R8"),
        ("f64", "u32", "Conv_U4"),
    ] {
        let (from, to) = (quote::format_ident!("{from}"), quote::format_ident!("{to}"));
        // No `module:`: a conversion names no type token.
        let s = expand_str(quote! {
            params(x: #from),
            result: (),
            body { let y: #to = x as #to; _ = y; }
        });
        assert!(!s.contains("compile_error"), "{from} as {to}: {s}");
        assert!(!s.contains("unbox_any"), "{from} as {to}: {s}");
        assert!(s.contains(opcode), "{from} as {to}: {s}");
    }
    let s = expand_str(quote! {
        params(x: i32),
        result: (),
        body { let y: bool = x as bool; _ = y; }
    });
    assert!(s.contains("compile_error"), "{s}");
}
