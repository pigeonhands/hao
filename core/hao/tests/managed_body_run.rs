//! `managed_body!` / `dotnet_class!` semantics proven by execution: each test
//! builds a console module whose `Main` (an inline `managed {}` body) computes a
//! small exit code, then runs it under `dotnet` (skipped when the runtime is
//! absent). Covers the forms whose IL depends on operand types — instance
//! parameters and `this`, typed literals, unsigned arithmetic and comparisons,
//! `for` element loads, result conversions — plus constructor selection.

use hao::dotnet::bind::DotnetObject;
use hao::dotnet::il::{MemberToken, OpCode};
use hao::prelude::*;
use hao::testing::run_under_dotnet;

/// Make `main` the entry point, write the module, and run it under `dotnet`,
/// returning the process exit code (`None` when `dotnet` is not installed).
fn run(mut module: Module, main: &MemberToken, name: &str) -> Option<i32> {
    let MemberToken::Method(main) = main else {
        panic!("Main is not a method definition");
    };
    module.entry_point = Some(main.clone());
    let bytes = module.write().expect("write module");
    // The written image must parse back before it is run.
    Module::from_bytes(&bytes).expect("reload written module");
    let Ok(output) = run_under_dotnet(&bytes, name) else {
        eprintln!("skipping run: dotnet not installed");
        return None;
    };
    assert!(
        output.stderr.is_empty(),
        "{name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.status.code()
}

fn console(name: &str) -> Module {
    Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9))
}

/// Instance methods and constructors with `managed {}` bodies read their
/// parameters from `ldarg 1..` (arg 0 is `this`), and `this` names the receiver
/// for field access and calls.
#[test]
fn instance_bodies_load_params_after_this() {
    let mut module = console("InstanceArgs");
    let counter = hao::dotnet_class! { &mut module =>
        class "App".Counter {
            field total: i32;
            ctor(start: i32) = managed {
                body { this.total = start; },
            };
            fn Add(self, a: i32, b: i32) -> i32 = managed {
                body {
                    let sum: i32 = a + b;
                    let before: i32 = this.total;
                    let after: i32 = before + sum;
                    this.total = after;
                    return after;
                },
            };
            fn Twice(self, a: i32) -> i32 = managed {
                methods { add: virtual Add },
                body {
                    let r: i32 = this.add(a, a);
                    return r;
                },
            };
        }
    }
    .unwrap();
    let ctor = counter.get().find_method(".ctor").unwrap();
    let add = counter.Add.clone();
    let twice = counter.Twice.clone();

    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                methods { make: ctor ctor, add: virtual add, twice: virtual twice },
                body {
                    let c: object = make(const 10);
                    let first: i32 = c.add(const 3, const 4);
                    let second: i32 = c.twice(const 5);
                    return second;
                },
            };
        }
    }
    .unwrap();
    // 10 + (3 + 4) = 17, then + (5 + 5) = 27.
    if let Some(code) = run(module, &program.Main, "InstanceArgs") {
        assert_eq!(code, 27);
    }
}

/// `for x in arr` loads each element with the array's own `ldelem` (not
/// `ldelem.ref`), so an `[i32]` and an `[f64]` iterate their values.
#[test]
fn for_loop_uses_element_load() {
    let mut module = console("ForElem");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let xs: [i32] = array(3);
                    xs[0] = 5;
                    xs[1] = 6;
                    xs[2] = 7;
                    let acc: i32 = 0;
                    for x: i32 in xs {
                        acc += x;
                    }
                    let ds: [f64] = array(2);
                    ds[0] = 1.5;
                    ds[1] = 2.5;
                    let dsum: f64 = 0.0;
                    for d: f64 in ds {
                        dsum += d;
                    }
                    let four: f64 = 4.0;
                    if dsum == four {
                        acc += 100;
                    }
                    return acc;
                },
            };
        }
    }
    .unwrap();
    let body = module
        .find_method("App.Program", "Main")
        .unwrap()
        .get()
        .body
        .clone()
        .unwrap();
    assert!(
        !body
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ldelem_Ref),
        "no value-type array is read with ldelem.ref"
    );
    if let Some(code) = run(module, &program.Main, "ForElem") {
        assert_eq!(code, 118);
    }
}

