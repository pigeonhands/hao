//! `System.Type` values: `Object.GetType()`, the members of `Type` (its
//! names, equality, the `Is*` predicates, generic arguments and definitions,
//! assignability), `MemberInfo.Name` on a type, and `Activator.CreateInstance`.
//!
//! A member is a pure function of the type, so an unknown type gives an
//! unknown answer and the run goes on. What depends on another assembly's
//! metadata the VM doesn't load (a BCL type's interfaces, its base) is unknown
//! too. Reflection lookups (`GetMethod`, `GetField`, …) aren't modeled.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{ActivatorMethod, SystemType, TypeMethod};

use crate::emul::Emulator;
use crate::intrinsics::{Intrinsic, IntrinsicCall, Invoked, Thrown};
use crate::runtime_type::{BaseType, RuntimeType};
use crate::value::{BoxedType, FloatWidth, Value};

use super::super::exceptions;

/// A known answer, or the exception .NET throws.
type Outcome = Result<Value, SystemType>;

fn answer(outcome: Outcome) -> Option<Intrinsic> {
    Some(match outcome {
        Ok(value) => Intrinsic::Value(value),
        Err(exception) => Intrinsic::Threw(Thrown::new(exceptions::runtime(exception))),
    })
}

fn boolean(value: Option<bool>) -> Value {
    value.map_or(Value::Unknown, |b| Value::I32(b.into()))
}

fn text(value: Option<String>) -> Value {
    value.map_or(Value::Unknown, |text| Value::Str(text.into()))
}

fn type_value(ty: Option<RuntimeType>) -> Value {
    ty.map_or(Value::Unknown, Value::Type)
}

/// A `Type[]` of `types`.
fn type_array(types: Vec<Value>) -> Value {
    let element = RuntimeType::of_system(SystemType::Type).sig().clone();
    Value::array(Some(element), types)
}

/// The runtime type of `value`, as `GetType()` gives it; `None` where the VM
/// can't tell it (an `int` and a `bool` are both `I32` on the stack).
pub(crate) fn type_of(value: &Value) -> Option<RuntimeType> {
    match value {
        Value::Str(_) => RuntimeType::of(TypeSig::STRING),
        Value::Array(array) => {
            RuntimeType::of(TypeSig::SzArray(Box::new(array.borrow().elem.clone()?)))
        }
        Value::Object(object) => {
            let object = object.borrow();
            let def = RuntimeType::of_token(&TypeDefOrRef::TypeDef(object.ty.clone()))?;
            if object.type_args.is_empty() {
                // A generic type's instance always carries its arguments.
                return (!def.is_generic_definition()).then_some(def);
            }
            RuntimeType::of(TypeSig::GenericInst {
                generic: Box::new(def.sig().clone()),
                args: object.type_args.clone(),
            })
        }
        Value::Boxed(boxed) => match (&boxed.ty, &boxed.value) {
            (_, inner @ Value::Object(_)) => type_of(inner),
            (BoxedType::Primitive(p), _) => RuntimeType::of(TypeSig::Primitive(*p)),
            (BoxedType::ValueType(ty), _) => RuntimeType::of_token(ty),
        },
        Value::Bcl(value) => Some(RuntimeType::of_system(value.system_type())),
        Value::F64(_, FloatWidth::R8) => Some(RuntimeType::of_system(SystemType::Double)),
        Value::F64(_, FloatWidth::R4) => Some(RuntimeType::of_system(SystemType::Single)),
        Value::Native(_) => {
            if let Some(delegate) = crate::interp::delegate_of(value) {
                return RuntimeType::of_token(delegate.delegate_type.as_ref()?);
            }
            let exception = exceptions::exception_of(value)?;
            Some(RuntimeType::of_well_known(exception.ty))
        }
        // `GetType()` of a `Type` is the runtime's internal `RuntimeType`.
        Value::Type(_)
        | Value::Unknown
        | Value::Null
        | Value::I32(_)
        | Value::I64(_)
        | Value::Encoding(_)
        | Value::ElemRef(..)
        | Value::FieldRef(..)
        | Value::LocalRef(_)
        | Value::ArgRef(_)
        | Value::BoxRef(_)
        | Value::BytePtr(..)
        | Value::TypedRef(_)
        | Value::StaticRef(_) => None,
    }
}

/// `Object.GetType()`: `null` throws.
pub(super) fn get_type(emu: &mut Emulator) -> Option<Intrinsic> {
    let receiver = emu.pop();
    match receiver {
        Value::Null => answer(Err(SystemType::NullReferenceException)),
        receiver => answer(Ok(type_value(type_of(&receiver)))),
    }
}

/// Whether two `Type`s (or `null`s) are the same type.
fn same_type(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Type(a), Value::Type(b)) => Some(a == b),
        (Value::Null, Value::Null) => Some(true),
        (Value::Type(_), Value::Null) | (Value::Null, Value::Type(_)) => Some(false),
        _ => None,
    }
}

