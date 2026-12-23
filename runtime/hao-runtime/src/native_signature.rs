//! How a loaded method's compiled code is called, asked of the runtime.
//!
//! Compiled managed code is a native function: it takes its arguments in
//! registers and stack slots, `this` first, and structs by value. Hooking it
//! or calling it from native code needs its [`native::Signature`].
//! [`Runtime::native_signature`] makes that from an address in the code:
//!
//! ```no_run
//! use hao_runtime::Runtime;
//!
//! fn main() -> hao_runtime::Result<()> {
//!     let runtime = Runtime::coreclr()?;
//!     runtime.load_assembly("Game.dll")?;
//!     let heal = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
//!     let signature = runtime.native_signature(heal)?;
//!     println!("{:?} -> {:?}", signature.args(), signature.ret());
//!     Ok(())
//! }
//! ```
//!
//! [`hao::dotnet::native_signature`] describes the same signatures from an
//! assembly's metadata, for tools that have a file and no process. Here the
//! assembly's file is not looked for and not needed:
//!
//! - an address is in one method, so there is no overload to choose;
//! - what is described is what was loaded, also when the assembly was
//!   changed on the way in ([`rewrite`](crate::rewrite)) or loaded from bytes;
//! - each struct field is where *this* runtime put it. That includes the
//!   auto-layout structs, and those holding object references on Mono,
//!   whose layouts metadata does not say.
//!
//! # What is refused
//!
//! These give an [`Error::Other`] naming the type and the reason:
//!
//! - a generic method, a method of a generic type on CoreCLR, and on Mono one
//!   whose signature names a type parameter: compiled code shared between
//!   instantiations can take a hidden argument;
//! - a struct whose size a native struct of its fields doesn't have, such as
//!   one with a larger `Size` or an inline array;
//! - the types and arguments that
//!   [`hao`'s description](hao::dotnet::native_signature) refuses because of
//!   how they are passed: hardware vectors, a `TypedReference`, and an
//!   `Int128` on the stack after another argument;
//! - a method on 32-bit x86, whose convention no native signature names.

use hao::dotnet::native_signature::{
    misplaced_stack_argument, runtime_defined_struct, MISPLACED_STACK_ARGUMENT,
};
use native::{DataModel, Signature, Struct, StructBuilder, Type};

use crate::{backend::RuntimeBackend, Error, Result, Runtime};

/// How deep structs may nest in one another before a cycle is assumed.
pub(crate) const MAX_NESTING: usize = 32;

/// The runtime's own identity of a struct type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StructHandle(pub(crate) usize);

/// How a value of a type is passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DescribedType {
    /// Nothing, for a method returning `void`.
    Void,
    /// A reference to an object.
    Object,
    /// A `ref`, which the collector keeps up to date.
    ByRef,
    /// A pointer or a function pointer.
    Pointer,
    /// A `bool`, one byte.
    Boolean,
    /// Another primitive, or an enum of that underlying type.
    Primitive(Type),
    /// A struct by value.
    Struct(StructHandle),
    /// Something with no native type: its name and why.
    NotNative { type_name: String, reason: String },
}

/// A method, as the runtime describes it.
#[derive(Debug)]
pub(crate) struct DescribedMethod {
    pub(crate) is_static: bool,
    /// For an instance method, whether `this` is a `ref` to a struct and not
    /// an object. Only CoreCLR says: `false` on Mono.
    #[cfg_attr(not(feature = "coreclr"), allow(dead_code))]
    pub(crate) is_of_a_struct: bool,
    /// Without `this`.
    pub(crate) parameters: Vec<DescribedType>,
    pub(crate) returns: DescribedType,
    /// For a method returning a `ref`, what that points to.
    pub(crate) returned_ref: Option<DescribedType>,
    /// A static method's first argument, when it is an object, is passed
    /// before the pointer to return a struct through, as `this` is.
    pub(crate) first_object_before_hidden_return: bool,
}

/// The size of a struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StructSize {
    Exactly(usize),
    /// The size rounded up to a multiple of 8.
    #[cfg_attr(not(feature = "coreclr"), allow(dead_code))]
    RoundedUpTo8(usize),
}

impl StructSize {
    fn is(self, size: usize) -> bool {
        match self {
            Self::Exactly(exact) => size == exact,
            Self::RoundedUpTo8(rounded) => size.next_multiple_of(8) == rounded,
        }
    }

    fn at_most(self) -> usize {
        match self {
            Self::Exactly(size) | Self::RoundedUpTo8(size) => size,
        }
    }
}

/// How a struct was declared to be laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "coreclr"), allow(dead_code))]
pub(crate) enum LayoutKind {
    Sequential,
    Explicit,
    Auto,
}

/// A struct's layout, as the runtime has it.
#[derive(Debug)]
pub(crate) struct DescribedStruct {
    /// Namespace and name, without type arguments.
    pub(crate) name: String,
    /// `None` on Mono, which isn't asked.
    #[cfg_attr(not(feature = "coreclr"), allow(dead_code))]
    pub(crate) declared: Option<LayoutKind>,
    pub(crate) size: StructSize,
    /// Each instance field's offset and type, in declared order.
    pub(crate) fields: Vec<(usize, DescribedType)>,
}

impl Runtime {
    /// The native signature of the method that `code` is an address in the
    /// compiled code of, or the entry point of: how to call it, or to hook it
    /// with a detour. See the [module docs](self).
    ///
    /// The parameters are `this` for an instance method, and then the
    /// declared ones. The method must have been compiled.
    ///
    /// On CoreCLR a thread inside a raw detour (marked with a
    /// [`CooperativeScope`](crate::gc_mode::CooperativeScope)) needs
    /// [`warm_try_call`](Self::warm_try_call) to have run before.
    ///
    /// # Errors
    /// When the runtime knows no method at `code`, and for a method that a
    /// native signature can't describe.
    pub fn native_signature(&self, code: usize) -> Result<Signature> {
        self.describe(|backend| signature_of(backend, &backend.describe_method_of_code(code)?))
    }