/// Integer literals take the width of what they combine with: `ldc.i8` beside
/// an `i64`, `ldc.r8`/`ldc.r4` beside a float, in binops, compound and plain
/// assignment, array stores and constant results.
#[test]
fn literals_are_typed_by_their_destination() {
    let mut module = console("TypedLiterals");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Half() -> f64 = managed {
                body { return const 2; },
            };
            fn Wide() -> i64 = managed {
                body { return const 3; },
            };
            fn Main() -> i32 = managed {
                methods { half: static Half, wide: static Wide },
                body {
                    let score: i32 = 0;
                    // i64: binop, compound, assignment, array store.
                    let big: i64 = 4000000000;
                    let bigger: i64 = big + 1;
                    bigger += 2;
                    if bigger > big {
                        score += 1;
                    }
                    let reset: i64 = 0;
                    reset = 9;
                    let longs: [i64] = array(1);
                    longs[0] = 9;
                    let stored: i64 = longs[0];
                    if stored == reset {
                        score += 2;
                    }
                    // f64 / f32: binop and compound with integer literals.
                    let d: f64 = 1.5;
                    let e: f64 = d + 2;
                    e *= 2;
                    let seven: f64 = 7.0;
                    if e == seven {
                        score += 4;
                    }
                    let f: f32 = 0.5;
                    let g: f32 = f + 1;
                    let threehalves: f32 = 1.5;
                    if g == threehalves {
                        score += 8;
                    }
                    // Constant results converted to the declared return type.
                    let h: f64 = half();
                    let two: f64 = 2.0;
                    if h == two {
                        score += 16;
                    }
                    let w: i64 = wide();
                    let three: i64 = 3;
                    if w == three {
                        score += 32;
                    }
                    return score;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "TypedLiterals") {
        assert_eq!(code, 63);
    }
}

/// Unsigned operands pick the `.un` opcodes (`div.un`, `rem.un`, `shr.un`,
/// `clt.un`, `cgt.un`), and `<=`, `>=`, `!=` work in conditions and binops.
#[test]
fn unsigned_ops_and_extra_comparisons() {
    let mut module = console("Unsigned");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let score: i32 = 0;
                    let a: u32 = 4294967280;
                    let b: u32 = 16;
                    if a > b {
                        score += 1;
                    }
                    let q: u32 = a / b;
                    let expected_q: u32 = 268435455;
                    if q == expected_q {
                        score += 2;
                    }
                    let r: u32 = a % 7;
                    let expected_r: u32 = 2;
                    if r == expected_r {
                        score += 4;
                    }
                    let s: u32 = a >> 28;
                    let fifteen: u32 = 15;
                    if s == fifteen {
                        score += 8;
                    }
                    let lo: i32 = 3;
                    let hi: i32 = 5;
                    if lo <= hi && hi >= lo && lo != hi {
                        score += 16;
                    }
                    let same: i32 = 5;
                    let le: bool = hi <= same;
                    let ge: bool = lo >= same;
                    let ne: bool = lo != same;
                    if le && !ge && ne {
                        score += 32;
                    }
                    return score;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "Unsigned") {
        assert_eq!(code, 63);
    }
}

/// `new(..)` constructs through the parameterless constructor even when another
/// `obj.Length` on a bound object reads its `Length` field; only an array's
/// `.Length` is `ldlen`.
#[test]
fn length_is_a_field_on_bound_objects() {
    #[derive(DotnetObject)]
    #[dotnet(name = "App.Rope")]
    struct Rope {
        #[dotnet(rename = "Length")]
        length: i32,
    }

    let mut module = console("LengthField");
    hao::dotnet_class! { &mut module =>
        class "App".Rope {
            field Length: i32;
        }
    }
    .unwrap();
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let rope: bind(Rope) = new(Rope { length: 40 });
                    let n: i32 = rope.Length;
                    let xs: [i32] = array(2);
                    let m: i32 = xs.Length;
                    let total: i32 = n + m;
                    return total;
                },
            };
        }
    }
    .unwrap();
    let body = module
        .find_method("App.Program", "Main")
        .unwrap()
        .get()
        .body
        .clone()
        .unwrap();
    let count = |op: OpCode| body.instructions.iter().filter(|i| i.opcode == op).count();
    assert_eq!(count(OpCode::Ldlen), 1, "only the array's Length is ldlen");
    assert_eq!(
        count(OpCode::Ldfld),
        1,
        "the bound object's Length is ldfld"
    );
    if let Some(code) = run(module, &program.Main, "LengthField") {
        assert_eq!(code, 42);
    }
}

