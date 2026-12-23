//! The native signature a method's compiled code is called with.
//!
//! A JIT-compiled (or AOT-compiled) managed method is a native function: it
//! takes its arguments in the platform's calling convention, `this` first
//! for an instance method. (An unmanaged signature, such as a function
//! pointer's, uses the convention it names.) [`Method::native_signature`] describes that
//! function as a [`native::Signature`], so native code can call or hook it
//! with no hand-written type list:
//!
//! | Managed type | Native type |
//! |---|---|
//! | `bool`, `char` | `U8`, `U16` |
//! | `sbyte` … `ulong`, `float`, `double` | the integer or float of that width |
//! | `nint`, `nuint` | `isize`, `usize` |
//! | a class, `string`, `object`, an array, `T*`, `ref T`, a function pointer | `Pointer` |
//! | an enum | its underlying integer |
//! | a struct | a [`native::Struct`] of its instance fields, in order |
//! | `Int128`, `UInt128` | a struct of two `U64`, aligned to 16 bytes |
//!
//! [`TypeSig::native_type`] gives one type's.
//!
//! # Struct layouts
//!
//! A struct is described with its *managed* layout: the one the runtime
//! gives it in memory, which is what compiled managed code takes and
//! returns. It is not the layout a P/Invoke marshals the struct to, where
//! `LayoutKind.Sequential` keeps the declared order whatever the fields are
//! and a `bool` or `char` can change size. The two are the same for a
//! sequential struct with no object reference in it, which is laid out as C
//! lays out its fields (a `bool` one byte, a `char` two). What
//! `StructLayout` and `FieldOffset` change is described too:
//!
//! | Declaration | Native struct |
//! |---|---|
//! | `Pack = 1` … `Pack = 128` | [`pack`](native::StructBuilder::pack): no field aligned beyond it |
//! | `LayoutKind.Explicit` | each field [at its `FieldOffset`](native::StructBuilder::field_at): overlapping fields (a union), bytes no field describes, fields out of order |
//! | `LayoutKind.Explicit` holding an object reference | its offsets, [aligned](native::StructBuilder::align) to a pointer whatever its `Pack` |
//! | a `Size` the fields have anyway | the fields alone |
//!
//! A `Pack` that caps no field's alignment and offsets that are where the
//! fields fall anyway add nothing: such a struct is the plain one of its
//! fields.
//!
//! ## A struct holding an object reference
//!
//! The runtime chooses the field order of a struct that holds an object
//! reference (a class, `string`, `object` or array field, its own or a
//! nested struct's) and declares no explicit layout, and ignores its `Pack`
//! and `Size`:
//!
//! 1. the object references, in declared order;
//! 2. the other fields that aren't structs, from the largest to the smallest
//!    and in declared order among those of one size: pointers and `ref`
//!    fields with the 8-byte ones, an enum by its underlying integer;
//! 3. the fields that are structs, in declared order, each at its own
//!    alignment.
//!
//! The native struct keeps the fields in declared order and
//! [places](native::StructBuilder::field_at) each where the runtime does:
//!
//! | Declaration | Offsets |
//! |---|---|
//! | `struct { long a; object o; }` | `o` 0, `a` 8 |
//! | `struct { float f; string s; byte b; int i; short sh; }` | `s` 0, `f` 8, `i` 12, `sh` 16, `b` 18 |
//! | `struct { byte b; Ints inner; object o; long l; }` | `o` 0, `l` 8, `b` 16, `inner` 20 |
//!
//! A `ref` field alone doesn't do this: a `ref struct` with no object
//! reference is sequential, and its `Pack` and `Size` count.
//!
//! ## Layouts with no native struct
//!
//! A layout the runtime chooses in a way not described here, or one a
//! native struct can't express, fails with [`HaoError::NotNative`] rather
//! than describing the struct wrongly:
//!
//! - an auto-layout struct with more than one field;
//! - a `Size` that makes the struct larger than its fields, or that ends it
//!   short of a multiple of its alignment (the runtime gives it exactly
//!   `Size` bytes, and a native struct has only the size of its fields);
//! - a `Pack` that isn't a power of two up to 128, or an explicit-layout
//!   field with no offset, neither of which the runtime loads;
//! - `Vector64<T>`, `Vector128<T>`, `Vector256<T>` and `Vector512<T>`, which
//!   the runtime passes and returns in memory whatever their size, and
//!   `System.Numerics.Vector<T>`, whose size is the processor's widest
//!   vector; a struct with one as a field fails too.
//!
//! `System.Numerics`' `Vector2`, `Vector3`, `Vector4`, `Quaternion`, `Plane`
//! and matrices are structs of `float`s to the runtime as well, and are
//! described from their fields.
//!
//! `Int128` and `UInt128` are described without their definition being
//! loaded, as the 64-bit runtime of .NET 8 and later lays them out; on a
//! 32-bit target they fail.
//!
//! The sizes are this process's: a pointer's, and a `double`'s alignment,
//! are the host's.
//!
//! # Methods
//!
//! An instance method takes `this` first. When its return value comes back
//! through a hidden pointer, `this` still comes first and the pointer
//! second, where a C function takes the pointer first: the signature says so
//! with [`this_before_hidden_return`](native::SignatureBuilder::this_before_hidden_return),
//! which every instance method's signature carries (it changes nothing for a
//! value returned in registers). A signature whose `this` is written out as
//! its first parameter (`explicit this`) is described the same way.
//!
//! An unmanaged `thiscall` signature, a function pointer's, is a C++ member
//! function. On Windows it takes `this` before the hidden pointer too, and
//! returns every struct through that pointer: one small enough for a
//! register fails with [`HaoError::NotNative`], because a native signature
//! returns it in the register. Elsewhere a member function is called as the
//! C function with `this` as its first argument.
//!
//! Two more managed signatures fail, because the runtime calls them in a way
//! no native signature says:
//!
//! - any managed method on 32-bit x86, where the runtime's own convention
//!   passes the first two integer arguments in `ecx` and `edx` and pushes
//!   the rest from left to right (an unmanaged signature there has the
//!   convention it names: `cdecl`, `stdcall`, `thiscall` or `fastcall`);
//! - on x86-64 System V, a method with an argument aligned to 16 bytes (an
//!   `Int128`, or a struct holding one) that is passed on the stack after
//!   another stack argument: the runtime puts it at the next 8 bytes, a
//!   native signature at the next multiple of 16. In registers, or as the
//!   first stack argument, it is described.
//!
//! ## Mono
//!
//! The layouts and signatures are CoreCLR's, and the struct layouts above
//! are the ones it was measured to use; Mono's own choices (for a struct
//! holding an object reference in particular) aren't described. One
//! difference in how Mono calls a method is known and can't be told from a
//! signature alone (`hao-runtime`'s `Runtime::native_signature` asks the
//! running Mono instead, and needs none of this): a *static* method that returns a struct through a hidden
//! pointer and whose first parameter is an object reference takes that
//! first argument before the hidden pointer, as an instance method takes
//! `this`. For such a method on Mono, build the signature again with the
//! flag set:
//!
//! ```
//! use native::{Signature, Struct, Type};
//!
//! /// `described` with its first argument before the hidden return pointer.
//! fn first_argument_before_hidden_return(described: &Signature) -> native::Result<Signature> {
//!     Signature::builder()
//!         .conv(described.conv())
//!         .args(described.args().iter().cloned())
//!         .ret(described.ret().clone())
//!         .this_before_hidden_return()
//!         .build()
//! }
//!
//! // `static Big Lookup(object key, int index)`, as `native_signature` describes it.
//! let big = Struct::builder().fields(vec![Type::I64; 3]).build();
//! let described = Signature::builder().args([Type::Pointer, Type::I32]).ret(big).build().unwrap();
//! assert!(!described.this_before_hidden_return());
//! let on_mono = first_argument_before_hidden_return(&described).unwrap();
//! assert!(on_mono.this_before_hidden_return());
//! ```
//!
//! A generic struct is laid out with its type arguments. A method of a
//! generic type or a generic method, whose own signature uses type
//! parameters, fails: its compiled code is shared between instantiations and
//! takes a hidden argument for them.
//!
//! ```
//! use hao::dotnet::entries::{Field, Method, TypeDef, TypeDefOrRef};
//! use hao::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
//! use hao::dotnet::signature::{FieldSig, MethodSig, SignatureFlags, TypeSig};
//! use hao::prelude::*;
//! use hao::prelude::well_known::SystemType;
//! use native::{Struct, Type};
//!
//! let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! // struct Vector3 { float x, y, z; }
//! let value_type = module.corlib_type(SystemType::ValueType).unwrap();
//! let vector3 = module.add_type(TypeDef::new(
//!     TypeAttributes::Public | TypeAttributes::SequentialLayout,
//!     "Game",
//!     "Vector3",
//!     Some(value_type),
//! ));
//! for name in ["x", "y", "z"] {
//!     TypeDef::add_field(&vector3, Field::new(FieldFlags::Public, name, FieldSig::new(TypeSig::FLOAT32)));
//! }
//! // void Teleport(Vector3 position, int flags), an instance method
//! let mut signature = MethodSig::new_static(TypeSig::VOID, vec![
//!     TypeSig::ValueType(TypeDefOrRef::TypeDef(vector3.clone())),
//!     TypeSig::INT32,
//! ]);
//! signature.flags |= SignatureFlags::HAS_THIS;
//! let teleport = Method::new(MethodFlags::Public, "Teleport", signature);
//!
//! let native = teleport.native_signature().unwrap();
//! let vector3 = Struct::builder().fields([Type::F32, Type::F32, Type::F32]).build();
//! assert_eq!(native.args(), [Type::Pointer, vector3.into(), Type::I32]);
//! assert_eq!(native.ret(), &Type::Void);
//! ```