/// `left.IsAssignableFrom(right)`: the same type, `object`, an array for
/// `System.Array`, or an in-module type that is, derives from or implements
/// `left`. Another assembly's type's ancestors aren't loaded: unknown.
fn assignable_from(left: &RuntimeType, right: &RuntimeType) -> Option<bool> {
    let left_token = left.token();
    if left == right || left_token.is_system_type(SystemType::Object) {
        return Some(true);
    }
    if right.is_array() {
        // Arrays also implement generic interfaces and are covariant.
        return left_token.is_system_type(SystemType::Array).then_some(true);
    }
    derives(right, left)
}

/// Whether `ty`'s definition is, derives from or implements `target`, by the
/// same walk `isinst` uses.
fn derives(ty: &RuntimeType, target: &RuntimeType) -> Option<bool> {
    let def = ty.definition()?;
    let stand_in = Value::Object(std::rc::Rc::new(std::cell::RefCell::new(
        crate::value::ObjectState::new(def),
    )));
    crate::interp::instance_of(&stand_in, &target.token())
}

/// `left.IsSubclassOf(right)`: up `left`'s base types, not counting itself.
fn subclass_of(left: &RuntimeType, right: &RuntimeType) -> Option<bool> {
    let mut current = left.base_type();
    for _ in 0..64 {
        match current {
            BaseType::None => return Some(false),
            BaseType::Unknown => return None,
            BaseType::Type(base) if &base == right => return Some(true),
            BaseType::Type(base) => current = base.base_type(),
        }
    }
    None
}

/// The `Type`s of a `Type[]` argument, if all are known.
fn types_of(value: &Value) -> Option<Vec<RuntimeType>> {
    let Value::Array(array) = value else {
        return None;
    };
    array
        .borrow()
        .iter()
        .map(|item| match item {
            Value::Type(ty) => Some(ty.clone()),
            _ => None,
        })
        .collect()
}

/// A `Type` member.
pub(super) fn call(method: TypeMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    use TypeMethod as T;
    match method {
        // The handle of a type is its `Type`.
        T::GetTypeFromHandle => {
            let handle = emu.pop();
            return answer(Ok(match handle {
                ty @ Value::Type(_) => ty,
                _ => Value::Unknown,
            }));
        }
        T::op_Equality | T::op_Inequality => {
            let right = emu.pop();
            let left = emu.pop();
            let same = same_type(&left, &right);
            let same = if method == T::op_Inequality {
                same.map(|s| !s)
            } else {
                same
            };
            return answer(Ok(boolean(same)));
        }
        // Reflection over members, the assembly and name lookups: not modeled.
        T::GetMethodStr
        | T::GetMethodBF
        | T::GetMethodsBF
        | T::GetFieldsBF
        | T::GetFieldBF
        | T::GetTypeStatic
        | T::GetAssembly
        | T::GetEnumUnderlyingType
        | T::GetIsPrimitive
        | T::GetIsLayoutSequential
        | T::GetIsExplicitLayout
        | T::GetIsFunctionPointer
        | T::GetIsByRefLike => {
            return Some(Intrinsic::Unhandled);
        }
        _ => {}
    }
    let params = method.param_count() as usize;
    let args = emu.pop_many(params);
    let receiver = emu.pop();
    let ty = match receiver {
        Value::Type(ty) => ty,
        Value::Null => return answer(Err(SystemType::NullReferenceException)),
        _ => return answer(Ok(Value::Unknown)),
    };
    let arg_type = |index: usize| match args.get(index) {
        Some(Value::Type(other)) => Some(other.clone()),
        _ => None,
    };
    answer(Ok(match method {
        T::GetName => text(ty.name()),
        T::GetFullName => text(ty.full_name()),
        T::GetNamespace => text(ty.namespace()),
        T::ToString => text(ty.to_text()),
        // The runtime's hash of a type differs run to run.
        T::GetHashCode => Value::Unknown,
        T::EqualsType | T::EqualsObject => boolean(same_type(&Value::Type(ty), args.first()?)),
        T::GetBaseType => match ty.base_type() {
            BaseType::None => Value::Null,
            BaseType::Type(base) => Value::Type(base),
            BaseType::Unknown => Value::Unknown,
        },
        T::GetIsEnum => boolean(ty.is_enum()),
        T::GetIsValueType => boolean(ty.is_value_type()),
        T::GetIsClass => boolean(ty.is_class()),
        T::GetIsInterface => boolean(ty.is_interface()),
        T::GetIsAbstract => boolean(ty.is_abstract()),
        T::GetIsSealed => boolean(ty.is_sealed()),
        T::GetIsArray => boolean(Some(ty.is_array())),
        T::GetIsByRef => boolean(Some(matches!(ty.sig(), TypeSig::ByRef(_)))),
        T::GetIsPointer => boolean(Some(matches!(ty.sig(), TypeSig::Ptr(_)))),
        T::GetIsGenericType => boolean(Some(ty.is_generic())),
        T::GetIsGenericTypeDefinition => boolean(Some(ty.is_generic_definition())),
        T::GetElementType => ty.element().map_or(Value::Null, Value::Type),
        T::GetGenericTypeDefinition => match ty.sig() {
            TypeSig::GenericInst { generic, .. } => {
                type_value(RuntimeType::of((**generic).clone()))
            }
            _ if ty.is_generic_definition() => Value::Type(ty),
            _ => return answer(Err(SystemType::InvalidOperationException)),
        },
        T::GetGenericArguments => match ty.sig() {
            TypeSig::GenericInst { args, .. } => {
                let types: Option<Vec<Value>> = args
                    .iter()
                    .map(|arg| RuntimeType::of(arg.clone()).map(Value::Type))
                    .collect();
                types.map_or(Value::Unknown, type_array)
            }
            // A definition's arguments are its parameters, not modeled as types.
            _ if ty.is_generic_definition() => Value::Unknown,
            _ => type_array(Vec::new()),
        },
        T::MakeGenericType => {
            if !ty.is_generic_definition() {
                return answer(Err(SystemType::InvalidOperationException));
            }
            match args.first() {
                Some(Value::Null) => return answer(Err(SystemType::ArgumentNullException)),
                Some(array) => match types_of(array) {
                    Some(types) if types.len() != ty.generic_arity() => {
                        return answer(Err(SystemType::ArgumentException));
                    }
                    Some(types) => type_value(RuntimeType::of(TypeSig::GenericInst {
                        generic: Box::new(ty.sig().clone()),
                        args: types.iter().map(|t| t.sig().clone()).collect(),
                    })),
                    None => Value::Unknown,
                },
                None => return None,
            }
        }
        T::MakeArrayType => type_value(RuntimeType::of(TypeSig::SzArray(Box::new(
            ty.sig().clone(),
        )))),
        T::GetTypeHandle => Value::Type(ty),
        T::IsAssignableFrom => match args.first()? {
            Value::Null => Value::I32(0),
            _ => match arg_type(0) {
                Some(other) => boolean(assignable_from(&ty, &other)),
                None => Value::Unknown,
            },
        },
        T::IsSubclassOf => match args.first()? {
            Value::Null => return answer(Err(SystemType::ArgumentNullException)),
            _ => match arg_type(0) {
                Some(other) => boolean(subclass_of(&ty, &other)),
                None => Value::Unknown,
            },
        },
        T::IsInstanceOfType => match args.first()? {
            Value::Null => Value::I32(0),
            value => boolean(crate::interp::instance_of(value, &ty.token())),
        },
        T::GetTypeFromHandle
        | T::op_Equality
        | T::op_Inequality
        | T::GetMethodStr
        | T::GetMethodBF
        | T::GetMethodsBF
        | T::GetFieldsBF
        | T::GetFieldBF
        | T::GetTypeStatic
        | T::GetAssembly
        | T::GetEnumUnderlyingType
        | T::GetIsPrimitive
        | T::GetIsLayoutSequential
        | T::GetIsExplicitLayout
        | T::GetIsFunctionPointer
        | T::GetIsByRefLike => unreachable!("answered before the receiver"),
    }))
}

