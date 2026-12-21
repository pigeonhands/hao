//! `System.Type` values: `typeof`, `GetType()`, their names and predicates,
//! generic definitions and instances, and `Activator`, as .NET 9 gives them.
//!
//! ```csharp
//! namespace Game.Models {
//!   public interface IThing { }
//!   public class Base { }  public class Derived : Base, IThing { public int made = 7; }
//!   public class Outer { public class Inner { } }
//!   public class Box<T> { }  public struct Point { }  public enum Color { Red }
//! }
//! ```

mod common_structs;

use common_structs::{thrown, Fixture};
use hao::dotnet::entries::{InterfaceImpl, MethodSpec, TypeSpec};
use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    ActivatorMethod, DictionaryTMethod, MemberInfoMethod, ObjectMethod, StringMethod, SystemType,
    TypeMethod as T,
};
use hao::prelude::*;
use hao_vm::{Value, VmError};

struct Types {
    thing: Entry<TypeDef>,
    base: Entry<TypeDef>,
    derived: Entry<TypeDef>,
    derived_ctor: Entry<Method>,
    made: Entry<Field>,
    inner: Entry<TypeDef>,
    boxed: Entry<TypeDef>,
    point: Entry<TypeDef>,
    color: Entry<TypeDef>,
}

fn constructor(
    ty: &Entry<TypeDef>,
    base_ctor: MemberToken,
    body: impl FnOnce(&mut Emitter),
) -> Entry<Method> {
    ty.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).call(base_ctor);
            body(e);
            e.ret();
        })),
    )
}

fn types(f: &mut Fixture) -> Types {
    let module = &mut f.module;
    let object = module.corlib_type(SystemType::Object).unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let enum_base = module.corlib_type(SystemType::Enum).unwrap();
    let object_ctor = module.import_well_known_method(ObjectMethod::Ctor).unwrap();
    let ns = "Game.Models";
    let thing = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        ns,
        "IThing",
        None,
    ));
    let base = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ns,
        "Base",
        Some(object.clone()),
    ));
    let base_ctor = constructor(&base, object_ctor.clone(), |_| {});
    let derived = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ns,
        "Derived",
        Some(TypeDefOrRef::TypeDef(base.clone())),
    ));
    derived.get_mut().interfaces.push(InterfaceImpl {
        interface: TypeDefOrRef::TypeDef(thing.clone()),
        custom_attributes: Vec::new(),
    });
    let made = derived.add_field(Field::new(
        FieldFlags::Public,
        "made",
        FieldSig::new(TypeSig::INT32),
    ));
    let derived_ctor = {
        let made = made.clone();
        constructor(&derived, MemberToken::Method(base_ctor), move |e| {
            e.ldarg(0).ldc_i4(7).stfld(made);
        })
    };
    let outer = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ns,
        "Outer",
        Some(object.clone()),
    ));
    let inner = outer.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object.clone()),
    ));
    let boxed = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ns,
        "Box`1",
        Some(object),
    ));
    boxed.add_generic_param(GenericParam::new(0, "T"));
    constructor(&boxed, object_ctor, |_| {});
    let point = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        ns,
        "Point",
        Some(value_type),
    ));
    let color = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        ns,
        "Color",
        Some(enum_base),
    ));
    Types {
        thing,
        base,
        derived,
        derived_ctor,
        made,
        inner,
        boxed,
        point,
        color,
    }
}

fn def(ty: &Entry<TypeDef>) -> TypeDefOrRef {
    TypeDefOrRef::TypeDef(ty.clone())
}

fn spec(signature: TypeSig) -> TypeDefOrRef {
    TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature,
        custom_attributes: Vec::new(),
    }))
}

/// `Box<int>`.
fn box_of_int(types: &Types) -> TypeDefOrRef {
    spec(TypeSig::GenericInst {
        generic: Box::new(TypeSig::Class(def(&types.boxed))),
        args: vec![TypeSig::INT32],
    })
}

/// Pushes `typeof(ty)`.
fn type_of(f: &mut Fixture, e: &mut Emitter, ty: TypeDefOrRef) {
    let from_handle = f.method(T::GetTypeFromHandle);
    e.ldtoken(ty).call(from_handle);
}

/// Calls the instance member `method` on the `Type` on the stack.
fn member(f: &mut Fixture, e: &mut Emitter, method: T) {
    let token = f.method(method);
    e.callvirt(token);
}

