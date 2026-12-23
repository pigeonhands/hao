//! Calling a method through the runtime's reflective invoke with values
//! whose types are only known at run time.

use native::{StructValue, Type, Value};

use super::{
    native_value::{is_same_type, read_native, ValueStorage},
    NativeKind,
};
use crate::{Class, Error, Il2Cpp, Method, Object, Ptr, Result};

/// An argument or the result of [`Method::invoke_values`].
#[derive(Debug, Clone, PartialEq)]
pub enum InvokeValue {
    /// A value that is not an object: a number, a `bool`, a struct, an
    /// address. [`Value::Void`] is the result of a `void` method.
    Native(Value),
    /// A managed object, or null.
    Object(Object),
}

impl From<Value> for InvokeValue {
    fn from(value: Value) -> Self {
        Self::Native(value)
    }
}

impl From<Object> for InvokeValue {
    fn from(object: Object) -> Self {
        Self::Object(object)
    }
}

/// How the runtime's invoke takes one argument.
enum Argument {
    /// The address of a value, which is this far into the storage.
    Stored(usize),
    /// The object or the address itself.
    Itself(Ptr),
}

/// The arguments of one invoke. The values are all in the storage before an
/// address in it is taken.
struct InvokeArguments {
    storage: ValueStorage,
    arguments: Vec<Argument>,
}

impl InvokeArguments {
    fn new() -> Self {
        Self {
            storage: ValueStorage::new(0),
            arguments: Vec::new(),
        }
    }

    /// Adds `value` for a parameter of type `wanted`. A value of another
    /// type is given back as the reason it was refused.
    fn push(
        &mut self,
        value: &InvokeValue,
        wanted: &Type,
        kind: NativeKind,
    ) -> std::result::Result<(), String> {
        let argument = match (kind, value) {
            (NativeKind::Object, InvokeValue::Object(object)) => Argument::Itself(object.0),
            (NativeKind::Object, InvokeValue::Native(value)) => {
                return Err(format!("an object, not a {}", value.ty()))
            }
            (_, InvokeValue::Object(_)) => return Err(format!("a {wanted}, not an object")),
            (NativeKind::Address, InvokeValue::Native(Value::Ptr(address))) => {
                Argument::Itself(*address)
            }
            (_, InvokeValue::Native(value)) if is_same_type(&value.ty(), wanted) => {
                Argument::Stored(self.storage.push(value))
            }
            (_, InvokeValue::Native(value)) => {
                return Err(format!("a {wanted}, not a {}", value.ty()))
            }
        };
        self.arguments.push(argument);
        Ok(())
    }

    /// What the runtime's invoke takes for each argument. The addresses are
    /// good for as long as `self` is neither moved nor changed.
    fn pointers(&mut self) -> Vec<Ptr> {
        let storage = self.storage.address();
        self.arguments
            .iter()
            .map(|argument| match argument {
                Argument::Stored(offset) => storage.wrapping_byte_add(*offset),
                Argument::Itself(address) => *address,
            })
            .collect()
    }
}