use native::abi::{CallPlan, Flavor, Loc, RetPlan};
use native::{CallConv, DataModel, Signature, Struct, StructBuilder, Type};

use crate::dotnet::entries::type_sig_name::type_sig_full_name;
use crate::dotnet::entries::{Method, TypeDefOrRef};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, TypeAttributes};
use crate::dotnet::signature::{
    CallingConvention, MethodSig, PrimitiveType, SignatureFlags, TypeSig,
};
use crate::error::{HaoError, Result};

/// How deep structs may nest in one another before a cycle is assumed.
const MAX_NESTING: usize = 32;

impl Method {
    /// The native signature this method's compiled code is called with, in
    /// the platform's convention: see the [module docs](self).
    pub fn native_signature(&self) -> Result<Signature> {
        self.signature
            .native_signature()
            .map_err(|error| match error {
                HaoError::NotNative { type_name, reason } if type_name.is_empty() => {
                    HaoError::NotNative {
                        type_name: self.name.clone(),
                        reason,
                    }
                }
                other => other,
            })
    }
}

impl MethodSig {
    /// The native signature of a method with this signature, in the
    /// platform's convention: `this` (for an instance method) is a pointer
    /// argument before the others, and before a hidden return pointer. See
    /// [`Method::native_signature`].
    pub fn native_signature(&self) -> Result<Signature> {
        self.native_signature_for(CallConv::default(), Flavor::host())
    }

