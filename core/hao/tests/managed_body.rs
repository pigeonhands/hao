//! Pins the `managed_body!` expansion contract against a hand-built
//! `Emitter` body, and round-trips a `dotnet_class!`-integrated body.

use hao::prelude::well_known::{
    MarshalMethod, MethodBaseMethod, RuntimeHelpersMethod, RuntimeMethodHandleMethod,
    SystemReflectionType, SystemType, TypeMethod,
};
use hao::prelude::*;

/// Instance | Static | Public | NonPublic
const BINDING_FLAGS: i32 = 4 | 8 | 16 | 32;

fn test_module() -> Module {
    Module::new(
        "ManagedBodyTest",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    )
}

#[test]
fn matches_hand_built_body() {
    let mut module = test_module();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let type_ty = module.corlib_type(SystemType::Type).unwrap();
    let method_info = module
        .corlib_type(SystemReflectionType::MethodInfo)
        .unwrap();
    let handle_ty = module.corlib_type(SystemType::RuntimeMethodHandle).unwrap();
    let wk = |module: &mut Module, m| module.import_well_known_method(m).unwrap();
    let to_string = wk(
        &mut module,
        WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto),
    );
    let get_type = wk(
        &mut module,
        WellKnownMethod::Type(TypeMethod::GetTypeStatic),
    );
    let get_method = wk(&mut module, WellKnownMethod::Type(TypeMethod::GetMethodBF));
    let get_full_name = wk(&mut module, WellKnownMethod::Type(TypeMethod::GetFullName));
    let method_handle = wk(
        &mut module,
        WellKnownMethod::MethodBase(MethodBaseMethod::GetMethodHandle),
    );
    let prepare = wk(
        &mut module,
        WellKnownMethod::RuntimeHelpers(RuntimeHelpersMethod::PrepareMethod),
    );
    let function_pointer = wk(
        &mut module,
        WellKnownMethod::RuntimeMethodHandle(RuntimeMethodHandleMethod::GetFunctionPointer),
    );

    let generated = hao::managed_body! {
        exception: exception.clone(),
        types {
            Type: class(type_ty.clone()),
            MethodInfo: class(method_info.clone()),
            MethodHandle: valuetype(handle_ty.clone()),
        },
        methods {
            to_string: static &to_string,
            get_type: static &get_type,
            get_method: virtual &get_method,
            get_full_name: virtual &get_full_name,
            method_handle: virtual &method_handle,
            prepare: static &prepare,
            function_pointer: instance &function_pointer,
        },
        params(full_name: nint, name: nint),
        result: nint = 0,
        body {
            let type_str: string = to_string(full_name);
            let found: Type = get_type(type_str);
            _ = found.get_full_name();
            let name_str: string = to_string(name);
            let method: MethodInfo = found.get_method(name_str, const BINDING_FLAGS);
            let handle: MethodHandle = method.method_handle();
            prepare(handle);
            raw |e, r| {
                let _ = r;
                e.dup().pop();
            }
            result = handle.function_pointer();
        },
    };

    let expected = Emitter::build(|e| {
        // params
        // result
        let result = e.declare_local(TypeSig::NATIVE_INT);
        e.ldc_i4(0).op(OpCode::Conv_I).stloc(result);
        e.try_catch(
            exception,
            |e| {
                let type_str = e.declare_local(TypeSig::STRING);
                e.ldarg(0).call(&to_string).stloc(type_str);
                let found = e.declare_local(TypeSig::class(type_ty.clone()));
                e.ldloc(type_str).call(&get_type).stloc(found);
                e.ldloc(found).callvirt(&get_full_name).pop();
                let name_str = e.declare_local(TypeSig::STRING);
                e.ldarg(1).call(&to_string).stloc(name_str);
                let method = e.declare_local(TypeSig::class(method_info.clone()));
                e.ldloc(found)
                    .ldloc(name_str)
                    .ldc_i4(BINDING_FLAGS)
                    .callvirt(&get_method)
                    .stloc(method);
                let handle = e.declare_local(TypeSig::value_type(handle_ty.clone()));
                e.ldloc(method).callvirt(&method_handle).stloc(handle);
                e.ldloc(handle).call(&prepare);
                e.dup().pop();
                e.ldloca(handle).call(&function_pointer);
                e.op(OpCode::Conv_I).stloc(result);
            },
            |e| {
                e.pop();
            },
        );
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
    assert_eq!(generated.exception_handlers, expected.exception_handlers);
}

/// A `while <call>` condition lowers the call into the loop test: `mark cont;
/// <call>; brfalse end; <body>; br cont; mark end`.
#[test]
fn while_call_condition() {
    use hao::prelude::well_known::{IEnumeratorMethod, SystemCollectionsType};

    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        import {
            class SystemCollectionsType::IEnumerator {
                IEnumeratorMethod::MoveNext,
            }
        }
        params(en: IEnumerator),
        result: (),
        body {
            while en.MoveNext() {}
        },
    }
    .unwrap();

    let move_next = module
        .import_well_known_method(WellKnownMethod::IEnumerator(IEnumeratorMethod::MoveNext))
        .unwrap();
    let expected = Emitter::build(|e| {
        let done = e.label();
        let cont = e.label();
        let end = e.label();
        e.mark(cont);
        e.ldarg(0).callvirt(&move_next);
        e.branch(OpCode::Brfalse, end);
        e.branch(OpCode::Br, cont);
        e.mark(end);
        e.mark(done);
        e.ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `new <Type>(args)` lowers to `newobj` via the `ctor` member of the `<Type>`
/// group, and the `new`-bound local is tracked so a later `recv.M(..)` on it
/// resolves by its type.
#[test]
fn new_object_via_group_ctor() {
    use hao::prelude::well_known::{ArrayListMethod, SystemCollectionsType};

    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        import {
            class SystemCollectionsType::ArrayList {
                ArrayListMethod::New,
                ArrayListMethod::ToArray,
            }
        }
        result: (),
        body {
            let list: ArrayList = new ArrayList();
            _ = list.ToArray(); // resolves by the new'd local's type
        },
    }
    .unwrap();

    let arraylist = module
        .corlib_type(SystemCollectionsType::ArrayList)
        .unwrap();
    let ctor = module
        .import_well_known_method(WellKnownMethod::ArrayList(ArrayListMethod::New))
        .unwrap();
    let to_array = module
        .import_well_known_method(WellKnownMethod::ArrayList(ArrayListMethod::ToArray))
        .unwrap();
    let expected = Emitter::build(|e| {
        let list = e.declare_local(TypeSig::class(arraylist.clone()));
        e.newobj(&ctor).stloc(list);
        e.ldloc(list).callvirt(&to_array).pop();
        e.ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// An `import { .. }` block (the macro imports well-known deps itself) lowers to
/// exactly the same IL as the manual form where the caller pre-imports and passes
/// the tokens into `types {}` / `methods {}`.
#[test]
fn import_block_matches_manual_imports() {
    let mut module = test_module();

    // The macro imports its deps itself (fallible: `module:` → `Result`).
    let generated = hao::managed_body! {
        module: &mut module,
        import {
            type Ty = SystemType::Type;
            static to_string = MarshalMethod::PtrToStringAuto;
            static get_type = TypeMethod::GetTypeStatic;
        },
        params(p: nint),
        result: nint = 0,
        body {
            let s: string = to_string(p);
            let _t: Ty = get_type(s);
            result = p;
        },
    }
    .unwrap();

    // The manual form: caller imports once (reusing the refs `generated` added),
    // then threads the tokens through `types {}` / `methods {}`.
    let type_ty = module.corlib_type(SystemType::Type).unwrap();
    let to_string = module
        .import_well_known_method(WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto))
        .unwrap();
    let get_type = module
        .import_well_known_method(WellKnownMethod::Type(TypeMethod::GetTypeStatic))
        .unwrap();
    let expected = hao::managed_body! {
        types { Ty: class(type_ty.clone()) },
        methods {
            to_string: static &to_string,
            get_type: static &get_type,
        },
        params(p: nint),
        result: nint = 0,
        body {
            let s: string = to_string(p);
            let _t: Ty = get_type(s);
            result = p;
        },
    };

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// A user's own method registry (`#[derive(MethodRegistry)]`) imports via the same
/// `RegistryImport` path and bare `import { M; }` form as the built-in catalog.
#[derive(hao::MethodRegistry)]
#[registry(on = hao::prelude::well_known::SystemType::Object)]
enum ObjMethod {
    #[sig(virtual "GetHashCode" () -> i32)]
    GetHashCode,
}

#[test]
fn custom_method_registry_import() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { ObjMethod::GetHashCode; }
        params(o: object),
        result: i32,
        body { result = o.GetHashCode(); },
    }
    .unwrap();
    // `virtual` in the sig → callvirt.
    assert!(body
        .instructions
        .iter()
        .any(|i| matches!(i.opcode, OpCode::Callvirt)));
}

/// A method registry can declare a generic method: `<T>` in the `#[sig(..)]`, with
/// `(generic T)` referencing it (as an `MVar` index). `Array.Empty<T>() -> T[]`.
#[derive(hao::MethodRegistry)]
#[registry(on = hao::prelude::well_known::SystemType::Array)]
enum ArrMethod {
    #[sig(static <T> "Empty" () -> [(generic T)])]
    Empty,
}

#[test]
fn method_registry_generic() {
    use hao::dotnet::entries::well_known::RegistryImport;
    use hao::dotnet::il::CallKind;

    let mut module = test_module();
    let m = RegistryImport::import_into(ArrMethod::Empty, &mut module).unwrap();
    assert_eq!(m.kind, CallKind::Static);
}

/// A method registry on a generic declaring type: `(typegeneric T)` references the
/// type's generic parameter (→ `Var`), and `(inst { G } A)` a generic instance.
#[derive(hao::MethodRegistry)]
#[registry(on = hao::prelude::well_known::SystemCollectionsGenericType::IEnumerator_1, type_generics(T))]
enum EnumeratorTMethod {
    #[sig(virtual "get_Current" () -> (typegeneric T))]
    GetCurrent,
    #[sig(static "wrap" () -> (inst { hao::prelude::well_known::SystemCollectionsGenericType::IEnumerable_1 } i32))]
    Wrap,
}

#[test]
fn method_registry_type_generics_and_inst() {
    use hao::dotnet::entries::well_known::RegistryImport;

    let mut module = test_module();
    RegistryImport::import_into(EnumeratorTMethod::GetCurrent, &mut module).unwrap();
    RegistryImport::import_into(EnumeratorTMethod::Wrap, &mut module).unwrap();
}

/// End to end: a custom DLL's own type registry (`assembly = "MyGame"`) and method
/// registry on it, imported and called in a body — the full custom-registry story.
#[derive(hao::TypeRegistry, Clone, Copy)]
#[registry(namespace = "MyGame.Core", assembly = "MyGame")]
enum MyGameType {
    Player,
    #[registry(value_type)]
    Vector3,
}

#[derive(hao::MethodRegistry)]
#[registry(on = MyGameType::Player)]
enum MyGamePlayerMethod {
    #[sig(instance "Respawn" () -> void)]
    Respawn,
    #[sig(instance "Move" ({ MyGameType::Vector3 }) -> void)]
    Move,
}

#[test]
fn custom_dll_registry_end_to_end() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            MyGameType::Player;
            MyGameType::Vector3;
            MyGamePlayerMethod::Respawn;
            MyGamePlayerMethod::Move;
        }
        params(p: Player, v: Vector3),
        result: (),
        body {
            p.Respawn();
            p.Move(v);
        },
    }
    .unwrap();
    // Two instance calls were emitted against the custom type's methods.
    assert_eq!(
        body.instructions
            .iter()
            .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt))
            .count(),
        2
    );
}