/// constructor is declared first.
#[test]
fn construct_uses_parameterless_ctor() {
    #[derive(DotnetObject)]
    #[dotnet(name = "App.Box")]
    struct BoxValue {
        #[dotnet(rename = "Value")]
        value: i32,
    }

    let mut module = console("CtorPick");
    hao::dotnet_class! { &mut module =>
        class "App".Box {
            field Value: i32;
            field Marker: i32;
            ctor(v: i32) = managed {
                body { this.Value = v; },
            };
            ctor() = managed {
                body { this.Marker = 100; },
            };
        }
    }
    .unwrap();
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let b: bind(BoxValue) = new(BoxValue { value: 7 });
                    let v: i32 = b.Value;
                    let m: i32 = b.Marker;
                    let total: i32 = v + m;
                    return total;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "CtorPick") {
        assert_eq!(code, 107);
    }
}

/// `new(..)` of a bound value type zero-initializes the local in place
/// (`initobj`, no constructor), and a `bind(T)` parameter of a value type is
/// declared `valuetype`.
#[test]
fn construct_and_bind_value_types() {
    use hao::dotnet::md::streams::tables_stream::{FieldFlags, TypeAttributes};
    use hao::dotnet::signature::{FieldSig, TypeSig};
    use hao::prelude::well_known::SystemType;

    #[derive(DotnetObject)]
    #[dotnet(name = "App.Pair")]
    struct Pair {
        #[dotnet(rename = "A")]
        a: i32,
        #[dotnet(rename = "B")]
        b: i32,
    }

    let mut module = console("ValueConstruct");
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let pair = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        "App",
        "Pair",
        Some(value_type),
    ));
    for name in ["A", "B"] {
        pair.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig { ty: TypeSig::INT32 },
        ));
    }
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Sum(p: bind(Pair)) -> i32 = managed {
                body {
                    let a: i32 = p.A;
                    let b: i32 = p.B;
                    let s: i32 = a + b;
                    return s;
                },
            };
            fn Main() -> i32 = managed {
                body {
                    let p: bind(Pair) = new(Pair { a: 30, b: 12 });
                    let a: i32 = p.A;
                    let b: i32 = p.B;
                    let s: i32 = a + b;
                    return s;
                },
            };
        }
    }
    .unwrap();
    let MemberToken::Method(sum) = &program.Sum else {
        panic!("Sum is a method definition");
    };
    assert!(
        matches!(sum.get().signature.params[0], TypeSig::ValueType(_)),
        "a bound value type is a valuetype parameter"
    );
    let MemberToken::Method(main) = &program.Main else {
        panic!("Main is a method definition");
    };
    let ops: Vec<OpCode> = main
        .get()
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .map(|i| i.opcode)
        .collect();
    assert!(ops.contains(&OpCode::Initobj) && !ops.contains(&OpCode::Newobj));
    if let Some(code) = run(module, &program.Main, "ValueConstruct") {
        assert_eq!(code, 42);
    }
}

/// Each arm of a composed `if` and of a `switch` is its own scope: a `let` in
/// one arm is not visible to the next arm or after the statement.
#[test]
fn arms_scope_their_locals() {
    let mut module = console("ArmScopes");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let x: i32 = 7;
                    let zero: i32 = 0;
                    let one: i32 = 1;
                    let acc: i32 = 0;
                    if one == one && zero == one {
                        let x: i32 = 100;
                        acc += x;
                    } else {
                        acc += x;
                    }
                    switch (one) {
                        case {
                            let x: i32 = 1000;
                            acc += x;
                        }
                        case {
                            acc += x;
                        }
                        default {
                            let x: i32 = 5000;
                            acc += x;
                        }
                    }
                    acc += x;
                    return acc;
                },
            };
        }
    }
    .unwrap();
    // The outer `x` three times: the `else` arm, the second case, the tail.
    if let Some(code) = run(module, &program.Main, "ArmScopes") {
        assert_eq!(code, 21);
    }
}

/// An array of arrays is allocated, tested for and cast to through its type
/// specification, and a BCL static field is read through the catalog.
#[test]
fn constructed_type_tokens_and_catalog_fields() {
    use hao::prelude::well_known::{StringMethod, SystemType};

    let mut module = console("ConstructedTypes");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                import {
                    class SystemType::String;
                    instance length_of = StringMethod::GetLength;
                }
                body {
                    let acc: i32 = 0;
                    let jagged: [[i32]] = array(2);
                    let row: [i32] = array(3);
                    row[1] = 40;
                    jagged[0] = row;
                    let untyped: object = jagged;
                    if untyped is [[i32]] {
                        let back: [[i32]] = untyped as! [[i32]];
                        let first: [i32] = back[0];
                        let value: i32 = first[1];
                        acc += value;
                    }
                    if untyped is [i32] {
                        acc += 100;
                    }
                    let empty: string = String::Empty;
                    let length: i32 = empty.length_of();
                    if length == 0 {
                        acc += 2;
                    }
                    return acc;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "ConstructedTypes") {
        assert_eq!(code, 42);
    }
}