    /// [`native_signature`](Self::native_signature) on a platform whose C
    /// convention is `platform_convention` and whose compilers follow
    /// `flavor`.
    fn native_signature_for(
        &self,
        platform_convention: CallConv,
        flavor: Flavor,
    ) -> Result<Signature> {
        let is_x86 = platform_convention.bits() == 32;
        let not_native = |reason: &str| HaoError::NotNative {
            type_name: String::new(),
            reason: reason.to_owned(),
        };
        if self.flags.contains(SignatureFlags::GENERIC) {
            return Err(not_native(
                "a generic method's compiled code takes a hidden argument for its type arguments",
            ));
        }
        if !self.varargs.is_empty() {
            return Err(not_native("a vararg call site has no fixed signature"));
        }
        let has_this = self.flags.contains(SignatureFlags::HAS_THIS)
            && !self.flags.contains(SignatureFlags::EXPLICIT_THIS);
        let mut args = Vec::with_capacity(self.params.len() + usize::from(has_this));
        if has_this {
            args.push(Type::Pointer);
        }
        for param in &self.params {
            args.push(param.native_type()?);
        }
        let conv = match self.calling_convention {
            // A managed method. On 32-bit x86 its arguments go in `ecx` and
            // `edx` and then on the stack from left to right.
            CallingConvention::Default if is_x86 => {
                return Err(not_native(
                    "a managed method on 32-bit x86 is called with the runtime's own convention, which a native signature can't name",
                ));
            }
            CallingConvention::Default => platform_convention,
            CallingConvention::C if is_x86 => CallConv::Cdecl,
            CallingConvention::C => platform_convention,
            CallingConvention::StdCall if is_x86 => CallConv::Stdcall,
            CallingConvention::ThisCall if is_x86 => CallConv::Thiscall,
            CallingConvention::FastCall if is_x86 => CallConv::Fastcall,
            // On x86-64 every one of these is the platform's convention, as
            // an unmanaged function pointer's default is everywhere.
            CallingConvention::StdCall
            | CallingConvention::ThisCall
            | CallingConvention::FastCall
            | CallingConvention::Unmanaged => platform_convention,
            CallingConvention::VarArg => {
                return Err(not_native("a vararg method has no fixed signature"));
            }
            CallingConvention::Field
            | CallingConvention::LocalSig
            | CallingConvention::Property
            | CallingConvention::GenericInst
            | CallingConvention::NativeVarArg => {
                return Err(not_native("not a method signature"));
            }
        };
        let ret = self.ret.native_type()?;
        let returns_struct = matches!(ret, Type::Struct(_));
        let mut builder = Signature::builder().conv(conv).args(args).ret(ret);
        // A method's `this`, written out or not, is passed before a hidden
        // return pointer. So is a member function's on Windows; elsewhere a
        // member function takes the two in C's order.
        let is_member_function =
            self.calling_convention == CallingConvention::ThisCall && is_windows(flavor)?;
        if self.flags.contains(SignatureFlags::HAS_THIS) || is_member_function {
            builder = builder.this_before_hidden_return();
        }
        let signature = builder.build().map_err(|e| not_native(&e.to_string()))?;
        if is_member_function && returns_struct {
            match CallPlan::new(&signature, flavor).ret {
                RetPlan::Indirect { .. } => {}
                RetPlan::Void | RetPlan::Regs(_) | RetPlan::X87 { .. } => {
                    return Err(not_native(
                        "a member function returns every struct through a hidden pointer, and a native signature returns one this small in a register",
                    ));
                }
                _ => return Err(not_native("its return value has no known place")),
            }
        }
        if self.calling_convention == CallingConvention::Default {
            self.check_stack_arguments(&signature, flavor, has_this)?;
        }
        Ok(signature)
    }