/// A generic-instance type (`List<object>`) is usable as a local/param type: it
/// lowers to a `TypeSig::GenericInst` built inline from the bound open type + args.
#[test]
fn generic_instance_local_type() {
    use hao::dotnet::signature::TypeSig;
    use hao::prelude::well_known::SystemCollectionsGenericType;
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { type List = SystemCollectionsGenericType::List_1; }
        params(items: List<object>),
        result: (),
        body {
            let copy: List<object> = items;
            _ = copy;
        },
    }
    .unwrap();
    // The local is typed as the generic instance List<object>.
    assert!(matches!(
        body.locals.first(),
        Some(TypeSig::GenericInst { .. })
    ));
}

/// `arr.Length` on an array local emits `ldlen` (the property form of `len(arr)`),
/// and an inline `[Named]` array type needs no `types { .. array(..) }` block.
#[test]
fn array_length_property() {
    use hao::prelude::well_known::{AssemblyMethod, SystemReflectionType};
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { class SystemReflectionType::Assembly { AssemblyMethod::GetName, } }
        params(items: [Assembly]),
        result: i32 = 0,
        body {
            let n: i32 = items.Length;
            result = n;
        },
    }
    .unwrap();
    assert!(body
        .instructions
        .iter()
        .any(|i| matches!(i.opcode, OpCode::Ldlen)));
}

