//! Reflection-backed helpers: method invocation and field/string loads and
//! stores through the `.cctor`-resolved member tables.

use hao::dotnet::il::OpCode;
use hao::prelude::well_known::BindingFlags;
use hao::prelude::*;

use super::stack::{pop_object, push_object, stack_params, StackHelpers};
use super::{add_helper, HaoVmType, Imports, VmFields};

/// `System.Reflection.BindingFlags.DoNotWrapExceptions`. Passed to
/// `MethodBase`/`ConstructorInfo` `Invoke` so an exception thrown by the
/// invoked method propagates as itself, rather than being wrapped in a
/// `TargetInvocationException` that the (virtualized) caller's `catch` would
/// miss.
const DO_NOT_WRAP_EXCEPTIONS: i32 = BindingFlags::DO_NOT_WRAP_EXCEPTIONS.bits();

/// Handles to the reflection helper methods.
pub(super) struct ReflectionHelpers {
    pub(super) invoke: Entry<Method>,
    pub(super) load_field: Entry<Method>,
    pub(super) load_str: Entry<Method>,
    pub(super) load_sfld: Entry<Method>,
    pub(super) store_sfld: Entry<Method>,
    pub(super) store_field: Entry<Method>,
}

/// Emits `Invoke` and the field/string load and store helpers.
pub(super) fn emit_reflection_helpers(
    vm: &HaoVmType,
    stack_helpers: &StackHelpers,
) -> ReflectionHelpers {
    let HaoVmType {
        holder,
        imports,
        fields,
    } = vm;
    let Imports {
        object,
        ctor_info,
        method_base_sig,
        mb_invoke,
        ctor_invoke,
        field_get,
        field_set,
        ..
    } = imports;
    let VmFields {
        methods_f,
        fields_f,
        strings_f,
        ..
    } = fields;
    let StackHelpers { push, pop, .. } = stack_helpers;
    let helper = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        add_helper(holder, name, ret, params, body)
    };

    // Invoke(stack, ref sp, idx, argc, flags): pop argc args (reverse) into object[], pop a
    // receiver when HAS_THIS, invoke Methods[idx] (ctor builds a new object),
    // push the result when PUSH_RESULT / a ctor.
    use crate::protections::vm::isa::call_flags;
    let object_for_invoke = object.clone();
    let invoke = helper(
        "Invoke",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32, TypeSig::INT32, TypeSig::INT32]),
        Emitter::build(|e| {
            let a = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
            let i = e.declare_local(TypeSig::INT32);
            let recv = e.declare_local(TypeSig::OBJECT);
            let mb = e.declare_local(method_base_sig.clone());
            // a = new object[argc];
            e.ldarg(3).newarr(object_for_invoke.clone()).stloc(a);
            // for (i = argc - 1; i >= 0; i--) a[i] = Pop();
            e.ldarg(3).ldc_i4(1).op(OpCode::Sub).stloc(i);
            let top = e.label();
            let after = e.label();
            e.mark(top);
            e.ldloc(i).ldc_i4(0).branch(OpCode::Blt, after);
            e.ldloc(a).ldloc(i);
            pop_object(e, pop);
            e.op(OpCode::Stelem_Ref);
            e.ldloc(i).ldc_i4(1).op(OpCode::Sub).stloc(i);
            e.branch(OpCode::Br, top);
            e.mark(after);
            // recv = (flags & HAS_THIS) ? Pop() : null;
            e.ldnull().stloc(recv);
            let no_this = e.label();
            e.ldarg(4)
                .ldc_i4(call_flags::HAS_THIS as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, no_this);
            pop_object(e, pop).stloc(recv);
            e.mark(no_this);
            // mb = Methods[idx];
            e.ldsfld(methods_f.clone())
                .ldarg(2)
                .op(OpCode::Ldelem_Ref)
                .stloc(mb);
            let not_ctor = e.label();
            let done = e.label();
            e.ldarg(4)
                .ldc_i4(call_flags::IS_CTOR as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, not_ctor);
            // ((ConstructorInfo)mb).Invoke(DoNotWrapExceptions, null, a, null); push(result);
            e.ldloc(mb)
                .castclass(ctor_info.clone())
                .ldc_i4(DO_NOT_WRAP_EXCEPTIONS)
                .ldnull()
                .ldloc(a)
                .ldnull()
                .callvirt(ctor_invoke.clone());
            push_object(e, push);
            e.branch(OpCode::Br, done);
            e.mark(not_ctor);
            // r = mb.Invoke(recv, DoNotWrapExceptions, null, a, null);
            // if (flags & PUSH_RESULT) push(r);
            e.ldloc(mb)
                .ldloc(recv)
                .ldc_i4(DO_NOT_WRAP_EXCEPTIONS)
                .ldnull()
                .ldloc(a)
                .ldnull()
                .callvirt(mb_invoke.clone());
            let r = e.declare_local(TypeSig::OBJECT);
            e.stloc(r);
            let no_push = e.label();
            e.ldarg(4)
                .ldc_i4(call_flags::PUSH_RESULT as i32)
                .op(OpCode::And)
                .branch(OpCode::Brfalse, no_push);
            e.ldloc(r);
            push_object(e, push);
            e.mark(no_push);
            e.mark(done);
            e.ret();
        }),
    );
    // LoadField(stack, ref sp, idx): obj = Pop(); Push(Fields[idx].GetValue(obj));
    let load_field = helper(
        "LoadField",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let obj = e.declare_local(TypeSig::OBJECT);
            pop_object(e, pop).stloc(obj);
            e.ldsfld(fields_f.clone()).ldarg(2).op(OpCode::Ldelem_Ref);
            e.ldloc(obj).callvirt(field_get.clone());
            push_object(e, push);
            e.ret();
        }),
    );
    // LoadStr(stack, ref sp, idx): Push(Strings[idx]);
    let load_str = helper(
        "LoadStr",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32]),
        Emitter::build(|e| {
            e.ldsfld(strings_f.clone()).ldarg(2).op(OpCode::Ldelem_Ref);
            push_object(e, push);
            e.ret();
        }),
    );
    // LoadStaticField(stack, ref sp, idx): Push(Fields[idx].GetValue(null));  (static → null obj)
    let load_sfld = helper(
        "LoadStaticField",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32]),
        Emitter::build(|e| {
            e.ldsfld(fields_f.clone()).ldarg(2).op(OpCode::Ldelem_Ref);
            e.ldnull().callvirt(field_get.clone());
            push_object(e, push);
            e.ret();
        }),
    );
    // StoreStaticField(stack, ref sp, idx): v = Pop(); Fields[idx].SetValue(null, v);
    let store_sfld = helper(
        "StoreStaticField",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            pop_object(e, pop).stloc(v);
            e.ldsfld(fields_f.clone()).ldarg(2).op(OpCode::Ldelem_Ref);
            e.ldnull().ldloc(v).callvirt(field_set.clone()).ret();
        }),
    );
    // StoreField(stack, ref sp, idx): v = Pop(); obj = Pop(); Fields[idx].SetValue(obj, v);
    // CIL `stfld` pushes receiver then value, so the value is on top.
    let store_field = helper(
        "StoreField",
        TypeSig::VOID,
        stack_params(vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let v = e.declare_local(TypeSig::OBJECT);
            let obj = e.declare_local(TypeSig::OBJECT);
            pop_object(e, pop).stloc(v);
            pop_object(e, pop).stloc(obj);
            e.ldsfld(fields_f.clone()).ldarg(2).op(OpCode::Ldelem_Ref);
            e.ldloc(obj).ldloc(v).callvirt(field_set.clone()).ret();
        }),
    );

    ReflectionHelpers {
        invoke,
        load_field,
        load_str,
        load_sfld,
        store_sfld,
        store_field,
    }
}