impl Method {
    /// Calls the method with values whose types are only known at run time,
    /// through `il2cpp_runtime_invoke`, which catches a managed exception:
    /// it comes back as [`Error::Exception`]. [`Method::call`] is the way
    /// when the types are known to the compiler.
    ///
    /// Each argument must have the type [`Method::native_arguments`] gives
    /// for its parameter, and is not converted. A struct is passed whole. A
    /// `ref`, `out` or `in` parameter takes the address of a variable, as a
    /// [`Value::Ptr`], and so does a pointer. The result is of the type
    /// [`Method::native_return`] gives; a `Nullable<T>` is the struct it is.
    ///
    /// `this` is the instance, and for a method of a value type the value in
    /// its box, which the method may change. It is ignored for a static
    /// method.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, InvokeValue, Object};
    /// use native::Value;
    ///
    /// fn heal(il2cpp: &'static Il2Cpp, player: Object) -> hao_il2cpp_runtime::Result<()> {
    ///     // int Heal(float amount, bool allowOverheal)
    ///     let heal = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?.method("Heal", 2)?;
    ///     let arguments = [Value::F32(10.0).into(), Value::from(true).into()];
    ///     // SAFETY: `player` is a `PlayerHealth`.
    ///     let healed = unsafe { heal.invoke_values(Some(player), &arguments) }?;
    ///     assert!(matches!(healed, InvokeValue::Native(Value::I32(_))));
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    /// [`Error::Value`] for an argument of another type or size than its
    /// parameter, and for an instance method when `this` is `None` or null;
    /// [`Error::Signature`] for the wrong number of arguments, and for a
    /// method that returns by reference, whose result the runtime doesn't
    /// give; [`Error::NoNativeLayout`] for a type with no C layout this
    /// crate can work out; [`Error::NotFound`] for a method with no compiled
    /// code. The method has not run then.
    ///
    /// # Safety
    /// `this` must be a live instance of the method's class. Each object
    /// must be null or a live object of its parameter's type, also one that
    /// a struct refers to, and each address one the method can use as it
    /// does. The collector doesn't look in Rust's heap: an object that is
    /// only in `arguments` needs a [`GcHandle`](crate::GcHandle). The
    /// calling thread must be one the runtime knows
    /// ([`Il2Cpp::attach_thread`]).
    pub unsafe fn invoke_values(
        &self,
        this: Option<Object>,
        arguments: &[InvokeValue],
    ) -> Result<InvokeValue> {
        let api = &self.il2cpp.api;
        self.code()?;
        // SAFETY: the method's own return type.
        let return_type = unsafe { (api.il2cpp_method_get_return_type)(self.ptr) };
        // SAFETY: as above.
        if unsafe { (api.il2cpp_type_is_byref)(return_type) } {
            return Err(Error::Signature(format!(
                "{}: it returns by reference, which can't be invoked",
                self.signature()
            )));
        }
        // SAFETY: as above.
        let (returned, returned_kind) = unsafe { self.il2cpp.value_type_and_kind(return_type) }?;

        let parameter_count = self.parameter_count();
        if arguments.len() != parameter_count as usize {
            return Err(Error::Signature(format!(
                "{}: expected {parameter_count} arguments, got {}",
                self.signature(),
                arguments.len()
            )));
        }
        let mut passed = InvokeArguments::new();
        for (index, argument) in (0..parameter_count).zip(arguments) {
            // SAFETY: the method's own parameter type.
            let (wanted, kind) = unsafe {
                let parameter_type = (api.il2cpp_method_get_param)(self.ptr, index);
                self.il2cpp.value_type_and_kind(parameter_type)
            }?;
            passed.push(argument, &wanted, kind).map_err(|reason| {
                Error::Value(format!(
                    "parameter {index} of {} is {reason}",
                    self.signature()
                ))
            })?;
        }
        let this = self.invoke_instance(this)?;
        let mut pointers = passed.pointers();
        // SAFETY: by this function's contract, and each pointer is what a
        // parameter of its type takes. `passed` outlives the call.
        let result = unsafe { self.runtime_invoke(this, &mut pointers) }?;
        drop(passed);

        Ok(InvokeValue::Native(match returned_kind {
            NativeKind::Nothing => Value::Void,
            NativeKind::Object => return Ok(InvokeValue::Object(result)),
            // A pointer comes back as it is, in place of an object.
            NativeKind::Address => Value::Ptr(result.0),
            NativeKind::Boolean | NativeKind::Integer | NativeKind::Float | NativeKind::Struct => {
                // SAFETY: the type's class.
                let class = unsafe { self.il2cpp.class_from_type(return_type) };
                match (&returned, class) {
                    (Type::Struct(_), Some(class)) if is_nullable(class) => {
                        // SAFETY: the box of a `Nullable<T>`.
                        unsafe { self.il2cpp.unbox_nullable(class, result) }?
                    }
                    _ if result.is_null() => {
                        return Err(Error::NotFound(format!(
                            "the result of {}",
                            self.signature()
                        )))
                    }
                    // SAFETY: a value comes back in a box of its own type.
                    _ => unsafe { read_native(&returned, (api.il2cpp_object_unbox)(result.0)) }?,
                }
            }
        }))
    }