    /// Fails when `signature`, this managed method's, puts a stack argument
    /// somewhere other than the next 8 bytes, which is where the runtime puts
    /// every stack argument: a native signature moves one aligned to 16 bytes
    /// up to a multiple of 16.
    fn check_stack_arguments(
        &self,
        signature: &Signature,
        flavor: Flavor,
        has_this: bool,
    ) -> Result<()> {
        let Some(index) = misplaced_stack_argument_for(signature, flavor) else {
            return Ok(());
        };
        let type_name = index
            .checked_sub(usize::from(has_this))
            .and_then(|param| self.params.get(param))
            .map(|param| type_sig_full_name(param, &|named| named.full_name()))
            .unwrap_or_default();
        Err(HaoError::NotNative {
            type_name,
            reason: MISPLACED_STACK_ARGUMENT.to_owned(),
        })
    }
}

/// Why a method with a [`misplaced_stack_argument`] has no native signature.
pub const MISPLACED_STACK_ARGUMENT: &str = "it is aligned to 16 bytes and passed on the stack after another argument, where the runtime puts it at the next 8 bytes and a native signature at the next 16";

/// The index of the first argument that `signature`, made for a managed
/// method, puts on the stack somewhere other than the next 8 bytes, which is
/// where the runtime puts every stack argument. A native signature moves one
/// aligned to 16 bytes up to a multiple of 16, so it doesn't describe such a
/// method.
pub fn misplaced_stack_argument(signature: &Signature) -> Option<usize> {
    misplaced_stack_argument_for(signature, Flavor::host())
}

