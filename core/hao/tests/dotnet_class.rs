//! `dotnet_class!` end-to-end: declared Rust-typed signatures must survive a
//! module write/read round trip, including the UCO attribute and an
//! integrated `chain { .. }` body's calli signature.

use hao::dotnet::il::{ChainImports, Emitter, MemberToken, OpCode, Operand};
use hao::dotnet::module::{ModuleKind, TargetRuntime};
use hao::dotnet::signature::{CallingConvention, TypeSig};
use hao::Module;

#[repr(C)]
struct OutValue {
    value: i64,
}

/// A class-level `import {}` imports a well-known method once and every inline
/// `managed {}` body references it by name — no per-body `methods {}` re-listing.
#[test]
fn class_level_import_is_shared_across_bodies() {
    use hao::prelude::well_known::ConsoleMethod;

    let mut module = Module::new(
        "ImportTest",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let class = hao::dotnet_class! { &mut module =>
        static class "Import.Test".Logger {
            import {
                static write_line = ConsoleMethod::WriteLineStr;
            }
            fn First(msg: string) -> () = managed {
                body { write_line(msg); },
            };
            fn Second(msg: string) -> () = managed {
                body { write_line(msg); },
            };
        }
    }
    .unwrap();
    assert_eq!(class.get().methods.len(), 2);

    // Both bodies call the shared import.
    for name in ["First", "Second"] {
        let m = module.find_method("Import.Test.Logger", name).unwrap();
        let body = m.get().body.clone().unwrap();
        assert!(
            body.instructions.iter().any(
                |i| i.is_call() && i.callee().map(|t| t.name()).as_deref() == Some("WriteLine")
            ),
            "{name} should call the shared `write_line` import",
        );
    }
}

#[test]
fn declares_and_round_trips() {
    let mut module = Module::new(
        "ClassTest",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    let imports = ChainImports::resolve(&mut module).unwrap();
    let prebuilt = Emitter::build(|e| {
        e.ldc_i4(7).ret();
    });

    let class = hao::dotnet_class! { &mut module =>
        static class "Class.Test".Native {
            #[unmanaged_callers_only]
            fn RunChain(input: i64, out_ptr: nint, cap: i64) -> i64 = chain {
                imports: &imports,
                methods { fn_only: 0x1000usize },
                errors { err_overflow = 2 },
                chain {
                    let out = fn_only(input);
                },
                returns out_ptr: OutValue {
                    value: out,
                    ..copy(out + 0, out) within cap else err_overflow,
                },
            };
            fn Seven() -> i32 = prebuilt;
        }
    }
    .unwrap();
    assert_eq!(class.get().methods.len(), 2);

    let bytes = module.write().unwrap();
    let reread = Module::from_bytes(&bytes).unwrap();

    let run = reread.find_method("Class.Test.Native", "RunChain").unwrap();
    let run = run.get();
    assert_eq!(
        run.signature.params,
        vec![TypeSig::INT64, TypeSig::NATIVE_INT, TypeSig::INT64]
    );
    assert_eq!(run.signature.ret, TypeSig::INT64);
    // The UCO attribute survived.
    assert!(!run.custom_attributes.is_empty());
    // The chain body's calli signature survived with Unmanaged + both modopts.
    let body = run.body.as_ref().unwrap();
    let sig = body
        .instructions
        .iter()
        .find_map(|i| match (&i.opcode, &i.operand) {
            (OpCode::Calli, Operand::Sig(sig)) => Some(sig),
            _ => None,
        })
        .expect("a calli with a signature operand");
    assert_eq!(sig.calling_convention, CallingConvention::Unmanaged);

    let seven = reread.find_method("Class.Test.Native", "Seven").unwrap();
    let seven = seven.get();
    assert!(seven.signature.params.is_empty());
    assert_eq!(seven.signature.ret, TypeSig::INT32);
    assert!(seven.custom_attributes.is_empty());
}

#[test]
fn managed_body_calls_earlier_sibling() {
    let mut module = Module::new(
        "SiblingTest",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    // A plain helper, declared first.
    let double_body = Emitter::build(|e| {
        e.ldarg(0).ldc_i4(2).op(OpCode::Mul).ret();
    });

    let class = hao::dotnet_class! { &mut module =>
        static class "Sibling.Test".Math {
            fn Double(x: i32) -> i32 = double_body;
            // A later `managed` body names the earlier sibling `Double`.
            fn CallsDouble(x: i32) -> i32 = managed {
                methods { dbl: static Double },
                result: i32,
                body { result = dbl(x); },
            };
        }
    }
    .unwrap();
    assert_eq!(class.get().methods.len(), 2);

    let bytes = module.write().unwrap();
    let reread = Module::from_bytes(&bytes).unwrap();

    // CallsDouble's body contains a call to the sibling Double.
    let cd = reread
        .find_method("Sibling.Test.Math", "CallsDouble")
        .unwrap();
    let cd = cd.get();
    let body = cd.body.as_ref().expect("CallsDouble has a body");
    let calls_double = body.instructions.iter().any(|i| {
        matches!(&i.operand, Operand::Token(MemberToken::Method(m)) if m.get().name == "Double")
    });
    assert!(
        calls_double,
        "CallsDouble should call the earlier sibling Double"
    );
}

/// A `dotnet_class!` group over a struct (`List<T>.Enumerator`, nested in
/// `List<T>`) declares its locals `valuetype` under the enclosing type, so an
/// instance call passes the receiver by address (`ldloca`).
#[test]
fn value_type_group_receiver_is_passed_by_address() {
    use hao::prelude::well_known::{
        ListEnumeratorMethod, ListNestedType, ListTMethod, SystemCollectionsGenericType,
    };

    let mut module = Module::new(
        "GroupTest",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    hao::dotnet_class! { &mut module =>
        static class "Group.Test".Walker {
            import {
                class List<i32> = SystemCollectionsGenericType::List_1 {
                    ListTMethod::New, ListTMethod::GetEnumerator,
                }
                class Enumerator<i32> = ListNestedType::Enumerator {
                    ListEnumeratorMethod::MoveNext,
                }
            }
            fn Step() -> bool = managed {
                body {
                    let l: List<i32> = new List<i32>();
                    let it: Enumerator<i32> = l.GetEnumerator();
                    return it.MoveNext();
                },
            };
        }
    }
    .unwrap();
    let body = module
        .find_method("Group.Test.Walker", "Step")
        .unwrap()
        .get()
        .body
        .clone()
        .unwrap();
    let it = body
        .locals
        .iter()
        .find_map(|l| match l {
            TypeSig::GenericInst { generic, .. } => match &**generic {
                TypeSig::ValueType(t) => Some(t.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("a valuetype enumerator local");
    assert_eq!(
        it.full_name(),
        "System.Collections.Generic.List`1/Enumerator"
    );
    let ops: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
    let at = ops
        .iter()
        .position(|&o| o == OpCode::Call)
        .expect("MoveNext call");
    assert!(
        matches!(ops[at - 1], OpCode::Ldloca | OpCode::Ldloca_S),
        "{ops:?}"
    );
}

/// Class signatures accept the same primitive keywords as `managed_body!`
/// (`f32`, `u8`, `char`, `u16`, `u64`, `i8`, `nuint`, …), and an `out`/`ref`
/// parameter reaches an inline `managed {}` body as a byref local rather than
/// being stripped to its element type.
#[test]
fn signature_types_match_managed_body_keywords() {
    use hao::dotnet::signature::PrimitiveType;

    let mut module = Module::new(
        "Prims",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    hao::dotnet_class! { &mut module =>
        static class "Prims".Types {
            field ratio: f32;
            fn Mix(a: f32, b: u8, c: char, d: u16, e: u64, f: i8, g: nuint, h: u32) -> f32 = managed {
                body { return a; },
            };
            fn Pass(ref slot: i32) -> () = managed {
                body { return; },
            };
        }
    }
    .unwrap();
    let mix = module.find_method("Prims.Types", "Mix").unwrap();
    let prim = |p| TypeSig::Primitive(p);
    assert_eq!(
        mix.get().signature.params,
        [
            prim(PrimitiveType::R4),
            prim(PrimitiveType::U1),
            prim(PrimitiveType::Char),
            prim(PrimitiveType::U2),
            prim(PrimitiveType::U8),
            prim(PrimitiveType::I1),
            prim(PrimitiveType::U),
            prim(PrimitiveType::U4),
        ]
    );
    assert_eq!(mix.get().signature.ret, prim(PrimitiveType::R4));
    let field = module.find_field("Prims.Types", "ratio").unwrap();
    assert_eq!(field.get().signature.ty, prim(PrimitiveType::R4));

    let pass = module.find_method("Prims.Types", "Pass").unwrap();
    let by_ref = TypeSig::ByRef(Box::new(TypeSig::INT32));
    assert_eq!(pass.get().signature.params, std::slice::from_ref(&by_ref));
    // The body's copy of the parameter is typed `int&`, matching `ldarg.0`.
    let body = pass.get().body.clone().unwrap();
    assert_eq!(body.locals.first(), Some(&by_ref));
}

/// A `bind class` method resolves by its declared signature, so each overload
/// binds to its own definition (not the first of that name).
#[test]
fn bind_class_methods_resolve_by_signature() {
    let mut module = Module::new(
        "BindOverloads",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    // Overloads share a name, so define them through the item form (the
    // expression form's handle has one field per method name).
    hao::dotnet_class! {
        class "Game".Calc as CalcDef {
            fn Pick(self, a: i32) -> i32 = managed { body { return a; }, };
            fn Pick(self, a: i32, b: i32) -> i32 = managed { body { return b; }, };
            fn Pick(a: i64) -> i64 = managed { body { return a; }, };
        }
    }
    CalcDef::register(&mut module).unwrap();
    hao::dotnet_class! { bind class "Game".Calc as CalcBound {
        fn Pick(self, a: i32, b: i32) -> i32;
    } }
    let two = CalcBound::Pick(&mut module).unwrap();
    assert_eq!(two.get().signature.params.len(), 2);

    // The expression form validates each declared signature.
    let validated = hao::dotnet_class! { &mut module => bind class "Game".Calc {
        fn Pick(a: i64) -> i64;
    } };
    assert!(validated.is_ok());
    let missing = hao::dotnet_class! { &mut module => bind class "Game".Calc {
        fn Pick(a: u8) -> i32;
    } };
    assert!(missing.is_err(), "no overload takes a u8");
}

mod public_binding {
    hao::dotnet_class! {
        pub class "Game".Visible as VisibleType {
            field Count: i32;
        }
    }
}

/// `pub class .. as Name` makes the generated binding usable outside its module.
#[test]
fn item_form_takes_a_visibility() {
    use hao::dotnet::bind::DotnetType;
    let mut module = Module::new(
        "Vis",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    public_binding::VisibleType::register(&mut module).unwrap();
    assert_eq!(public_binding::VisibleType::DOTNET_NAME, "Game.Visible");
    assert!(module.find_type_by_full_name("Game.Visible").is_some());
}

/// A type imported bare at class level types the locals of every `managed {}`
/// body.
#[test]
fn class_level_bare_type_import_types_locals() {
    use hao::prelude::well_known::SystemType;

    let mut module = Module::new(
        "SharedTypes",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    hao::dotnet_class! { &mut module =>
        static class "Shared".Handles {
            import {
                SystemType::RuntimeMethodHandle;
            }
            fn Keep(boxed: object) -> () = managed {
                body {
                    let handle: RuntimeMethodHandle = boxed as RuntimeMethodHandle;
                    _ = handle;
                },
            };
        }
    }
    .unwrap();
    let keep = module.find_method("Shared.Handles", "Keep").unwrap();
    let body = keep.get().body.clone().unwrap();
    assert!(
        matches!(body.locals.first(), Some(TypeSig::ValueType(_))),
        "{:?}",
        body.locals
    );
}