fn text(value: Result<Value, VmError>) -> Option<String> {
    match value {
        Ok(Value::Str(text)) => Some(text.to_string()),
        Err(VmError::Unresolved(_)) => None,
        other => panic!("not a string: {other:?}"),
    }
}

fn truth(value: Result<Value, VmError>) -> Option<bool> {
    match value {
        Ok(Value::I32(n)) => Some(n != 0),
        Err(VmError::Unresolved(_)) => None,
        other => panic!("not a bool: {other:?}"),
    }
}

/// A type, then its `Name`, `FullName`, `Namespace` and `ToString()`.
type NameCase<'a> = (
    TypeDefOrRef,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    &'a str,
);

/// Emits the IL that pushes a value.
type PushValue<'a> = Box<dyn Fn(&mut Fixture, &mut Emitter) + 'a>;

#[test]
fn names_follow_reflection() {
    let mut f = Fixture::new();
    let types = types(&mut f);
    let list = f
        .module
        .corlib_type(hao::prelude::well_known::SystemCollectionsGenericType::List_1)
        .unwrap();
    let list_of_int = spec(TypeSig::GenericInst {
        generic: Box::new(TypeSig::Class(list)),
        args: vec![TypeSig::INT32],
    });
    let int = f.token_of(SystemType::Int32);
    let cases: Vec<NameCase> = vec![
        (
            def(&types.base),
            "Base",
            Some("Game.Models.Base"),
            Some("Game.Models"),
            "Game.Models.Base",
        ),
        (
            def(&types.inner),
            "Inner",
            Some("Game.Models.Outer+Inner"),
            Some("Game.Models"),
            "Game.Models.Outer+Inner",
        ),
        (
            def(&types.boxed),
            "Box`1",
            Some("Game.Models.Box`1"),
            Some("Game.Models"),
            "Game.Models.Box`1[T]",
        ),
        // A constructed generic's FullName carries assembly versions: unknown.
        (
            box_of_int(&types),
            "Box`1",
            None,
            Some("Game.Models"),
            "Game.Models.Box`1[System.Int32]",
        ),
        (
            list_of_int,
            "List`1",
            None,
            Some("System.Collections.Generic"),
            "System.Collections.Generic.List`1[System.Int32]",
        ),
        (
            int.clone(),
            "Int32",
            Some("System.Int32"),
            Some("System"),
            "System.Int32",
        ),
        (
            spec(TypeSig::SzArray(Box::new(TypeSig::INT32))),
            "Int32[]",
            Some("System.Int32[]"),
            Some("System"),
            "System.Int32[]",
        ),
        (
            spec(TypeSig::SzArray(Box::new(TypeSig::Class(def(&types.base))))),
            "Base[]",
            Some("Game.Models.Base[]"),
            Some("Game.Models"),
            "Game.Models.Base[]",
        ),
    ];
    for (ty, name, full_name, namespace, to_string) in cases {
        let ask = |f: &mut Fixture, method: T| {
            let ty = ty.clone();
            text(f.run(TypeSig::STRING, |f, e| {
                type_of(f, e, ty);
                member(f, e, method);
                e.ret();
            }))
        };
        assert_eq!(
            ask(&mut f, T::GetName).as_deref(),
            Some(name),
            "{to_string} Name"
        );
        assert_eq!(
            ask(&mut f, T::GetFullName).as_deref(),
            full_name,
            "{to_string} FullName"
        );
        assert_eq!(
            ask(&mut f, T::GetNamespace).as_deref(),
            namespace,
            "{to_string} Namespace"
        );
        assert_eq!(
            ask(&mut f, T::ToString).as_deref(),
            Some(to_string),
            "{to_string} ToString"
        );
    }
    // `MemberInfo.Name`, as `GetType().Name` compiles, and string concatenation.
    let value = f.run(TypeSig::STRING, |f, e| {
        let name = f.method(MemberInfoMethod::GetName);
        let concat = f.method(StringMethod::ConcatObj);
        type_of(f, e, def(&types.inner));
        e.callvirt(name);
        e.op(OpCode::Pop);
        type_of(f, e, box_of_int(&types));
        e.call(concat).ret();
    });
    assert_eq!(
        text(value).as_deref(),
        Some("Game.Models.Box`1[System.Int32]")
    );
}