    /// The native type of the value that a method returns a `ref` to, or
    /// `None` for a method that doesn't return one. `code` is as for
    /// [`native_signature`](Self::native_signature), in which such a method
    /// returns a pointer.
    ///
    /// # Errors
    /// When the runtime knows no method at `code`, and when the value has no
    /// native type.
    pub fn returned_ref_type(&self, code: usize) -> Result<Option<Type>> {
        self.describe(|backend| {
            let method = backend.describe_method_of_code(code)?;
            method
                .returned_ref
                .map(|ty| native_type(backend, &ty, 0))
                .transpose()
        })
    }

    /// Runs `describe` where it can call the runtime's managed helpers.
    fn describe<T>(&self, describe: impl FnOnce(&dyn RuntimeBackend) -> Result<T>) -> Result<T> {
        if cfg!(target_arch = "x86") {
            return Err(Error::Other(
                "a managed method on 32-bit x86 is called with the runtime's own convention, which a native signature can't name".into(),
            ));
        }
        // From inside a hook on CoreCLR: helpers are looked up, and may be
        // loaded.
        if crate::gc_mode::is_cooperative() {
            self.in_gc_safe_region(|| describe(&*self.0))?
        } else {
            describe(&*self.0)
        }
    }
}

fn not_native(type_name: &str, reason: &str) -> Error {
    Error::Other(format!("`{type_name}` has no native type: {reason}"))
}

/// The native signature of `method`.
pub(crate) fn signature_of(
    backend: &dyn RuntimeBackend,
    method: &DescribedMethod,
) -> Result<Signature> {
    let mut arguments = Vec::with_capacity(method.parameters.len() + 1);
    if !method.is_static {
        arguments.push(Type::Pointer);
    }
    for parameter in &method.parameters {
        arguments.push(native_type(backend, parameter, 0)?);
    }
    let mut builder =
        Signature::builder()
            .args(arguments)
            .ret(native_type(backend, &method.returns, 0)?);
    let first_is_object = method.parameters.first() == Some(&DescribedType::Object);
    if !method.is_static || (method.first_object_before_hidden_return && first_is_object) {
        builder = builder.this_before_hidden_return();
    }
    let signature = builder.build().map_err(|e| Error::Other(e.to_string()))?;
    if let Some(index) = misplaced_stack_argument(&signature) {
        return Err(Error::Other(format!(
            "argument {index} has no place in a native signature: {MISPLACED_STACK_ARGUMENT}"
        )));
    }
    Ok(signature)
}

/// The native type of `ty`, a struct nested in `depth` others.
pub(crate) fn native_type(
    backend: &dyn RuntimeBackend,
    ty: &DescribedType,
    depth: usize,
) -> Result<Type> {
    match ty {
        DescribedType::Void => Ok(Type::Void),
        DescribedType::Object | DescribedType::ByRef | DescribedType::Pointer => Ok(Type::Pointer),
        DescribedType::Boolean => Ok(Type::U8),
        DescribedType::Primitive(primitive) => Ok(primitive.clone()),
        DescribedType::NotNative { type_name, reason } => Err(not_native(type_name, reason)),
        DescribedType::Struct(handle) => {
            let described = backend.describe_struct(*handle)?;
            if let Some(runtime_defined) = runtime_defined_struct(&described.name) {
                return runtime_defined.map_err(|reason| not_native(&described.name, reason));
            }
            if depth > MAX_NESTING {
                return Err(not_native(&described.name, "its fields nest too deeply"));
            }
            let fields = described
                .fields
                .iter()
                .map(|(offset, field)| Ok((*offset, native_type(backend, field, depth + 1)?)))
                .collect::<Result<Vec<_>>>()?;
            struct_of(&described.name, described.size, &fields).map(Type::from)
        }
    }
}

/// The native struct with `fields` at their offsets and of that size: the
/// simplest one there is.
fn struct_of(name: &str, size: StructSize, fields: &[(usize, Type)]) -> Result<Struct> {
    if fields.is_empty() {
        // An empty struct is one byte.
        let one_byte = Struct::builder().field(Type::U8).build();
        return if size.at_most() == 1 || size == StructSize::RoundedUpTo8(8) {
            Ok(one_byte)
        } else {
            Err(not_native(name, "it has bytes that no field describes"))
        };
    }
    let model = DataModel::host();
    let is_the_layout = |candidate: &Struct| {
        let layout = candidate.layout(model);
        size.is(layout.size)
            && layout.offsets.len() == fields.len()
            && layout.offsets.iter().eq(fields.iter().map(|(at, _)| at))
    };
    let in_order = || Struct::builder().fields(fields.iter().map(|(_, ty)| ty));
    let placed = || {
        fields
            .iter()
            .fold(Struct::builder(), |builder, (offset, ty)| {
                builder.field_at(*offset, ty)
            })
    };
    let packings = [None, Some(8), Some(4), Some(2), Some(1)];
    let packed = |builder: StructBuilder, pack: Option<usize>| match pack {
        Some(pack) => builder.pack(pack),
        None => builder,
    };
    packings
        .iter()
        .map(|pack| packed(in_order(), *pack).build())
        .chain(
            packings
                .iter()
                .map(|pack| packed(placed(), *pack).build()),
        )
        .find(is_the_layout)
        .ok_or_else(|| {
            let size = size.at_most();
            not_native(
                name,
                &format!("the runtime makes it {size} bytes, and a native struct of its fields is of another size"),
            )
        })
}

#[cfg(test)]
mod tests;
