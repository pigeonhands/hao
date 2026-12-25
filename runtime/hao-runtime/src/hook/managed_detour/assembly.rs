//! The assembly made for one managed detour.
//!
//! ```csharp
//! class Hao.HookDetour {     // a struct, for a method of a struct
//!     struct Frame { nint Result, Returned, Handle, Argument0, …; }
//!
//!     // The hooked method's signature. An instance method when that is one:
//!     // `a` is then `this`, though of the hooked method's type.
//!     static R Detour(object a, ref byte b, S c) {
//!         pinned object pinnedA = a;
//!         pinned ref byte pinnedB = ref b;
//!         pinned object returned = null;
//!         R result = default;
//!         Frame frame = { &result, &returned, 0, &pinnedA, &pinnedB, &c };
//!         switch (callback(context, &frame)) {     // an unmanaged call
//!             case Return:       return result;    // `returned`, for an object
//!             case ReturnHandle: return TakeHandleTarget(frame.Handle);
//!             case Throw:        ExceptionDispatchInfo.Throw((Exception)TakeHandleTarget(frame.Handle));
//!         }
//!         return original(pinnedA, ref pinnedB, c);
//!     }
//!
//!     // *result (or *returned) = code(*arguments[0], …), or what it threw in
//!     // a new handle, and described.
//!     [UnmanagedCallersOnly]
//!     static void CallOriginal(nint code, nint* arguments, void* result, object* returned,
//!                              nint* exception, char** thrown);
//!
//!     // *slot = handle's object
//!     [UnmanagedCallersOnly]
//!     static void StoreObject(object* slot, nint handle);
//! }
//! ```
//!
//! `TakeHandleTarget` is the assembly's own `Hao.HandleHelpers`' (see
//! [`HandleHelpers`]).
//!
//! The detour is an ordinary managed frame and the callback is called through
//! an unmanaged `calli`, so the thread is outside managed code meanwhile, and
//! the collector can walk, and update, everything up the stack. The pinned
//! locals keep the addresses the callback is given valid for the whole call.
//! Nothing is thrown across the callback's native frames, and the original
//! runs once they are gone.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{
    ExceptionDispatchInfoMethod, SystemRuntimeInteropServicesType, SystemType,
};
use hao::prelude::*;

use super::passed::{HookedSignature, Passed};
use super::struct_copy::TypeCopies;
use crate::coreclr::loader::handle_helpers::HandleHelpers;
use crate::error::{Error, Result};

pub(super) const CLASS: &str = "Hao.HookDetour";
pub(super) const DETOUR: &str = "Detour";
pub(super) const CALL_ORIGINAL: &str = "CallOriginal";
pub(super) const STORE_OBJECT: &str = "StoreObject";

/// What the callback tells the detour to do. `Resume` is any other number.
pub(super) mod outcome {
    pub(in super::super) const RESUME: i32 = 0;
    pub(in super::super) const RETURN: i32 = 1;
    pub(in super::super) const RETURN_HANDLE: i32 = 2;
    pub(in super::super) const THROW: i32 = 3;
}

/// The addresses that are constants in the detour's code.
pub(super) struct Addresses {
    /// `extern "C" fn(context, *mut Frame) -> i32`.
    pub(super) callback: usize,
    pub(super) context: usize,
    /// Where the address of the original code is kept.
    pub(super) original: usize,
}