/// A generic-instance group: `new List<object>()`, `list.Add(..)`, `list.ToArray()`
/// resolve against the instantiated `List<object>` (newobj + two callvirts).
#[test]
fn generic_list_new_add_toarray() {
    use hao::prelude::well_known::{ListTMethod, SystemCollectionsGenericType};
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<object> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::Add, ListTMethod::ToArray,
            }
        }
        params(item: object),
        result: [object],
        body {
            let list: List<object> = new List<object>();
            list.Add(item);
            result = list.ToArray();
        },
    }
    .unwrap();
    let ops: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(ops.contains(&OpCode::Newobj), "ctor emits newobj");
    assert_eq!(
        ops.iter().filter(|o| matches!(o, OpCode::Callvirt)).count(),
        2,
        "Add + ToArray emit callvirt"
    );
}

/// A bare `import { <Method>; }` binds the method (via `RegistryImport`) the same
/// as the flat `name = <Method>` form — same member token, same derived call kind.
#[test]
fn bare_method_import_matches_flat() {
    use hao::prelude::well_known::{RuntimeMethodHandleMethod, SystemType};

    let mut module = test_module();
    let bare = hao::managed_body! {
        module: &mut module,
        import {
            valuetype SystemType::RuntimeMethodHandle;
            RuntimeMethodHandleMethod::GetFunctionPointer;
        }
        params(h: RuntimeMethodHandle),
        result: nint,
        body { result = h.GetFunctionPointer(); },
    }
    .unwrap();

    let flat = hao::managed_body! {
        module: &mut module,
        import {
            valuetype SystemType::RuntimeMethodHandle;
            GetFunctionPointer = RuntimeMethodHandleMethod::GetFunctionPointer;
        }
        params(h: RuntimeMethodHandle),
        result: nint,
        body { result = h.GetFunctionPointer(); },
    }
    .unwrap();

    assert_eq!(bare.instructions, flat.instructions);
}

/// A bare `import { <Path>; }` type import (no `class`/`valuetype`) binds the type
/// via `RegistryImport`, deriving class/valuetype from the registry — so it equals
/// the explicit-keyword form (valuetype for a value type, class for a reference).
#[test]
fn bare_type_import_derives_kind() {
    use hao::prelude::well_known::{SystemReflectionType, SystemType};

    let mut module = test_module();
    let bare_vt = hao::managed_body! {
        module: &mut module,
        import { SystemType::RuntimeMethodHandle; }
        params(_h: RuntimeMethodHandle),
        result: (),
        body {},
    }
    .unwrap();
    let kw_vt = hao::managed_body! {
        module: &mut module,
        import { valuetype SystemType::RuntimeMethodHandle; }
        params(_h: RuntimeMethodHandle),
        result: (),
        body {},
    }
    .unwrap();
    assert_eq!(bare_vt.locals, kw_vt.locals);

    let bare_cls = hao::managed_body! {
        module: &mut module,
        import { SystemReflectionType::MethodInfo; }
        params(_m: MethodInfo),
        result: (),
        body {},
    }
    .unwrap();
    let kw_cls = hao::managed_body! {
        module: &mut module,
        import { class SystemReflectionType::MethodInfo; }
        params(_m: MethodInfo),
        result: (),
        body {},
    }
    .unwrap();
    assert_eq!(bare_cls.locals, kw_cls.locals);
}

/// A bare string/integer literal needs no `str`/`const` tag (a literal can't be a
/// managed local), producing the same IL as the tagged form.
#[test]
fn literal_args_infer_str_const() {
    use hao::prelude::well_known::ConsoleMethod;

    let mut module = test_module();
    let inferred = hao::managed_body! {
        module: &mut module,
        import {
            write_str = ConsoleMethod::WriteLineStr;
            write_i32 = ConsoleMethod::WriteLineI32;
        }
        result: (),
        body {
            let s: string = "hi";
            write_str(s);
            write_str("inline");
            write_i32(7);
        },
    }
    .unwrap();

    let tagged = hao::managed_body! {
        module: &mut module,
        import {
            write_str = ConsoleMethod::WriteLineStr;
            write_i32 = ConsoleMethod::WriteLineI32;
        }
        result: (),
        body {
            let s: string = str "hi";
            write_str(s);
            write_str(str "inline");
            write_i32(const 7);
        },
    }
    .unwrap();

    assert_eq!(inferred.instructions, tagged.instructions);
}