fn misplaced_stack_argument_for(signature: &Signature, flavor: Flavor) -> Option<usize> {
    if signature.conv() != CallConv::SysV64 {
        return None;
    }
    let plan = CallPlan::new(signature, flavor);
    let mut next_free = 0;
    for (index, argument) in plan.args.iter().enumerate() {
        let on_stack = argument
            .pieces()
            .iter()
            .filter_map(|piece| match piece.loc {
                Loc::Stack(at) => Some((at, at + u32::from(piece.size))),
                Loc::Gpr(_) | Loc::Sse(_) => None,
                _ => None,
            });
        let Some((start, end)) = on_stack.reduce(|(start, end), (piece_start, piece_end)| {
            (start.min(piece_start), end.max(piece_end))
        }) else {
            continue;
        };
        if start != next_free {
            return Some(index);
        }
        next_free = end.next_multiple_of(8);
    }
    None
}

/// Whether `flavor` is one of Windows's, where a `thiscall` function pointer
/// is called as a C++ member function.
fn is_windows(flavor: Flavor) -> Result<bool> {
    match flavor {
        Flavor::Unix => Ok(false),
        Flavor::Windows | Flavor::Msvc => Ok(true),
        _ => Err(HaoError::NotNative {
            type_name: String::new(),
            reason: "a member function's convention isn't known for this platform".to_owned(),
        }),
    }
}

impl TypeSig {
    /// The native type a value of this type is passed as: see the
    /// [module docs](crate::dotnet::native_signature).
    pub fn native_type(&self) -> Result<Type> {
        native_type(self, &[], 0)
    }
}

/// `ty`'s native type, where `Var(i)` is `generic_args[i]`.
fn native_type(ty: &TypeSig, generic_args: &[TypeSig], depth: usize) -> Result<Type> {
    let not_native = |reason: &str| HaoError::NotNative {
        type_name: type_sig_full_name(ty, &|named| named.full_name()),
        reason: reason.to_owned(),
    };
    Ok(match ty {
        TypeSig::Primitive(primitive) => match primitive {
            PrimitiveType::Void => Type::Void,
            PrimitiveType::Boolean => Type::U8,
            PrimitiveType::Char => Type::U16,
            PrimitiveType::I1 => Type::I8,
            PrimitiveType::U1 => Type::U8,
            PrimitiveType::I2 => Type::I16,
            PrimitiveType::U2 => Type::U16,
            PrimitiveType::I4 => Type::I32,
            PrimitiveType::U4 => Type::U32,
            PrimitiveType::I8 => Type::I64,
            PrimitiveType::U8 => Type::U64,
            PrimitiveType::R4 => Type::F32,
            PrimitiveType::R8 => Type::F64,
            PrimitiveType::I => Type::isize(),
            PrimitiveType::U => Type::usize(),
            PrimitiveType::String | PrimitiveType::Object => Type::Pointer,
            PrimitiveType::TypedByRef => {
                return Err(not_native("a TypedReference has no native layout"));
            }
        },
        TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::FnPtr(_) => Type::Pointer,
        TypeSig::Pinned(inner) | TypeSig::Modified { ty: inner, .. } => {
            native_type(inner, generic_args, depth)?
        }
        TypeSig::ValueType(value_type) => struct_type(value_type, &[], depth)?,
        TypeSig::GenericInst { generic, args } => match &**generic {
            TypeSig::Class(_) => Type::Pointer,
            TypeSig::ValueType(value_type) => {
                // The arguments are in this context; the fields see them as
                // their own `Var`s.
                let args: Vec<TypeSig> = args
                    .iter()
                    .map(|arg| substitute(arg, generic_args))
                    .collect();
                struct_type(value_type, &args, depth)?
            }
            _ => return Err(not_native("not a generic class or struct")),
        },
        TypeSig::Var(index) => match generic_args.get(*index as usize) {
            Some(arg) => native_type(arg, &[], depth)?,
            None => {
                return Err(not_native(
                    "a type parameter: the compiled code is shared between instantiations",
                ));
            }
        },
        TypeSig::MVar(_) => {
            return Err(not_native(
                "a method type parameter: the compiled code is shared between instantiations",
            ));
        }
    })
}