    /// `this` as the runtime's invoke takes it: the object, or for a method
    /// of a value type, in most versions of the runtime, the address of the
    /// value in its box.
    fn invoke_instance(&self, this: Option<Object>) -> Result<Object> {
        if !self.is_instance() {
            return Ok(Object::NULL);
        }
        let Some(this) = this.filter(|this| !this.is_null()) else {
            return Err(Error::Value(format!(
                "{} is an instance method, which takes an object",
                self.signature()
            )));
        };
        let api = &self.il2cpp.api;
        // SAFETY: the method's own class, which every method has.
        let of_value_type =
            unsafe { (api.il2cpp_class_is_valuetype)((api.il2cpp_method_get_class)(self.ptr)) };
        if !of_value_type || self.il2cpp.invokes_values_in_their_box()? {
            return Ok(this);
        }
        // SAFETY: `invoke_values`' caller vouches for an instance of the
        // method's class, so for a boxed value.
        Ok(Object(unsafe { (api.il2cpp_object_unbox)(this.0) }))
    }
}

/// Whether `class` is a `System.Nullable<T>`.
fn is_nullable(class: Class) -> bool {
    class.namespace() == "System" && class.name() == "Nullable`1"
}

impl Il2Cpp {
    /// Whether the runtime's invoke takes the `this` of a value type's
    /// method as the box and not as the address of the value, which changed
    /// between versions. No function tells, so a boxed number is asked for
    /// its hash code, which is the number.
    fn invokes_values_in_their_box(&'static self) -> Result<bool> {
        if let Some(&in_their_box) = self.invokes_values_in_their_box.get() {
            return Ok(in_their_box);
        }
        // Read in place of the number, the box gives the low half of its
        // class's address, which is even.
        const NUMBER: i32 = 0x2468_ACE1;
        let int32 = self.class("mscorlib", "System", "Int32")?;
        let hash_code = int32.method("GetHashCode", 0)?;
        let boxed = int32.new_object();
        // SAFETY: a new `int`, whose value is in its box, and a method that
        // reads four bytes at the address it takes, both of which have them.
        let answer = unsafe {
            (self.api.il2cpp_object_unbox)(boxed.0)
                .cast::<i32>()
                .write(NUMBER);
            let answer = hash_code.runtime_invoke(boxed, &mut [])?;
            if answer.is_null() {
                return Err(Error::NotFound("the hash code of a boxed int".into()));
            }
            (self.api.il2cpp_object_unbox)(answer.0)
                .cast::<i32>()
                .read()
        };
        Ok(*self
            .invokes_values_in_their_box
            .get_or_init(|| answer == NUMBER))
    }

    /// The `Nullable<T>` that `boxed` came from: boxing one gives the value
    /// alone in a box, or null when there is none.
    ///
    /// # Safety
    /// `class` is a `Nullable<T>`, and `boxed` null or a boxed `T`.
    unsafe fn unbox_nullable(&self, class: Class, boxed: Object) -> Result<Value> {
        let layout = class.value_layout()?;
        let no_layout = || Error::NoNativeLayout(format!("{}.{}", class.namespace(), class.name()));
        let Type::Struct(native_type) = layout.native_type else {
            return Err(no_layout());
        };
        let mut bytes = vec![0u8; layout.size];
        if !boxed.is_null() {
            // SAFETY: a boxed value.
            let value = unsafe { (self.api.il2cpp_object_unbox)(boxed.0) }.cast::<u8>();
            for field in &layout.fields {
                let place = bytes
                    .get_mut(field.offset..field.offset + field.size)
                    .ok_or_else(no_layout)?;
                if field.name == "value" {
                    // SAFETY: the value is a `T`, as this field is.
                    unsafe {
                        std::ptr::copy_nonoverlapping(value, place.as_mut_ptr(), place.len());
                    }
                } else {
                    // The other field, `hasValue`, is a `bool`.
                    place[0] = 1;
                }
            }
        }
        StructValue::new(native_type, bytes)
            .map(Value::Struct)
            .map_err(|_| no_layout())
    }
}

#[cfg(test)]
mod tests;