/// A prefix-free instance-method import derives its call kind from the catalog,
/// including `Instance` (`call`) for a value-type receiver — so dropping the
/// `instance` prefix on `GetFunctionPointer` (receiver `RuntimeMethodHandle`, a
/// value type) produces the same IL as writing `instance` explicitly.
#[test]
fn value_type_instance_call_derived() {
    use hao::prelude::well_known::{RuntimeMethodHandleMethod, SystemType};

    let mut module = test_module();
    let derived = hao::managed_body! {
        module: &mut module,
        import {
            type H: valuetype = SystemType::RuntimeMethodHandle;
            GetFunctionPointer = RuntimeMethodHandleMethod::GetFunctionPointer;
        }
        params(h: H),
        result: nint,
        body { result = h.GetFunctionPointer(); },
    }
    .unwrap();

    let explicit = hao::managed_body! {
        module: &mut module,
        import {
            type H: valuetype = SystemType::RuntimeMethodHandle;
            instance GetFunctionPointer = RuntimeMethodHandleMethod::GetFunctionPointer;
        }
        params(h: H),
        result: nint,
        body { result = h.GetFunctionPointer(); },
    }
    .unwrap();

    assert_eq!(derived.instructions, explicit.instructions);
}

/// A bodyless `class <Path>;` type import (named by the last segment) is
/// equivalent to the explicit `type Name = <Path>` form.
#[test]
fn bodyless_class_type_import() {
    use hao::prelude::well_known::AssemblyMethod;

    // One module, so both forms reference the same imported tokens.
    let mut module = test_module();
    let bodyless = hao::managed_body! {
        module: &mut module,
        import {
            class SystemReflectionType::Assembly;
            load = AssemblyMethod::LoadFrom;
        }
        params(p: string),
        result: (),
        body { let _asm: Assembly = load(p); }
    }
    .unwrap();

    let explicit = hao::managed_body! {
        module: &mut module,
        import {
            type Assembly = SystemReflectionType::Assembly;
            load = AssemblyMethod::LoadFrom;
        }
        params(p: string),
        result: (),
        body { let _asm: Assembly = load(p); }
    }
    .unwrap();

    assert_eq!(bodyless.locals, explicit.locals);
    assert_eq!(bodyless.instructions, explicit.instructions);
}

/// With no kind on an `import {}` method, the call kind is derived from the
/// catalog: a static method lowers to `call`, an instance method to `callvirt`.
#[test]
fn import_kind_derived_from_catalog() {
    use hao::prelude::well_known::AssemblyMethod;

    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            type Assembly = SystemReflectionType::Assembly;
            load_from = AssemblyMethod::LoadFrom;   // catalog Static  → `call`
            get_name  = AssemblyMethod::GetName;    // catalog Instance → `callvirt`
        }
        params(path: string),
        result: (),
        body {
            let asm: Assembly = load_from(path);
            let _n: object = asm.get_name();
        }
    }
    .unwrap();
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(
        ops.contains(&OpCode::Call),
        "a static import should derive a `call`, got {ops:?}"
    );
    assert!(
        ops.contains(&OpCode::Callvirt),
        "an instance import should derive a `callvirt`, got {ops:?}"
    );
}