#[test]
fn get_type_knows_each_kind_of_value() {
    let mut f = Fixture::new();
    let types = types(&mut f);
    let equal = f.method(T::op_Equality);
    let get_type = f.method(ObjectMethod::GetType);
    // new Derived().GetType() == typeof(Derived)
    let cases: Vec<(&str, PushValue, TypeDefOrRef)> = vec![
        (
            "Derived",
            Box::new(|_, e| {
                e.newobj(MemberToken::Method(types.derived_ctor.clone()));
            }),
            def(&types.derived),
        ),
        (
            "Box<int>",
            Box::new(|_, e| {
                let ctor = hao::dotnet::entries::MemberRef {
                    parent: hao::dotnet::entries::MemberRefParent::TypeSpec(Entry::new(TypeSpec {
                        signature: TypeSig::GenericInst {
                            generic: Box::new(TypeSig::Class(def(&types.boxed))),
                            args: vec![TypeSig::INT32],
                        },
                        custom_attributes: Vec::new(),
                    })),
                    name: ".ctor".into(),
                    signature: MemberRefSig::Method(MethodSig::new_instance(TypeSig::VOID, vec![])),
                    custom_attributes: Vec::new(),
                };
                e.newobj(MemberToken::MemberRef(Entry::new(ctor)));
            }),
            box_of_int(&types),
        ),
        (
            "string",
            Box::new(|_, e| {
                e.ldstr("s");
            }),
            f.token_of(SystemType::String),
        ),
        (
            "boxed int",
            Box::new(|f, e| {
                let int = f.token_of(SystemType::Int32);
                e.ldc_i4(5).box_(int);
            }),
            f.token_of(SystemType::Int32),
        ),
        (
            "int[]",
            Box::new(|f, e| {
                let int = f.token_of(SystemType::Int32);
                e.ldc_i4(2).newarr(int);
            }),
            spec(TypeSig::SzArray(Box::new(TypeSig::INT32))),
        ),
    ];
    for (label, push, want) in cases {
        let value = f.run(TypeSig::BOOL, |f, e| {
            push(f, e);
            e.callvirt(get_type.clone());
            type_of(f, e, want);
            e.call(equal.clone()).ret();
        });
        assert_eq!(truth(value), Some(true), "{label}");
    }
    let value = f.run(TypeSig::OBJECT, |_, e| {
        e.ldnull().callvirt(get_type.clone()).ret();
    });
    assert_eq!(thrown(value), "System.NullReferenceException");
}