/// Builds the assembly `name` with a detour for `signature`.
pub(super) fn assembly(
    major: u16,
    name: &str,
    signature: &HookedSignature,
    addresses: &Addresses,
) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            name,
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );
        let mut types = TypeCopies::new(&mut module);
        let args = signature
            .args
            .iter()
            .map(|passed| types.managed_type(passed))
            .collect::<hao::error::Result<Vec<_>>>()?;
        let returns = types.managed_type(&signature.returns)?;
        let target = Target {
            signature: if signature.has_this {
                MethodSig::new_instance(returns, args[1..].to_vec())
            } else {
                MethodSig::new_static(returns, args.clone())
            },
            args,
        };

        let helpers = HandleHelpers::define(&mut module)?;
        let throw = module.import_well_known_method(ExceptionDispatchInfoMethod::Throw)?;
        let unmanaged_callers_only = module
            .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)?;
        let frame = Frame::declare(&mut module, target.args.len())?;

        // A struct's `this` is a `ref`, and a class's an object.
        let is_struct = signature.has_this && matches!(signature.args[0], Passed::ByRef);
        let (base, attributes) = if is_struct {
            let attributes = TypeAttributes::Sealed | TypeAttributes::SequentialLayout;
            (SystemType::ValueType, attributes)
        } else {
            (SystemType::Object, TypeAttributes::empty())
        };
        let base = module.corlib_type(base)?;
        let class = module.add_type(TypeDef::new(
            TypeAttributes::Public | attributes,
            "Hao",
            "HookDetour",
            Some(base),
        ));
        let detour = if signature.has_this {
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig,
                DETOUR,
                target.signature.clone(),
            )
        } else {
            Method::public_static(DETOUR, target.signature.clone())
        };
        class.add_method(
            detour.with_body(
                DetourBody {
                    signature,
                    target: &target,
                    frame: &frame,
                    helpers: &helpers,
                    throw,
                    addresses,
                }
                .build(),
            ),
        );
        class.add_method(
            Method::public_static(
                CALL_ORIGINAL,
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT; 6]),
            )
            .with_attribute(unmanaged_callers_only.clone())
            .with_body(call_original_body(signature, &target, &helpers)),
        );
        class.add_method(
            Method::public_static(
                STORE_OBJECT,
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT; 2]),
            )
            .with_attribute(unmanaged_callers_only)
            .with_body(store_object_body(&helpers)),
        );
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build a hook's detour: {e}")))
}

/// The hooked method's signature, in the detour's assembly.
struct Target {
    signature: MethodSig,
    /// The type of each argument, `this` first where there is one.
    args: Vec<TypeSig>,
}

/// The struct the callback gets the address of, all of `nint`s.
struct Frame {
    ty: TypeSig,
    result: MemberToken,
    returned: MemberToken,
    handle: MemberToken,
    arguments: Vec<MemberToken>,
}

impl Frame {
    fn declare(module: &mut Module, argument_count: usize) -> hao::error::Result<Self> {
        let value_type = module.corlib_type(SystemType::ValueType)?;
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
            "Hao",
            "Frame",
            Some(value_type),
        ));
        let field = |name: String| -> MemberToken {
            ty.add_field(Field::new(
                FieldFlags::Public,
                name,
                FieldSig::new(TypeSig::NATIVE_INT),
            ))
            .into()
        };
        Ok(Self {
            result: field("Result".to_owned()),
            returned: field("Returned".to_owned()),
            handle: field("Handle".to_owned()),
            arguments: (0..argument_count)
                .map(|index| field(format!("Argument{index}")))
                .collect(),
            ty: TypeSig::ValueType(TypeDefOrRef::TypeDef(ty)),
        })
    }
}

struct DetourBody<'a> {
    signature: &'a HookedSignature,
    target: &'a Target,
    frame: &'a Frame,
    helpers: &'a HandleHelpers,
    throw: MemberToken,
    addresses: &'a Addresses,
}

/// Where a detour's argument is, for the callback and for the original.
#[derive(Clone, Copy)]
enum Place {
    Argument(u16),
    /// A pinned local holding it.
    Local(u16),
}