/// A grouped `class Type { M }` import + a type-qualified `Type.M(..)` call emit
/// the same IL as a flat `static m = M;` import called as `m(..)`.
#[test]
fn grouped_import_matches_flat_static_call() {
    use hao::prelude::well_known::SystemRuntimeInteropServicesType;

    let mut module = test_module();

    let generated = hao::managed_body! {
        module: &mut module,
        import {
            class SystemRuntimeInteropServicesType::Marshal {
                MarshalMethod::PtrToStringAuto,
            }
        }
        params(p: nint),
        result: string,
        body {
            let s: string = Marshal.PtrToStringAuto(p);
            result = s;
        },
    }
    .unwrap();

    let expected = hao::managed_body! {
        module: &mut module,
        import {
            static to_string = MarshalMethod::PtrToStringAuto;
        }
        params(p: nint),
        result: string,
        body {
            let s: string = to_string(p);
            result = s;
        },
    }
    .unwrap();

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// A grouped *instance* call resolves by the receiver's declared type: three
/// `GetName`s — Assembly's, AssemblyName's, and (on an ungrouped receiver) the
/// inherited MemberInfo's — each bind their own distinct well-known member,
/// matching the same three reached through unambiguous per-type aliases.
#[test]
fn group_instance_calls_resolve_by_receiver_type() {
    use hao::prelude::well_known::{AssemblyMethod, AssemblyNameMethod, MemberInfoMethod};

    let mut module = test_module();

    let grouped = hao::managed_body! {
        module: &mut module,
        import {
            class SystemReflectionType::Assembly { AssemblyMethod::GetName }
            class SystemReflectionType::AssemblyName { AssemblyNameMethod::GetName }
            GetName = MemberInfoMethod::GetName;
        }
        params(asm: Assembly, an: AssemblyName, mi: object),
        result: (),
        body {
            let _n1: AssemblyName = asm.GetName(); // Assembly group
            let _n2: string = an.GetName();        // AssemblyName group
            let _n3: string = mi.GetName();        // flat (ungrouped receiver)
        },
    }
    .unwrap();

    let explicit = hao::managed_body! {
        module: &mut module,
        import {
            type Assembly = SystemReflectionType::Assembly;
            type AssemblyName = SystemReflectionType::AssemblyName;
            asm_name = AssemblyMethod::GetName;
            an_name = AssemblyNameMethod::GetName;
            member_name = MemberInfoMethod::GetName;
        }
        params(asm: Assembly, an: AssemblyName, mi: object),
        result: (),
        body {
            let _n1: AssemblyName = asm.asm_name();
            let _n2: string = an.an_name();
            let _n3: string = mi.member_name();
        },
    }
    .unwrap();

    assert_eq!(grouped.locals, explicit.locals);
    assert_eq!(grouped.instructions, explicit.instructions);
}

/// A negated `if !cond` skips its block with `brtrue` (the mirror of a plain
/// `if`'s `brfalse`), and a bare `x = <int>;` lowers to a constant load + store.
#[test]
fn if_not_and_bare_assign() {
    let body = hao::managed_body! {
        params(n: i32),
        result: i32 = 0,
        body {
            let x: i32 = 7;
            if !n { x = 3; }
            result = x;
        }
    };
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(
        ops.contains(&OpCode::Brtrue),
        "`if !cond` should skip with Brtrue, got {ops:?}"
    );
    assert!(
        ops.contains(&OpCode::Ldc_I4_3),
        "bare `x = 3;` should load the constant, got {ops:?}"
    );
    // A plain `if cond` would instead use Brfalse; the negated form must not.
    assert!(
        !ops.contains(&OpCode::Brfalse),
        "the negated if should not emit Brfalse, got {ops:?}"
    );
}

/// `if a != b` lowers to `ceq; ldc.i4.0; ceq` (there is no `cne` opcode).
#[test]
fn ne_condition() {
    let body = hao::managed_body! {
        params(a: i32, b: i32),
        result: i32 = 0,
        body {
            if a != b { result = a; }
        }
    };
    let ceqs = body
        .instructions
        .iter()
        .filter(|i| i.opcode == OpCode::Ceq)
        .count();
    assert_eq!(ceqs, 2, "`a != b` is two Ceq (equality then negate)");
}

/// `continue;` inside a `while` branches back to the loop's condition check.
#[test]
fn continue_in_a_while_loop() {
    let body = hao::managed_body! {
        params(n: i32),
        result: i32 = 0,
        body {
            let i: i32 = 0;
            while i < n {
                i += 1;
                if i < n { continue; }
                result = i;
            }
        }
    };
    let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    // The loop back-edge plus the `continue` are both unconditional `Br`s.
    assert!(
        ops.iter().filter(|o| **o == OpCode::Br).count() >= 2,
        "continue + loop back-edge should emit at least two Br, got {ops:?}"
    );
}

#[test]
fn control_flow_matches_hand_built_body() {
    use hao::dotnet::entries::well_known::{AppDomainMethod, StringMethod};

    let mut module = test_module();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let app_domain = module.corlib_type(SystemType::AppDomain).unwrap();
    let assembly = module.corlib_type(SystemReflectionType::Assembly).unwrap();
    let get_current_domain = module
        .import_well_known_method(WellKnownMethod::AppDomain(
            AppDomainMethod::GetCurrentDomain,
        ))
        .unwrap();
    let get_assemblies = module
        .import_well_known_method(WellKnownMethod::AppDomain(AppDomainMethod::GetAssemblies))
        .unwrap();
    let string_equals = module
        .import_well_known_method(WellKnownMethod::String(StringMethod::OpEquality))
        .unwrap();
    let get_length = module
        .import_well_known_method(WellKnownMethod::String(
            hao::dotnet::entries::well_known::StringMethod::GetLength,
        ))
        .unwrap();
    let concat = module
        .import_well_known_method(WellKnownMethod::String(
            hao::dotnet::entries::well_known::StringMethod::Concat2,
        ))
        .unwrap();

    let generated = hao::managed_body! {
        exception: exception.clone(),
        types {
            AppDomain: class(app_domain.clone()),
            Assembly: class(assembly.clone()),
            Assemblies: array(Assembly),
        },
        methods {
            get_current_domain: static &get_current_domain,
            get_assemblies: virtual &get_assemblies,
            string_equals: static &string_equals,
            get_length: virtual &get_length,
            concat: static &concat,
        },
        params(k: i32),
        result: i32 = 0,
        body {
            let acc: string = str "";
            let needle: string = str "x";
            let domain: AppDomain = get_current_domain();
            let asms: Assemblies = domain.get_assemblies();
            let n: i32 = len(asms);
            for a: Assembly in asms {
                if n == k {
                    result = const 1;
                    return;
                }
                if acc.get_length() {
                    acc = concat(acc, str "\n");
                } else {
                    acc = concat(acc, needle);
                }
                if string_equals(acc, needle) {
                    return;
                }
            }
        },
    };

    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::INT32);
        e.ldc_i4(0).stloc(result);
        let done = e.label();
        e.try_catch(
            exception,
            |e| {
                let acc = e.declare_local(TypeSig::STRING);
                e.ldstr("").stloc(acc);
                let needle = e.declare_local(TypeSig::STRING);
                e.ldstr("x").stloc(needle);
                let domain = e.declare_local(TypeSig::class(app_domain.clone()));
                e.call(&get_current_domain).stloc(domain);
                let asms = e.declare_local(TypeSig::sz_array(TypeSig::class(assembly.clone())));
                e.ldloc(domain).callvirt(&get_assemblies).stloc(asms);
                let n = e.declare_local(TypeSig::INT32);
                e.ldloc(asms).op(OpCode::Ldlen).op(OpCode::Conv_I4).stloc(n);
                // for a: Assembly in asms
                let idx = e.declare_local(TypeSig::INT32);
                e.ldc_i4(0).stloc(idx);
                let a = e.declare_local(TypeSig::class(assembly.clone()));
                e.while_loop(
                    |e| {
                        e.ldloc(idx).ldloc(asms);
                        e.op(OpCode::Ldlen).op(OpCode::Conv_I4).op(OpCode::Clt);
                    },
                    |e| {
                        e.ldloc(asms).ldloc(idx).op(OpCode::Ldelem_Ref).stloc(a);
                        // if n == k { result = 1; return; }
                        e.ldloc(n).ldarg(0).op(OpCode::Ceq);
                        e.if_then(|e| {
                            e.ldc_i4(1).stloc(result);
                            e.branch(OpCode::Leave, done);
                        });
                        // if acc.get_length() { .. } else { .. }
                        e.ldloc(acc).callvirt(&get_length);
                        e.if_else(
                            |e| {
                                e.ldloc(acc).ldstr("\n").call(&concat).stloc(acc);
                            },
                            |e| {
                                e.ldloc(acc).ldloc(needle).call(&concat).stloc(acc);
                            },
                        );
                        // if string_equals(acc, needle) { return; }
                        e.ldloc(acc).ldloc(needle).call(&string_equals);
                        e.if_then(|e| {
                            e.branch(OpCode::Leave, done);
                        });
                        e.ldloc(idx).ldc_i4(1).op(OpCode::Add).stloc(idx);
                    },
                );
            },
            |e| {
                e.pop();
            },
        );
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
    assert_eq!(generated.exception_handlers, expected.exception_handlers);
}