#[test]
fn predicates_and_assignability() {
    let mut f = Fixture::new();
    let types = types(&mut f);
    let object = f.token_of(SystemType::Object);
    let flag = |f: &mut Fixture, ty: TypeDefOrRef, method: T| {
        truth(f.run(TypeSig::BOOL, |f, e| {
            type_of(f, e, ty);
            member(f, e, method);
            e.ret();
        }))
    };
    assert_eq!(
        flag(&mut f, def(&types.point), T::GetIsValueType),
        Some(true)
    );
    assert_eq!(flag(&mut f, def(&types.point), T::GetIsSealed), Some(true));
    assert_eq!(flag(&mut f, def(&types.point), T::GetIsClass), Some(false));
    assert_eq!(flag(&mut f, def(&types.color), T::GetIsEnum), Some(true));
    assert_eq!(
        flag(&mut f, def(&types.thing), T::GetIsInterface),
        Some(true)
    );
    assert_eq!(
        flag(&mut f, def(&types.thing), T::GetIsAbstract),
        Some(true)
    );
    assert_eq!(flag(&mut f, def(&types.base), T::GetIsClass), Some(true));
    assert_eq!(
        flag(&mut f, def(&types.boxed), T::GetIsGenericTypeDefinition),
        Some(true)
    );
    assert_eq!(
        flag(&mut f, box_of_int(&types), T::GetIsGenericType),
        Some(true)
    );
    assert_eq!(
        flag(&mut f, box_of_int(&types), T::GetIsGenericTypeDefinition),
        Some(false)
    );
    let int = f.token_of(SystemType::Int32);
    assert_eq!(flag(&mut f, int.clone(), T::GetIsValueType), Some(true));

    let pair = |f: &mut Fixture, left: TypeDefOrRef, method: T, right: TypeDefOrRef| {
        truth(f.run(TypeSig::BOOL, |f, e| {
            type_of(f, e, left);
            type_of(f, e, right);
            member(f, e, method);
            e.ret();
        }))
    };
    // As measured: Base.IsAssignableFrom(Derived) True, the reverse False,
    // IThing.IsAssignableFrom(Derived) True, object.IsAssignableFrom(int) True.
    assert_eq!(
        pair(
            &mut f,
            def(&types.base),
            T::IsAssignableFrom,
            def(&types.derived)
        ),
        Some(true)
    );
    assert_eq!(
        pair(
            &mut f,
            def(&types.derived),
            T::IsAssignableFrom,
            def(&types.base)
        ),
        Some(false)
    );
    assert_eq!(
        pair(
            &mut f,
            def(&types.thing),
            T::IsAssignableFrom,
            def(&types.derived)
        ),
        Some(true)
    );
    assert_eq!(
        pair(
            &mut f,
            def(&types.base),
            T::IsAssignableFrom,
            def(&types.base)
        ),
        Some(true)
    );
    assert_eq!(
        pair(&mut f, object.clone(), T::IsAssignableFrom, int),
        Some(true)
    );
    // Derived.IsSubclassOf(Base) True, Base.IsSubclassOf(Base) False,
    // Derived.IsSubclassOf(IThing) False, Derived.IsSubclassOf(object) True.
    assert_eq!(
        pair(
            &mut f,
            def(&types.derived),
            T::IsSubclassOf,
            def(&types.base)
        ),
        Some(true)
    );
    assert_eq!(
        pair(&mut f, def(&types.base), T::IsSubclassOf, def(&types.base)),
        Some(false)
    );
    assert_eq!(
        pair(
            &mut f,
            def(&types.derived),
            T::IsSubclassOf,
            def(&types.thing)
        ),
        Some(false)
    );
    assert_eq!(
        pair(&mut f, def(&types.derived), T::IsSubclassOf, object.clone()),
        Some(true)
    );
    // BaseType: Derived's is Base, an interface's is null.
    let value = f.run(TypeSig::BOOL, |f, e| {
        type_of(f, e, def(&types.derived));
        member(f, e, T::GetBaseType);
        type_of(f, e, def(&types.base));
        let equal = f.method(T::op_Equality);
        e.call(equal).ret();
    });
    assert_eq!(truth(value), Some(true));
    let value = f.run(TypeSig::OBJECT, |f, e| {
        type_of(f, e, def(&types.thing));
        member(f, e, T::GetBaseType);
        e.ret();
    });
    assert_eq!(value.ok(), Some(Value::Null));
    // IsInstanceOfType: an instance True, null False.
    for (push_null, want) in [(false, true), (true, false)] {
        let value = f.run(TypeSig::BOOL, |f, e| {
            type_of(f, e, def(&types.base));
            if push_null {
                e.ldnull();
            } else {
                e.newobj(MemberToken::Method(types.derived_ctor.clone()));
            }
            member(f, e, T::IsInstanceOfType);
            e.ret();
        });
        assert_eq!(truth(value), Some(want), "null {push_null}");
    }
}

#[test]
fn generic_definitions_and_instances() {
    let mut f = Fixture::new();
    let types = types(&mut f);
    let type_sig = TypeSig::Class(f.token_of(SystemType::Type));
    let type_token = f.token_of(SystemType::Type);
    let equal = f.method(T::op_Equality);
    // typeof(Box<>).MakeGenericType(typeof(int)) == typeof(Box<int>)
    let value = f.run(TypeSig::BOOL, |f, e| {
        type_of(f, e, def(&types.boxed));
        let arguments = e.declare_local(TypeSig::SzArray(Box::new(type_sig.clone())));
        e.ldc_i4(1).newarr(type_token.clone()).stloc(arguments);
        e.ldloc(arguments).ldc_i4(0);
        let int = f.token_of(SystemType::Int32);
        type_of(f, e, int);
        e.op(OpCode::Stelem_Ref).ldloc(arguments);
        member(f, e, T::MakeGenericType);
        type_of(f, e, box_of_int(&types));
        e.call(equal.clone()).ret();
    });
    assert_eq!(truth(value), Some(true));
    // typeof(Box<int>).GetGenericTypeDefinition() == typeof(Box<>), and its
    // argument is int.
    let value = f.run(TypeSig::BOOL, |f, e| {
        type_of(f, e, box_of_int(&types));
        member(f, e, T::GetGenericTypeDefinition);
        type_of(f, e, def(&types.boxed));
        e.call(equal.clone()).ret();
    });
    assert_eq!(truth(value), Some(true));
    let value = f.run(TypeSig::STRING, |f, e| {
        type_of(f, e, box_of_int(&types));
        member(f, e, T::GetGenericArguments);
        e.ldc_i4(0).op(OpCode::Ldelem_Ref);
        member(f, e, T::ToString);
        e.ret();
    });
    assert_eq!(text(value).as_deref(), Some("System.Int32"));
    // Not a definition: InvalidOperationException; the wrong arity:
    // ArgumentException.
    let value = f.run(TypeSig::OBJECT, |f, e| {
        type_of(f, e, def(&types.base));
        member(f, e, T::GetGenericTypeDefinition);
        e.ret();
    });
    assert_eq!(thrown(value), "System.InvalidOperationException");
    let value = f.run(TypeSig::OBJECT, |f, e| {
        type_of(f, e, def(&types.boxed));
        e.ldc_i4(0).newarr(type_token.clone());
        member(f, e, T::MakeGenericType);
        e.ret();
    });
    assert_eq!(thrown(value), "System.ArgumentException");
}