/// `ty` with each `Var(i)` replaced by `generic_args[i]`, where there is one.
fn substitute(ty: &TypeSig, generic_args: &[TypeSig]) -> TypeSig {
    let boxed = |inner: &TypeSig| Box::new(substitute(inner, generic_args));
    match ty {
        TypeSig::Var(index) => generic_args
            .get(*index as usize)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        TypeSig::GenericInst { generic, args } => TypeSig::GenericInst {
            generic: boxed(generic),
            args: args
                .iter()
                .map(|arg| substitute(arg, generic_args))
                .collect(),
        },
        TypeSig::Pinned(inner) => TypeSig::Pinned(boxed(inner)),
        TypeSig::Modified {
            required,
            modifier,
            ty: inner,
        } => TypeSig::Modified {
            required: *required,
            modifier: modifier.clone(),
            ty: boxed(inner),
        },
        // Everything else is passed as itself (a pointer stays a pointer
        // whatever it points to).
        TypeSig::Primitive(_)
        | TypeSig::ValueType(_)
        | TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::MVar(_)
        | TypeSig::FnPtr(_) => ty.clone(),
    }
}

/// The native type of the value type `value_type`, instantiated with
/// `generic_args`: an enum's underlying integer, or a struct of its
/// instance fields.
fn struct_type(value_type: &TypeDefOrRef, generic_args: &[TypeSig], depth: usize) -> Result<Type> {
    let type_name = value_type.full_name();
    let not_native = |reason: String| HaoError::NotNative {
        type_name: type_name.clone(),
        reason,
    };
    if depth > MAX_NESTING {
        return Err(not_native("its fields nest too deeply".to_owned()));
    }
    if let Some(runtime_defined) = runtime_defined_struct(&type_name) {
        return runtime_defined.map_err(|reason| not_native(reason.to_owned()));
    }
    let definition = value_type.resolve().ok_or_else(|| {
        not_native(
            "its definition isn't loaded (load its assembly with the module's dependencies)"
                .to_owned(),
        )
    })?;
    let definition = definition.get();
    if definition.is_enum() {
        let underlying = definition
            .enum_underlying_field()
            .ok_or_else(|| not_native("an enum with no underlying field".to_owned()))?;
        let underlying = underlying.get().signature.ty.clone();
        return native_type(&underlying, &[], depth + 1);
    }
    let instance_fields: Vec<_> = definition
        .fields
        .iter()
        .map(|field| field.get())
        .filter(|field| {
            !field
                .flags
                .intersects(FieldFlags::Static | FieldFlags::Literal)
        })
        .collect();
    let fields: Vec<TypeSig> = instance_fields
        .iter()
        .map(|field| field.signature.ty.clone())
        .collect();
    let class_layout = definition.class_layout.unwrap_or_default();
    let declared_size = class_layout.class_size as usize;
    if fields.is_empty() {
        if declared_size > 1 {
            return Err(not_native(format!(
                "`Size = {declared_size}` gives it bytes no field describes"
            )));
        }
        // An empty struct is one byte.
        return Ok(Struct::builder().field(Type::U8).build().into());
    }
    let field_types = fields
        .iter()
        .map(|field| native_type(field, generic_args, depth + 1))
        .collect::<Result<Vec<_>>>()?;

    let layout = definition.flags & TypeAttributes::LayoutMask;
    let is_explicit = layout == TypeAttributes::ExplicitLayout;
    if layout == TypeAttributes::AutoLayout && field_types.len() > 1 {
        return Err(not_native(
            "an auto-layout struct: the runtime chooses its field order".to_owned(),
        ));
    }
    let host = DataModel::host();
    let pointer_size = Type::Pointer.layout(host).size;
    let holds_object_reference = fields
        .iter()
        .any(|field| holds_reference(field, generic_args, depth + 1, References::Objects));
    if holds_object_reference && !is_explicit {
        // The runtime lays such a struct out itself, whatever `Pack` and
        // `Size` it declares.
        let is_reference: Vec<bool> = fields
            .iter()
            .map(|field| is_object_reference(field, generic_args))
            .collect();
        let offsets = reference_first_offsets(&is_reference, &field_types, host);
        let in_declared_order = Struct::builder().fields(&field_types).build();
        if in_declared_order.layout(host).offsets == offsets {
            return Ok(in_declared_order.into());
        }
        let mut builder = Struct::builder();
        for (offset, ty) in offsets.into_iter().zip(&field_types) {
            builder = builder.field_at(offset, ty);
        }
        return Ok(builder.build().into());
    }

    let field_layouts: Vec<_> = field_types.iter().map(|ty| ty.layout(host)).collect();
    let pack = match class_layout.packing_size {
        0 => None,
        pack @ (1 | 2 | 4 | 8 | 16 | 32 | 64 | 128) => {
            // A pack no field is aligned beyond changes nothing.
            let pack = usize::from(pack);
            let caps_a_field = field_layouts.iter().any(|field| field.align > pack);
            caps_a_field.then_some(pack)
        }
        pack => {
            return Err(not_native(format!(
                "`Pack = {pack}` isn't a packing the runtime accepts"
            )));
        }
    };
    let with_pack = |builder: StructBuilder| match pack {
        Some(pack) => builder.pack(pack),
        None => builder,
    };
    let mut builder = with_pack(Struct::builder().fields(&field_types));
    if is_explicit {
        let offsets = instance_fields
            .iter()
            .map(|field| field.offset.map(|offset| offset as usize))
            .collect::<Option<Vec<usize>>>()
            .ok_or_else(|| not_native("an explicit-layout field has no offset".to_owned()))?;
        // Offsets that are where the fields fall anyway need no saying.
        if builder.clone().build().layout(host).offsets != offsets {
            builder = with_pack(Struct::builder());
            for (offset, ty) in offsets.into_iter().zip(&field_types) {
                builder = builder.field_at(offset, ty);
            }
        }
    }
    let mut native_struct = builder.clone().build();
    // An explicit-layout struct holding a reference is aligned for it,
    // whatever its pack.
    let holds_reference = is_explicit
        && fields.iter().any(|field| {
            holds_reference(field, generic_args, depth + 1, References::ObjectsAndRefs)
        });
    if holds_reference && native_struct.layout(host).align < pointer_size {
        native_struct = builder.align(pointer_size).build();
    }

    let native_layout = native_struct.layout(host);
    if declared_size != 0 {
        // The runtime makes the struct `Size` bytes when its fields fit in
        // that, with no padding after them.
        let end_of_fields = native_layout
            .offsets
            .iter()
            .zip(&field_layouts)
            .map(|(offset, field)| offset.saturating_add(field.size))
            .max()
            .unwrap_or(0);
        let size = declared_size.max(end_of_fields);
        if size != native_layout.size {
            return Err(not_native(format!(
                "`Size = {declared_size}` makes it {size} bytes, and a native struct of its fields is {}",
                native_layout.size
            )));
        }
    }
    Ok(native_struct.into())
}