#[test]
fn void_body_and_custom_catch() {
    let mut module = test_module();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let free = module
        .import_well_known_method(WellKnownMethod::Marshal(MarshalMethod::FreeCoTaskMem))
        .unwrap();

    let generated = hao::managed_body! {
        exception: exception.clone(),
        methods { free: static &free },
        params(ptr: nint),
        result: (),
        body {
            free(ptr);
        },
    };

    let expected = Emitter::build(|e| {
        e.try_catch(
            exception,
            |e| {
                e.ldarg(0).call(&free);
            },
            |e| {
                e.pop();
            },
        );
        e.ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

#[test]
fn integrates_with_dotnet_class() {
    let mut module = test_module();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let to_string = module
        .import_well_known_method(WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto))
        .unwrap();

    hao::dotnet_class! { &mut module =>
        static class "Managed.Test".Entry {
            #[unmanaged_callers_only]
            fn Convert(text: nint) -> nint = managed {
                exception: exception.clone(),
                methods { to_string: static &to_string },
                result: nint = 0,
                body {
                    let s: string = to_string(text);
                    raw |e, r| {
                        e.ldloc(s.index);
                        r.store(e);
                    }
                },
            };
        }
    }
    .unwrap();

    let bytes = module.write().unwrap();
    let reread = Module::from_bytes(&bytes).unwrap();
    let method = reread.find_method("Managed.Test.Entry", "Convert").unwrap();
    let method = method.get();
    assert_eq!(method.signature.params, vec![TypeSig::NATIVE_INT]);
    let body = method.body.as_ref().unwrap();
    assert!(body
        .instructions
        .iter()
        .any(|i| matches!(i.opcode, OpCode::Call)));
    // The string local survived the round trip.
    assert!(body.locals.contains(&TypeSig::STRING));
}

/// `null` lowers to `ldnull` as a bare `let` source, an assignment, and a
/// return source — matching a hand-built body opcode for opcode.
#[test]
fn null_literal_matches_hand_built() {
    let generated = hao::managed_body! {
        params(o: object),
        result: object,
        body {
            let a: object = null;
            o = a;
            return null;
        },
    };

    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::OBJECT);
        let a = e.declare_local(TypeSig::OBJECT);
        e.ldnull().stloc(a); // let a: object = null;
        e.ldloc(a).starg(0); // o = a;
        let done = e.label();
        e.ldnull().stloc(result); // return null; (store the slot...)
        e.branch(OpCode::Br, done); // ...then exit to the epilogue
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `Type::Field` reads/writes an in-module static field via `ldsfld`/`stsfld`,
/// resolved against the module from the bound `TypeSig`.
#[test]
fn static_field_matches_hand_built() {
    let mut module = test_module();
    let holder = module.add_static_class("App", "Holder").unwrap();
    let count = holder.add_field(Field::new(
        FieldFlags::Static | FieldFlags::Public,
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let holder_t = TypeDefOrRef::TypeDef(holder.clone());

    // `int Step(int v) { int cur = Holder.Count; Holder.Count = v; return cur; }`
    let generated = hao::managed_body! {
        module: &mut module,
        types { Holder: class(holder_t.clone()) },
        params(v: i32),
        result: i32 = 0,
        body {
            let cur: i32 = Holder::Count;
            Holder::Count = v;
            return cur;
        },
    }
    .unwrap();

    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::INT32);
        e.ldc_i4(0).stloc(result);
        let cur = e.declare_local(TypeSig::INT32);
        e.ldsfld(count.clone()).stloc(cur); // let cur = Holder::Count;
        e.ldarg(0).stsfld(count.clone()); // Holder::Count = v;
        let done = e.label();
        e.ldloc(cur).stloc(result); // return cur; (store slot...)
        e.branch(OpCode::Br, done); // ...then exit
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `x is T` (isinst) and `x as T` (unbox.any) lower to the same IL a hand-rolled
/// `Emitter` body would, carrying the corlib type token.
#[test]
fn isinst_and_unbox_match_hand_built() {
    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        params(o: object),
        result: i32 = 0,
        body {
            if o is i32 {
                let v: i32 = o as i32;
                result = v;
            }
            return;
        },
    }
    .unwrap();

    let int32 = MemberToken::from(module.corlib_type(SystemType::Int32).unwrap());
    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::INT32);
        e.ldc_i4(0).stloc(result);
        let done = e.label();
        e.ldarg(0).isinst(int32.clone());
        e.if_then(|e| {
            let v = e.declare_local(TypeSig::INT32);
            e.ldarg(0).unbox_any(int32.clone()).stloc(v);
            e.ldloc(v).stloc(result);
        });
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `let a: [object] = array(n);` (newarr) plus an object-array store that
/// auto-boxes an `int` value — the reflection-marshal shape — matches hand-built.
#[test]
fn array_alloc_and_autobox_match_hand_built() {
    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        params(n: i32),
        result: [object],
        body {
            let a: [object] = array(1);
            a[0] = n;
            return a;
        },
    }
    .unwrap();

    let object = MemberToken::from(module.corlib_type(SystemType::Object).unwrap());
    let int32 = MemberToken::from(module.corlib_type(SystemType::Int32).unwrap());
    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
        let done = e.label();
        let a = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
        e.ldc_i4(1).newarr(object).stloc(a); // array(1)
        e.ldloc(a).ldc_i4(0).ldarg(0).box_(int32).stelem_ref(); // a[0] = n (auto-box)
        e.ldloc(a).stloc(result); // return a;
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `typeof(T)` lowers to `ldtoken T; call Type.GetTypeFromHandle`, matching a
/// hand-rolled body.
#[test]
fn typeof_matches_hand_built() {
    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        result: object,
        body {
            let t: object = typeof(i32);
            return t;
        },
    }
    .unwrap();

    let int32 = MemberToken::from(module.corlib_type(SystemType::Int32).unwrap());
    let get_type_from_handle = module
        .import_well_known_method(WellKnownMethod::Type(TypeMethod::GetTypeFromHandle))
        .unwrap();
    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::OBJECT);
        let done = e.label();
        let t = e.declare_local(TypeSig::OBJECT);
        e.ldtoken(int32).call(get_type_from_handle).stloc(t); // typeof(i32)
        e.ldloc(t).stloc(result);
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `init_array(arr, Type::Field)` lowers to `ldloc arr; ldtoken Type::Field; call
/// RuntimeHelpers.InitializeArray` — the array-initializer decrypt-stub shape.
#[test]
fn init_array_matches_hand_built() {
    let mut module = test_module();
    let holder = module.add_static_class("App", "Holder").unwrap();
    let data = holder.add_field(Field::new(
        FieldFlags::Static | FieldFlags::Assembly,
        "Data",
        FieldSig {
            ty: TypeSig::byte_array(),
        },
    ));
    let holder_t = TypeDefOrRef::TypeDef(holder.clone());

    let generated = hao::managed_body! {
        module: &mut module,
        types { Holder: class(holder_t.clone()) },
        params(buf: [u8]),
        result: (),
        body {
            init_array(buf, Holder::Data);
            return;
        },
    }
    .unwrap();

    let init_array = module
        .import_well_known_method(WellKnownMethod::RuntimeHelpers(
            RuntimeHelpersMethod::InitializeArray,
        ))
        .unwrap();
    let expected = Emitter::build(|e| {
        let done = e.label();
        e.ldarg(0).ldtoken(data.clone()).call(init_array);
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// `boxed_params()` builds the reflection-invoke `object[]` of boxed params,
/// matching the hand-rolled stub shape (`newarr object` + per-param
/// `dup; ldc.i4 i; ldarg i; box; stelem.ref`).
#[test]
fn boxed_params_matches_hand_built() {
    let mut module = test_module();
    let generated = hao::managed_body! {
        module: &mut module,
        params(x: i32, y: i32),
        result: [object],
        body {
            let a: [object] = boxed_params();
            return a;
        },
    }
    .unwrap();

    let object = MemberToken::from(module.corlib_type(SystemType::Object).unwrap());
    let int32 = MemberToken::from(module.corlib_type(SystemType::Int32).unwrap());
    let expected = Emitter::build(|e| {
        let result = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
        let done = e.label();
        let a = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
        e.ldc_i4(2).newarr(object);
        e.dup().ldc_i4(0).ldarg(0).box_(int32.clone()).stelem_ref();
        e.dup().ldc_i4(1).ldarg(1).box_(int32.clone()).stelem_ref();
        e.stloc(a);
        e.ldloc(a).stloc(result); // return a;
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ldloc(result).ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// The Rust type bound to the in-module `Game.Widget`.
#[derive(hao::dotnet::bind::DotnetObject)]
#[dotnet(name = "Game.Widget")]
#[allow(dead_code)]
struct Widget {
    #[dotnet(rename = "Count")]
    count: i32,
}

/// `&obj.Field` lowers to `ldflda` against the resolved field token, where the
/// plain field read `obj.Field` would emit `ldfld`.
#[test]
fn field_addr_matches_hand_built() {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    hao::dotnet_class! { &mut module =>
        class "Game".Widget {
            field Count: i32;
        }
    }
    .unwrap();

    // `void Touch(Game.Widget w) { ref int p = ref w.Count; }` — the field address.
    let generated = hao::managed_body! {
        module: &mut module,
        params(w: bind(Widget)),
        result: (),
        body {
            let p: &i32 = &w.Count;
            return;
        },
    }
    .unwrap();

    let count = module.find_field("Game.Widget", "Count").unwrap();
    let expected = Emitter::build(|e| {
        let p = e.declare_local(TypeSig::ByRef(Box::new(TypeSig::INT32)));
        e.ldarg(0).ldflda(count.clone()).stloc(p); // &w.Count
        let done = e.label();
        e.branch(OpCode::Br, done);
        e.mark(done);
        e.ret();
    });

    assert_eq!(generated.locals, expected.locals);
    assert_eq!(generated.instructions, expected.instructions);
}

/// A shadowing `let` reads the previous binding on its right-hand side, as in
/// Rust: `let y = y + x;` loads the first `y`, then stores into a new local.
#[test]
fn shadowing_let_reads_the_previous_binding() {
    let body = hao::managed_body! {
        params(x: i32),
        result: i32,
        body {
            let y: i32 = x + x;
            let y: i32 = y + x;
            return y;
        },
    };
    let ops: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
    // x (argument 0) + x -> first y (local 1); first y + x -> second y (local 2).
    let second = [
        OpCode::Stloc_1,
        OpCode::Ldloc_1,
        OpCode::Ldarg_0,
        OpCode::Add,
        OpCode::Stloc_2,
    ];
    assert!(
        ops.windows(second.len()).any(|w| w == second),
        "the shadowing let must read the first y: {ops:?}"
    );
}

/// `Name<Args> = <generic method>` imports the method instantiated (a
/// `MethodSpec`), so `IndexOf(..)` calls `Array.IndexOf<int>`.
#[test]
fn generic_method_import_instantiates_a_method_spec() {
    use hao::dotnet::il::{MemberToken, Operand};
    use hao::prelude::well_known::ArrayMethod;
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { IndexOf<i32> = ArrayMethod::IndexOf; }
        params(xs: [i32], x: i32),
        result: i32,
        body { result = IndexOf(xs, x); },
    }
    .unwrap();
    let spec = body
        .instructions
        .iter()
        .find_map(|i| match &i.operand {
            Operand::Token(MemberToken::MethodSpec(s)) => Some(s.clone()),
            _ => None,
        })
        .expect("a MethodSpec call");
    assert_eq!(spec.get().instantiation, vec![TypeSig::INT32]);
}

/// A value-type group (`List<T>.Enumerator`, a nested struct) types its locals
/// `valuetype`, so an instance call loads the receiver's address (`ldloca`).
#[test]
fn value_type_group_receiver_is_passed_by_address() {
    use hao::prelude::well_known::{
        ListEnumeratorMethod, ListNestedType, ListTMethod, SystemCollectionsGenericType,
    };
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::GetEnumerator,
            }
            class Enumerator<i32> = ListNestedType::Enumerator { ListEnumeratorMethod::MoveNext }
        }
        result: bool,
        body {
            let l: List<i32> = new List<i32>();
            let it: Enumerator<i32> = l.GetEnumerator();
            return it.MoveNext();
        },
    }
    .unwrap();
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

/// `char`/`u32` locals declare `char`/`uint`, and a `[char]` element is read
/// and written as a 16-bit code unit (`ldelem.u2` / `stelem.i2`).
#[test]
fn char_and_u32_locals_and_char_arrays() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        result: i32,
        body {
            let a: [char] = array(2);
            let c: char = 65;
            a[0] = c;
            let first: char = a[0];
            let n: u32 = 7;
            let total: i32 = first + n;
            return total;
        },
    }
    .unwrap();
    assert!(body.locals.contains(&TypeSig::CHAR));
    assert!(body.locals.contains(&TypeSig::Primitive(PrimitiveType::U4)));
    let ops: Vec<_> = body.instructions.iter().map(|i| i.opcode).collect();
    assert!(ops.contains(&OpCode::Stelem_I2), "{ops:?}");
    assert!(ops.contains(&OpCode::Ldelem_U2), "{ops:?}");
}

/// A local may take the name of a method or type the body uses: later calls
/// and declarations still reach the import.
#[test]
#[allow(non_snake_case)]
fn a_local_named_like_an_import_does_not_hide_it() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            type Ty = SystemType::Type;
            static to_string = MarshalMethod::PtrToStringAuto;
            static get_type = TypeMethod::GetTypeStatic;
        },
        params(p: nint),
        result: (),
        body {
            let to_string: string = to_string(p);
            let again: string = to_string(p);
            let Ty: Ty = get_type(to_string);
            let other: Ty = get_type(again);
            _ = other;
            _ = Ty;
        },
    }
    .unwrap();
    let calls = body
        .instructions
        .iter()
        .filter(|i| i.opcode == OpCode::Call)
        .count();
    assert_eq!(calls, 4);
}

