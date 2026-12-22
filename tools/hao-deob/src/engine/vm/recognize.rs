//! Structural recognition of the interpreter type and of the stubs that call
//! into it.

use super::{recover_tables, VmTables};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Const, SlotAccess};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::SystemType;

/// A recognised interpreter: its type, and the tables its `.cctor` builds.
pub(super) struct Interpreter {
    pub(super) ty: Entry<TypeDef>,
    pub(super) tables: VmTables,
}

/// Finds the VM interpreter type by its **structural** surface, independent of
/// any name: a `.cctor`, a `(int32, object[]) -> object` dispatch method, and
/// static array fields the `.cctor` fills that recover into a complete
/// [`VmTables`] by shape.
pub(super) fn find_interpreter(module: &Module) -> Option<Interpreter> {
    module.all_types().into_iter().find_map(|ty| {
        let has_surface = {
            let td = ty.get();
            td.methods.iter().any(|m| m.get().is_cctor())
                && td.methods.iter().any(|m| is_run_shape(&m.get()))
        };
        // Recovering the tables is the decisive signal; the surface check
        // keeps it to the handful of types that could be an interpreter.
        let tables = has_surface.then(|| recover_tables(&ty)).flatten()?;
        Some(Interpreter { ty, tables })
    })
}

/// Whether `md` has the interpreter entry shape: a static `(int32, object[]) ->
/// object` method — the `Run(methodId, args)` dispatcher the stubs call.
pub(super) fn is_run_shape(md: &Method) -> bool {
    let sig = &md.signature;
    md.is_static()
        && md.body.is_some()
        && sig.params.len() == 2
        && sig_is_int32(&sig.params[0])
        && matches!(&sig.params[1], TypeSig::SzArray(e) if sig_is_object(e))
        && sig_is_object(&sig.ret)
}

/// Whether a signature type is `System.Object`, in either encoding: the compact
/// `ELEMENT_TYPE_OBJECT` primitive, or a named reference. BCL names survive any
/// rename, so this is rename-independent.
pub(super) fn sig_is_object(ty: &TypeSig) -> bool {
    ty.is_well_known(SystemType::Object)
}

/// Whether a signature type is `System.Int32`, in either encoding (compact
/// primitive or a named reference).
fn sig_is_int32(ty: &TypeSig) -> bool {
    ty.is_well_known(SystemType::Int32)
}

/// Every virtualized-method stub, as `(methodId, method)`: each method whose
/// whole body is [`stub_method_id`]'s shape.
pub(super) fn find_stubs(
    module: &Module,
    interpreter: &Entry<TypeDef>,
) -> Vec<(i32, Entry<Method>)> {
    module
        .all_methods()
        .into_iter()
        .filter_map(|method| {
            let id = stub_method_id(&method.get(), interpreter)?;
            Some((id, method))
        })
        .collect()
}

/// The method id `method` runs in the interpreter, when its body does nothing
/// but that:
///
/// ```text
/// ldc.i4 <methodId>
/// ldc.i4 <n>; newarr object                      // n = the method's arguments
/// (dup; ldc.i4 <i>; ldarg <i>; [box T]; stelem.ref) for i in 0..n
/// call <a dispatch method of the interpreter>
/// [unbox.any T | castclass T | pop]
/// ret
/// ```
///
/// The stub is replaced by the method's code, which reads argument `i` where
/// the interpreter read `args[i]`; a body of any other shape (arguments
/// passed in another order, something done before or after the call) isn't
/// equivalent to that and is left alone.
fn stub_method_id(method: &Method, interpreter: &Entry<TypeDef>) -> Option<i32> {
    let body = method.body.as_ref()?;
    if !body.exception_handlers.is_empty() {
        return None;
    }
    let mut code = body
        .instructions
        .iter()
        .filter(|insn| insn.opcode != OpCode::Nop)
        .peekable();
    let next_i4 = |code: &mut std::iter::Peekable<_>| -> Option<i32> {
        let insn: &Instruction = code.next()?;
        match insn.const_value() {
            Some(Const::I4(value)) => Some(value),
            _ => None,
        }
    };

    let id = next_i4(&mut code)?;
    let argument_count = method.signature.params.len() + usize::from(method.signature.has_this());
    if usize::try_from(next_i4(&mut code)?).ok()? != argument_count {
        return None;
    }
    if code.next()?.opcode != OpCode::Newarr {
        return None;
    }
    for index in 0..argument_count {
        if code.next()?.opcode != OpCode::Dup {
            return None;
        }
        if usize::try_from(next_i4(&mut code)?).ok()? != index {
            return None;
        }
        let load = code.next()?;
        if load.arg_access() != Some((SlotAccess::Load, u16::try_from(index).ok()?)) {
            return None;
        }
        if code.peek().is_some_and(|insn| insn.opcode == OpCode::Box) {
            code.next();
        }
        if code.next()?.opcode != OpCode::Stelem_Ref {
            return None;
        }
    }
    if !calls_dispatch(code.next()?, interpreter) {
        return None;
    }
    let mut last = code.next()?;
    if matches!(
        last.opcode,
        OpCode::Unbox_Any | OpCode::Castclass | OpCode::Pop
    ) {
        last = code.next()?;
    }
    (last.opcode == OpCode::Ret && code.next().is_none()).then_some(id)
}