/// `*p` and `*p = v;` move a value of each width through unmanaged memory, a
/// struct included, and an object through a field's managed reference.
#[test]
fn values_round_trip_through_pointers() {
    use hao::prelude::well_known::{MarshalMethod, SystemRuntimeInteropServicesType, SystemType};

    hao::dotnet_class! { class "App".Box as ObjectBox { field Value: object; } }

    let mut module = console("Pointers");
    let object_box = ObjectBox::register(&mut module).unwrap();
    let new_box = object_box.get().find_method(".ctor").unwrap();
    let guid = module.corlib_type(SystemType::Guid).unwrap();
    let guid = TypeSig::value_type(guid);
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Replace(holder: bind(ObjectBox), value: object) -> object = managed {
                body {
                    let slot: &object = &holder.Value;
                    *slot = value;
                    return *slot;
                },
            };
            fn Main() -> i32 = managed {
                import {
                    class SystemRuntimeInteropServicesType::Marshal { MarshalMethod::AllocCoTaskMem }
                }
                types { Guid: sig(guid) },
                methods { replace: static Replace, new_box: ctor new_box },
                body {
                    let failed: i32 = 0;
                    let memory: nint = Marshal.AllocCoTaskMem(const 64);

                    let long: *i64 = memory;
                    *long = -2;
                    let as_long: i64 = *long;
                    if as_long != -2 { failed += 1; }
                    // The same bytes, extended by each pointee's signedness.
                    let byte: *u8 = memory;
                    let as_byte: i32 = *byte;
                    if as_byte != 254 { failed += 2; }
                    let sbyte: *i8 = memory;
                    let as_sbyte: i32 = *sbyte;
                    if as_sbyte != -2 { failed += 4; }
                    // A narrow store leaves the bytes after it alone.
                    *byte = 0;
                    let short: *u16 = memory;
                    let as_short: i32 = *short;
                    if as_short != 65280 { failed += 8; }

                    let double: *f64 = memory;
                    *double = 1.5;
                    let as_double: f64 = *double;
                    if as_double != 1.5 { failed += 16; }

                    // 16 bytes, copied to 16 bytes further on.
                    let from: *Guid = memory;
                    let distance: nint = 16;
                    let to: *Guid = from + distance;
                    *to = *from;
                    let copy: *f64 = to;
                    let copied: f64 = *copy;
                    if copied != 1.5 { failed += 32; }

                    let holder: object = new_box();
                    let text: object = "text";
                    let kept: object = replace(holder, text);
                    if kept != text { failed += 64; }
                    return failed;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "Pointers") {
        assert_eq!(code, 0, "a bit is set for each failed check");
    }
}

/// `x as T` between numbers extends by the source's signedness, truncates, and
/// converts to and from floats.
#[test]
fn numeric_casts_convert() {
    let mut module = console("NumericCasts");
    let program = hao::dotnet_class! { &mut module =>
        static class "App".Program {
            fn Main() -> i32 = managed {
                body {
                    let failed: i32 = 0;
                    let minus_one: i32 = -1;
                    let sign_extended: i64 = minus_one as i64;
                    if sign_extended != -1 { failed += 1; }
                    let unsigned: u32 = minus_one as u32;
                    let zero_extended: i64 = unsigned as i64;
                    if zero_extended != 4294967295 { failed += 2; }
                    let wide: i64 = 4294967301;
                    let truncated: i32 = wide as i32;
                    if truncated != 5 { failed += 4; }
                    let byte: u8 = minus_one as u8;
                    if byte != 255 { failed += 8; }
                    let double: f64 = minus_one as f64;
                    if double != -1.0 { failed += 16; }
                    let large: f64 = unsigned as f64;
                    if large != 4294967295.0 { failed += 32; }
                    let fraction: f64 = 2.75;
                    let whole: i32 = fraction as i32;
                    if whole != 2 { failed += 64; }
                    return failed;
                },
            };
        }
    }
    .unwrap();
    if let Some(code) = run(module, &program.Main, "NumericCasts") {
        assert_eq!(code, 0, "a bit is set for each failed check");
    }
}