/// Parameters are read and written in place (`ldarg`/`starg`/`ldarga`): the
/// body declares no local copies of them.
#[test]
fn params_are_used_in_place() {
    let body = hao::managed_body! {
        params(a: i32, b: i32),
        result: i32,
        body {
            a += b;
            return a;
        },
    };
    assert_eq!(body.locals, [TypeSig::INT32], "only the result slot");
    let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
    assert_eq!(
        opcodes[..5],
        [
            OpCode::Ldarg_0,
            OpCode::Ldarg_1,
            OpCode::Add,
            OpCode::Starg_S,
            OpCode::Ldarg_0,
        ]
    );
}

/// `Type::Field` on an imported BCL type reads the catalog's static field
/// through a member reference.
#[test]
fn static_field_of_an_imported_type() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { class SystemType::String; }
        result: string,
        body {
            return String::Empty;
        },
    }
    .unwrap();
    let load = body
        .instructions
        .iter()
        .find(|i| i.opcode == OpCode::Ldsfld)
        .expect("an ldsfld");
    let Operand::Token(field) = &load.operand else {
        panic!("ldsfld without a token: {load:?}");
    };
    assert_eq!(field.display_name(), "System.String::Empty");
}

/// Arrays and generic instances are type tokens too: `array(n)` of arrays,
/// casts, `is` and `typeof` name them through a type specification.
#[test]
fn constructed_types_are_type_tokens() {
    use hao::prelude::well_known::SystemCollectionsGenericType;
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import { type List = SystemCollectionsGenericType::List_1; }
        params(o: object, n: i32),
        result: object,
        body {
            let jagged: [[i32]] = array(n);
            _ = jagged;
            if o is [i32] {
                let ints: [i32] = o as! [i32];
                _ = ints;
            }
            let ty: object = typeof(List<i32>);
            _ = ty;
            let list: List<i32> = o as! List<i32>;
            return list;
        },
    }
    .unwrap();
    let token_of = |opcode: OpCode| {
        let instruction = body
            .instructions
            .iter()
            .find(|i| i.opcode == opcode)
            .unwrap_or_else(|| panic!("no {opcode:?}"));
        match &instruction.operand {
            Operand::Token(token) => token.display_name(),
            other => panic!("{opcode:?} without a token: {other:?}"),
        }
    };
    assert_eq!(token_of(OpCode::Newarr), "System.Int32[]");
    assert_eq!(token_of(OpCode::Isinst), "System.Int32[]");
    assert_eq!(
        token_of(OpCode::Ldtoken),
        "System.Collections.Generic.List`1<System.Int32>"
    );
}