/// `MemberInfo.Name` of a `Type`; `None` for another member.
pub(crate) fn member_name(emu: &mut Emulator) -> Option<Intrinsic> {
    match emu.stack.last()? {
        Value::Type(_) => call(TypeMethod::GetName, emu),
        _ => Some(Intrinsic::Unhandled),
    }
}

/// `Activator.CreateInstance(type)` and `CreateInstance<T>()`: an in-module
/// class made with its parameterless constructor, a value type's default.
pub(crate) fn activator(method: ActivatorMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    let ty = match method {
        ActivatorMethod::CreateInstanceType => match call.emu.pop() {
            Value::Type(ty) => ty,
            Value::Null => {
                return Intrinsic::Threw(Thrown::new(exceptions::runtime(
                    SystemType::ArgumentNullException,
                )));
            }
            _ => return Intrinsic::Value(Value::Unknown),
        },
        ActivatorMethod::CreateInstanceT => match call.method_type_arg(0).and_then(RuntimeType::of)
        {
            Some(ty) => ty,
            None => return Intrinsic::Value(Value::Unknown),
        },
    };
    if ty.is_value_type() == Some(true) {
        return Intrinsic::Value(crate::value::Value::default_of(ty.sig()));
    }
    let Some(constructor) = parameterless_constructor(&ty) else {
        return Intrinsic::Value(Value::Unknown);
    };
    match call.construct(constructor, &[]) {
        Invoked::Value(object) => Intrinsic::Value(object),
        Invoked::Threw(thrown) => Intrinsic::Threw(thrown),
        Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => Intrinsic::Unevaluable,
    }
}

/// The parameterless constructor of an in-module class, as a token on the
/// type itself (on its instance, for a generic type's).
fn parameterless_constructor(ty: &RuntimeType) -> Option<MemberToken> {
    let def = ty.definition()?;
    let ctor = def
        .get()
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            m.name == ".ctor" && !m.is_static() && m.signature.params.is_empty()
        })?
        .clone();
    Some(ty.method_token(ctor))
}