/// Whether `insn` calls a dispatch method of `interpreter`, by identity.
fn calls_dispatch(insn: &Instruction, interpreter: &Entry<TypeDef>) -> bool {
    if insn.opcode != OpCode::Call {
        return false;
    }
    let Some(MemberToken::Method(callee)) = insn.callee() else {
        return false;
    };
    let callee = callee.get();
    callee.declaring_type.upgrade().as_ref() == Some(interpreter) && is_run_shape(&callee)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    /// An interpreter-shaped type with its dispatch method, a type to hold
    /// stubs, `object`, and the module that keeps them alive.
    fn interpreter_and_holder() -> (
        Entry<TypeDef>,
        Entry<Method>,
        Entry<TypeDef>,
        TypeDefOrRef,
        Module,
    ) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let interpreter = module.add_static_class("T", "Interpreter").unwrap();
        let dispatch = interpreter.add_method(
            Method::public_static(
                "Dispatch",
                MethodSig::new_static(
                    TypeSig::OBJECT,
                    vec![TypeSig::INT32, TypeSig::sz_array(TypeSig::OBJECT)],
                ),
            )
            .with_body(Emitter::build(|e| {
                e.ldnull().ret();
            })),
        );
        let holder = module.add_static_class("T", "Holder").unwrap();
        (interpreter, dispatch, holder, object, module)
    }

    fn method(holder: &Entry<TypeDef>, body: MethodBody) -> Entry<Method> {
        holder.add_method(
            Method::public_static(
                "M",
                MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::OBJECT, TypeSig::OBJECT]),
            )
            .with_body(body),
        )
    }

    /// The stub of a two-argument method, passing its arguments in `order`.
    fn stub(dispatch: &Entry<Method>, object: &TypeDefOrRef, order: [u16; 2]) -> MethodBody {
        Emitter::build(|e| {
            e.ldc_i4(5).ldc_i4(2).newarr(object.clone());
            for (index, argument) in order.into_iter().enumerate() {
                e.dup().ldc_i4(index as i32).ldarg(argument);
                e.op(OpCode::Stelem_Ref);
            }
            e.call(dispatch.clone()).ret();
        })
    }

    #[test]
    fn the_stub_shape_gives_its_method_id() {
        let (interpreter, dispatch, holder, object, _module) = interpreter_and_holder();
        let stub = method(&holder, stub(&dispatch, &object, [0, 1]));
        assert_eq!(stub_method_id(&stub.get(), &interpreter), Some(5));
    }

    #[test]
    fn arguments_passed_in_another_order_are_not_a_stub() {
        let (interpreter, dispatch, holder, object, _module) = interpreter_and_holder();
        let swapped = method(&holder, stub(&dispatch, &object, [1, 0]));
        assert_eq!(stub_method_id(&swapped.get(), &interpreter), None);
    }

    #[test]
    fn a_method_that_merely_calls_the_dispatcher_is_not_a_stub() {
        let (interpreter, dispatch, holder, _, _module) = interpreter_and_holder();
        // return Dispatch(arg0 == null ? 0 : 1, null), starting with a constant.
        let caller = method(
            &holder,
            Emitter::build(|e| {
                e.ldc_i4(0).pop();
                e.ldarg(0).ldnull().op(OpCode::Cgt_Un);
                e.ldnull().call(dispatch.clone()).ret();
            }),
        );
        assert_eq!(stub_method_id(&caller.get(), &interpreter), None);
    }

    #[test]
    fn a_call_to_a_namesake_of_the_dispatcher_is_not_a_stub() {
        let (interpreter, _, holder, object, _module) = interpreter_and_holder();
        let (_, other_dispatch, _, _, _other_module) = interpreter_and_holder();
        let stub = method(&holder, stub(&other_dispatch, &object, [0, 1]));
        assert_eq!(stub_method_id(&stub.get(), &interpreter), None);
    }
}