#[test]
fn typeof_a_type_parameter_is_its_argument() {
    // static string Name<T>() => typeof(T).ToString();  Name<int>()
    let mut f = Fixture::new();
    let from_handle = f.method(T::GetTypeFromHandle);
    let to_string = f.method(T::ToString);
    let holder = f
        .module
        .types
        .iter()
        .find(|t| t.get().name == "Holder")
        .unwrap()
        .clone();
    let generic = holder.add_method({
        let mut method =
            Method::public_static("Name", MethodSig::new_static(TypeSig::STRING, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ldtoken(spec(TypeSig::MVar(0)))
                        .call(from_handle)
                        .callvirt(to_string)
                        .ret();
                }));
        method.signature.generic_param_count = 1;
        method
    });
    generic.add_generic_param(GenericParam::new(0, "T"));
    let call = MemberToken::MethodSpec(Entry::new(MethodSpec {
        method: MethodDefOrRef::Method(generic),
        instantiation: vec![TypeSig::INT32],
        custom_attributes: Vec::new(),
    }));
    let value = f.run(TypeSig::STRING, |_, e| {
        e.call(call).ret();
    });
    assert_eq!(text(value).as_deref(), Some("System.Int32"));
}

#[test]
fn a_type_keys_a_dictionary() {
    // var d = new Dictionary<Type, int>(); d.Add(typeof(Base), 3); return d[typeof(Base)];
    let mut f = Fixture::new();
    let types = types(&mut f);
    let type_sig = TypeSig::Class(f.token_of(SystemType::Type));
    let args = [type_sig, TypeSig::INT32];
    let new = f
        .module
        .import_well_known_method_generic(DictionaryTMethod::New, &args, &[])
        .unwrap();
    let add = f
        .module
        .import_well_known_method_generic(DictionaryTMethod::Add, &args, &[])
        .unwrap();
    let get = f
        .module
        .import_well_known_method_generic(DictionaryTMethod::GetItem, &args, &[])
        .unwrap();
    let value = f.run(TypeSig::INT32, |f, e| {
        e.newobj(new);
        e.op(OpCode::Dup);
        type_of(f, e, def(&types.base));
        e.ldc_i4(3).callvirt(add);
        type_of(f, e, def(&types.base));
        e.callvirt(get).ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(3)));
}

#[test]
fn activator_runs_the_parameterless_constructor() {
    let mut f = Fixture::new();
    let types = types(&mut f);
    let create = f.method(ActivatorMethod::CreateInstanceType);
    // ((Derived)Activator.CreateInstance(typeof(Derived))).made
    let value = f.run(TypeSig::INT32, |f, e| {
        type_of(f, e, def(&types.derived));
        e.call(create.clone())
            .castclass(def(&types.derived))
            .ldfld(types.made.clone())
            .ret();
    });
    assert_eq!(value.ok(), Some(Value::I32(7)));
    // Activator.CreateInstance(typeof(Point)) is a boxed default, not null.
    let value = f.run(TypeSig::BOOL, |f, e| {
        type_of(f, e, def(&types.point));
        e.call(create.clone()).ldnull().op(OpCode::Cgt_Un).ret();
    });
    assert_eq!(truth(value), Some(true));
}