/// Which fields count as references.
#[derive(Clone, Copy, PartialEq, Eq)]
enum References {
    /// Object references: what makes the runtime choose a sequential struct's
    /// field order.
    Objects,
    /// Object references and `ref` fields: everything the garbage collector
    /// tracks.
    ObjectsAndRefs,
}

/// Whether a field of type `ty` holds a reference of the kind `references`
/// names, itself or in a struct's fields.
fn holds_reference(
    ty: &TypeSig,
    generic_args: &[TypeSig],
    depth: usize,
    references: References,
) -> bool {
    if depth > MAX_NESTING {
        return false;
    }
    let struct_holds_reference = |value_type: &TypeDefOrRef, args: &[TypeSig]| {
        value_type.resolve().is_some_and(|definition| {
            let definition = definition.get();
            !definition.is_enum()
                && definition
                    .fields
                    .iter()
                    .map(|field| field.get())
                    .filter(|field| {
                        !field
                            .flags
                            .intersects(FieldFlags::Static | FieldFlags::Literal)
                    })
                    .any(|field| holds_reference(&field.signature.ty, args, depth + 1, references))
        })
    };
    match ty {
        TypeSig::Primitive(PrimitiveType::String | PrimitiveType::Object)
        | TypeSig::Class(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. } => true,
        TypeSig::ByRef(_) => references == References::ObjectsAndRefs,
        TypeSig::ValueType(value_type) => struct_holds_reference(value_type, &[]),
        TypeSig::GenericInst { generic, args } => match &**generic {
            TypeSig::ValueType(value_type) => {
                let args: Vec<TypeSig> = args
                    .iter()
                    .map(|arg| substitute(arg, generic_args))
                    .collect();
                struct_holds_reference(value_type, &args)
            }
            _ => true,
        },
        TypeSig::Var(index) => generic_args
            .get(*index as usize)
            .is_some_and(|arg| holds_reference(arg, &[], depth + 1, references)),
        TypeSig::Pinned(inner) | TypeSig::Modified { ty: inner, .. } => {
            holds_reference(inner, generic_args, depth, references)
        }
        TypeSig::Primitive(_) | TypeSig::Ptr(_) | TypeSig::FnPtr(_) | TypeSig::MVar(_) => false,
    }
}