impl DetourBody<'_> {
    fn build(&self) -> MethodBody {
        let pinned = |ty: TypeSig| TypeSig::Pinned(Box::new(ty));
        Emitter::build(|e| {
            let frame = e.declare_local(self.frame.ty.clone());
            let returned = e.declare_local(pinned(TypeSig::OBJECT));
            let result = match self.signature.returns {
                Passed::Nothing | Passed::Object => None,
                Passed::Boolean
                | Passed::Primitive(_)
                | Passed::ByRef
                | Passed::Pointer
                | Passed::Struct(_) => Some(e.declare_local(self.target.signature.ret.clone())),
            };
            let places: Vec<Place> = (0u16..)
                .zip(&self.signature.args)
                .map(|(index, passed)| match passed {
                    Passed::Object | Passed::ByRef => {
                        let ty = self.target.args[usize::from(index)].clone();
                        let local = e.declare_local(pinned(ty));
                        e.ldarg(index).stloc(local);
                        Place::Local(local)
                    }
                    Passed::Nothing
                    | Passed::Boolean
                    | Passed::Primitive(_)
                    | Passed::Pointer
                    | Passed::Struct(_) => Place::Argument(index),
                })
                .collect();

            if let Some(result) = result {
                e.ldloca(frame).ldloca(result).op(OpCode::Conv_U);
                e.stfld(self.frame.result.clone());
            }
            e.ldloca(frame).ldloca(returned).op(OpCode::Conv_U);
            e.stfld(self.frame.returned.clone());
            for (place, field) in places.iter().zip(&self.frame.arguments) {
                e.ldloca(frame);
                match *place {
                    Place::Argument(index) => e.ldarga(index),
                    Place::Local(local) => e.ldloca(local),
                };
                e.op(OpCode::Conv_U).stfld(field.clone());
            }

            let outcome = e.declare_local(TypeSig::INT32);
            e.ldc_i8(self.addresses.context as i64).op(OpCode::Conv_I);
            e.ldloca(frame).op(OpCode::Conv_U);
            e.ldc_i8(self.addresses.callback as i64).op(OpCode::Conv_I);
            e.calli(MethodSig::native(
                TypeSig::INT32,
                vec![TypeSig::NATIVE_INT; 2],
            ));
            e.stloc(outcome);

            let [resume, returns, takes_handle, throws] = [(); 4].map(|()| e.label());
            for (value, label) in [
                (outcome::RESUME, resume),
                (outcome::RETURN, returns),
                (outcome::RETURN_HANDLE, takes_handle),
                (outcome::THROW, throws),
            ] {
                e.ldloc(outcome).ldc_i4(value).branch(OpCode::Beq, label);
            }

            e.mark(resume);
            for place in &places {
                match *place {
                    Place::Argument(index) => e.ldarg(index),
                    Place::Local(local) => e.ldloc(local),
                };
            }
            e.ldc_i8(self.addresses.original as i64)
                .op(OpCode::Conv_I)
                .op(OpCode::Ldind_I);
            e.calli(self.target.signature.clone()).ret();

            e.mark(returns);
            match (&self.signature.returns, result) {
                (Passed::Object, _) => {
                    e.ldloc(returned);
                }
                (_, Some(result)) => {
                    e.ldloc(result);
                }
                (_, None) => {}
            }
            e.ret();

            e.mark(takes_handle);
            if matches!(self.signature.returns, Passed::Object) {
                self.take_handle(e, frame);
                e.ret();
            } else {
                e.branch(OpCode::Br, resume);
            }

            e.mark(throws);
            self.take_handle(e, frame);
            e.castclass(self.helpers.exception.clone())
                .call(self.throw.clone());
            // Not reached.
            e.ldnull().throw();
        })
    }

    /// Pushes the object of the handle in the frame, freeing the handle.
    fn take_handle(&self, e: &mut Emitter, frame: u16) {
        e.ldloca(frame).ldfld(self.frame.handle.clone());
        e.call(self.helpers.take_handle_target.clone());
    }
}

fn store_object_body(helpers: &HandleHelpers) -> MethodBody {
    hao::managed_body! {
        methods { handle_target: static helpers.handle_target },
        params(slot: *object, handle: nint),
        result: (),
        body { *slot = handle_target(handle); },
    }
}

fn call_original_body(
    signature: &HookedSignature,
    target: &Target,
    helpers: &HandleHelpers,
) -> MethodBody {
    const CODE: u16 = 0;
    const ARGUMENTS: u16 = 1;
    const RESULT: u16 = 2;
    const RETURNED: u16 = 3;
    const EXCEPTION: u16 = 4;
    const THROWN: u16 = 5;
    Emitter::build(|e| {
        let caught = e.declare_local(TypeSig::Class(helpers.exception.clone()));
        e.try_catch(
            helpers.exception.clone(),
            |e| {
                // The address the result is stored to goes under the call.
                match signature.returns {
                    Passed::Nothing => {}
                    Passed::Object => {
                        e.ldarg(RETURNED);
                    }
                    Passed::Boolean
                    | Passed::Primitive(_)
                    | Passed::ByRef
                    | Passed::Pointer
                    | Passed::Struct(_) => {
                        e.ldarg(RESULT);
                    }
                }
                for (index, ty) in target.args.iter().enumerate() {
                    e.ldarg(ARGUMENTS)
                        .ldc_i4((index * size_of::<usize>()) as i32)
                        .op(OpCode::Add)
                        .op(OpCode::Ldind_I);
                    e.load_indirect(ty);
                }
                e.ldarg(CODE).calli(target.signature.clone());
                if !matches!(signature.returns, Passed::Nothing) {
                    e.store_indirect(&target.signature.ret);
                }
            },
            |e| {
                e.stloc(caught);
                e.ldloc(caught).ldarg(EXCEPTION).ldarg(THROWN);
                e.call(helpers.keep_and_describe.clone());
            },
        );
        e.ret();
    })
}
