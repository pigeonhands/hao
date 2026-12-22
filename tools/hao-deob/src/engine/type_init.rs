//! Type initializers (`.cctor`s) as something a call or field access may run.
//!
//! The first use of a type runs its `.cctor`, so a rewrite that removes a use
//! (a call replaced by its result, a caller redirected past a forwarder) may
//! remove the one that ran it. That is only invisible when the `.cctor` does
//! nothing but set up the type's own statics.

use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::TypeAttributes;

/// Whether calling a method of `owner` may be what runs a type initializer:
/// the type has a `.cctor`, and isn't marked to run it only on its first
/// static field access.
pub(crate) fn runs_initializer_when_called(owner: &TypeDef) -> bool {
    !owner.flags.contains(TypeAttributes::BeforeFieldInit) && initializer(owner).is_some()
}

/// The `.cctor` of `owner`.
fn initializer(owner: &TypeDef) -> Option<Entry<Method>> {
    owner
        .methods
        .iter()
        .find(|method| method.get().is_cctor())
        .cloned()
}

/// Whether running `owner`'s `.cctor` can't be observed apart from the values
/// of `owner`'s own statics: it has none, or its body only computes values,
/// allocates arrays and delegates, and stores into the type's own statics.
/// Anything else (a call, a store elsewhere, an instruction that may throw on
/// its operands) counts as observable.
pub(crate) fn initializes_silently(owner: &Entry<TypeDef>) -> bool {
    let Some(initializer) = initializer(&owner.get()) else {
        return true;
    };
    let initializer = initializer.get();
    initializer
        .body
        .as_ref()
        .is_some_and(|body| is_silent(body, owner))
}

fn is_silent(body: &MethodBody, owner: &Entry<TypeDef>) -> bool {
    body.exception_handlers.is_empty()
        && body
            .instructions
            .iter()
            .all(|instruction| is_silent_instruction(instruction, owner))
}

fn is_silent_instruction(instruction: &Instruction, owner: &Entry<TypeDef>) -> bool {
    match instruction.opcode {
        OpCode::Ret | OpCode::Nop | OpCode::Ldftn | OpCode::Ldtoken | OpCode::Newarr => true,
        OpCode::Stsfld => match &instruction.operand {
            Operand::Token(MemberToken::Field(field)) => {
                field.get().declaring_type.upgrade().as_ref() == Some(owner)
            }
            _ => false,
        },
        // Only a delegate's constructor: it runs no code of the module.
        OpCode::Newobj => match &instruction.operand {
            Operand::Token(MemberToken::Method(constructor)) => constructor
                .get()
                .declaring_type
                .upgrade()
                .is_some_and(|declaring| declaring.get().is_delegate()),
            _ => false,
        },
        opcode => opcode.is_pure(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    fn class_with_initializer(
        build: impl FnOnce(&mut Emitter, &Entry<Field>),
    ) -> (Module, Entry<TypeDef>) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let class = module.add_static_class("T", "C").unwrap();
        let field = class.add_field(Field::new(
            FieldFlags::Private | FieldFlags::Static,
            "value",
            FieldSig { ty: TypeSig::INT32 },
        ));
        class.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            build(e, &field);
            e.ret();
        })));
        (module, class)
    }

    #[test]
    fn storing_constants_into_own_statics_is_silent() {
        let (_module, class) = class_with_initializer(|e, field| {
            e.ldc_i4(1).ldc_i4(2).op(OpCode::Add).stsfld(field.clone());
        });
        assert!(initializes_silently(&class));
        assert!(runs_initializer_when_called(&class.get()));
    }

    #[test]
    fn a_call_is_observable() {
        let (mut module, class) = class_with_initializer(|_, _| {});
        let other = module.add_static_class("T", "Other").unwrap();
        let callee = other.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ret();
                }),
            ),
        );
        let initializer = initializer(&class.get()).unwrap();
        initializer.edit_body(|body| {
            *body = Emitter::build(|e| {
                e.call(callee.clone()).ret();
            });
        });
        assert!(!initializes_silently(&class));
    }

    #[test]
    fn a_type_without_an_initializer_runs_none() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let class = module.add_static_class("T", "C").unwrap();
        assert!(initializes_silently(&class));
        assert!(!runs_initializer_when_called(&class.get()));
    }
}