/// Whether a field of type `ty` is itself an object reference.
fn is_object_reference(ty: &TypeSig, generic_args: &[TypeSig]) -> bool {
    match ty {
        TypeSig::Primitive(PrimitiveType::String | PrimitiveType::Object)
        | TypeSig::Class(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. } => true,
        TypeSig::GenericInst { generic, .. } => !matches!(&**generic, TypeSig::ValueType(_)),
        TypeSig::Var(index) => generic_args
            .get(*index as usize)
            .is_some_and(|arg| is_object_reference(arg, &[])),
        TypeSig::Pinned(inner) | TypeSig::Modified { ty: inner, .. } => {
            is_object_reference(inner, generic_args)
        }
        TypeSig::Primitive(_)
        | TypeSig::ValueType(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::FnPtr(_)
        | TypeSig::MVar(_) => false,
    }
}

/// Where the runtime puts each field of a struct that holds an object
/// reference and has no explicit layout: the object references first, then
/// the other fields that aren't structs from the largest to the smallest,
/// then the fields that are structs, each group in declared order and each
/// field at its own alignment. `is_reference` and `field_types` describe the
/// fields in declared order, and so do the offsets returned.
fn reference_first_offsets(
    is_reference: &[bool],
    field_types: &[Type],
    model: DataModel,
) -> Vec<usize> {
    let layouts: Vec<_> = field_types.iter().map(|ty| ty.layout(model)).collect();
    // The group a field is placed in, and its place within the group.
    let placement = |index: usize| {
        if is_reference[index] {
            (0, std::cmp::Reverse(0))
        } else if matches!(field_types[index], Type::Struct(_)) {
            (2, std::cmp::Reverse(0))
        } else {
            (1, std::cmp::Reverse(layouts[index].size))
        }
    };
    let mut order: Vec<usize> = (0..field_types.len()).collect();
    order.sort_by_key(|&index| placement(index));
    let mut offsets = vec![0; field_types.len()];
    let mut end = 0usize;
    for index in order {
        let offset = end.next_multiple_of(layouts[index].align.max(1));
        offsets[index] = offset;
        end = offset + layouts[index].size;
    }
    offsets
}

/// The native type of a value type the runtime lays out or passes by rules
/// of its own, whatever fields it declares, or why it has none. `None` for
/// every other type.
///
/// `type_name` is the namespace and name, with no type arguments:
/// `System.Int128`, `System.Numerics.Vector`1`.
pub fn runtime_defined_struct(type_name: &str) -> Option<std::result::Result<Type, &'static str>> {
    Some(match type_name {
        "System.Int128" | "System.UInt128" => {
            if cfg!(target_pointer_width = "64") {
                // Two 64-bit halves, the lower first, aligned to 16 bytes.
                Ok(Struct::builder()
                    .fields([Type::U64, Type::U64])
                    .align(16)
                    .build()
                    .into())
            } else {
                Err("a 128-bit integer's alignment on a 32-bit target isn't known")
            }
        }
        "System.Runtime.Intrinsics.Vector64`1"
        | "System.Runtime.Intrinsics.Vector128`1"
        | "System.Runtime.Intrinsics.Vector256`1"
        | "System.Runtime.Intrinsics.Vector512`1" => Err(
            "a hardware vector: the runtime passes and returns it in memory whatever its size, which a native struct of its fields isn't",
        ),
        "System.Numerics.Vector`1" => Err(
            "its size is that of the widest vector the processor has, which the runtime finds when it starts",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
