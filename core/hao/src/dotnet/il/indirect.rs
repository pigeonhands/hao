//! Loads and stores through a pointer or managed reference, with the opcode
//! picked from the type pointed to.

use super::{Emitter, MemberToken, OpCode};
use crate::dotnet::signature::{PrimitiveType, TypeSig};

/// How a value of some type is loaded from and stored to an address.
enum Access {
    /// A type with its own `ldind.*` and `stind.*`.
    Opcodes { load: OpCode, store: OpCode },
    /// Any other type: `ldobj T` / `stobj T`.
    Object(MemberToken),
}

fn access(pointee: &TypeSig) -> Access {
    let pointee = pointee.unmodified();
    let (load, store) = match pointee {
        TypeSig::Primitive(primitive) => match primitive {
            PrimitiveType::I1 => (OpCode::Ldind_I1, OpCode::Stind_I1),
            PrimitiveType::U1 | PrimitiveType::Boolean => (OpCode::Ldind_U1, OpCode::Stind_I1),
            PrimitiveType::I2 => (OpCode::Ldind_I2, OpCode::Stind_I2),
            PrimitiveType::U2 | PrimitiveType::Char => (OpCode::Ldind_U2, OpCode::Stind_I2),
            PrimitiveType::I4 => (OpCode::Ldind_I4, OpCode::Stind_I4),
            PrimitiveType::U4 => (OpCode::Ldind_U4, OpCode::Stind_I4),
            PrimitiveType::I8 | PrimitiveType::U8 => (OpCode::Ldind_I8, OpCode::Stind_I8),
            PrimitiveType::R4 => (OpCode::Ldind_R4, OpCode::Stind_R4),
            PrimitiveType::R8 => (OpCode::Ldind_R8, OpCode::Stind_R8),
            PrimitiveType::I | PrimitiveType::U => (OpCode::Ldind_I, OpCode::Stind_I),
            PrimitiveType::String | PrimitiveType::Object => (OpCode::Ldind_Ref, OpCode::Stind_Ref),
            // Not valid behind a pointer; the runtime rejects the `ldobj`.
            PrimitiveType::TypedByRef | PrimitiveType::Void => {
                return Access::Object(MemberToken::for_type(pointee))
            }
        },
        TypeSig::Ptr(_) | TypeSig::ByRef(_) | TypeSig::FnPtr(_) => {
            (OpCode::Ldind_I, OpCode::Stind_I)
        }
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => {
            (OpCode::Ldind_Ref, OpCode::Stind_Ref)
        }
        // `ldobj`/`stobj` take reference types too, so a generic instance or
        // parameter needs no telling apart.
        TypeSig::ValueType(_)
        | TypeSig::GenericInst { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_)
        | TypeSig::Pinned(_)
        | TypeSig::Modified { .. } => return Access::Object(MemberToken::for_type(pointee)),
    };
    Access::Opcodes { load, store }
}

impl Emitter {
    /// Pops an address and pushes the value of type `pointee` it points to:
    /// the `ldind.*` for a primitive, pointer or reference, `ldobj` for a
    /// struct.
    ///
    /// ```
    /// use hao::dotnet::{
    ///     il::{Emitter, OpCode},
    ///     signature::TypeSig,
    /// };
    ///
    /// // static float Read(float* address) => *address;
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).load_indirect(&TypeSig::FLOAT32).ret();
    /// });
    /// assert_eq!(body.instructions[1].opcode, OpCode::Ldind_R4);
    /// ```
    pub fn load_indirect(&mut self, pointee: &TypeSig) -> &mut Self {
        match access(pointee) {
            Access::Opcodes { load, .. } => self.op(load),
            Access::Object(token) => self.ldobj(token),
        }
    }

    /// Pops an address and a value of type `pointee` and stores the value
    /// there: the `stind.*` for a primitive, pointer or reference, `stobj` for
    /// a struct.
    ///
    /// ```
    /// use hao::dotnet::{
    ///     il::{Emitter, OpCode},
    ///     signature::TypeSig,
    /// };
    ///
    /// // static void Write(ref object target, object value) => target = value;
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ldarg(1).store_indirect(&TypeSig::OBJECT).ret();
    /// });
    /// assert_eq!(body.instructions[2].opcode, OpCode::Stind_Ref);
    /// ```
    pub fn store_indirect(&mut self, pointee: &TypeSig) -> &mut Self {
        match access(pointee) {
            Access::Opcodes { store, .. } => self.op(store),
            Access::Object(token) => self.stobj(token),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::SystemType;
    use crate::dotnet::il::{Instruction, Operand};
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::Module;

    fn load_and_store(pointee: &TypeSig) -> [Instruction; 2] {
        let body = Emitter::build(|e| {
            e.load_indirect(pointee).store_indirect(pointee);
        });
        body.instructions.try_into().expect("one load, one store")
    }

    #[test]
    fn opcodes_match_the_pointee() {
        for (pointee, load, store) in [
            (TypeSig::SBYTE, OpCode::Ldind_I1, OpCode::Stind_I1),
            (TypeSig::U1, OpCode::Ldind_U1, OpCode::Stind_I1),
            (TypeSig::BOOL, OpCode::Ldind_U1, OpCode::Stind_I1),
            (TypeSig::INT16, OpCode::Ldind_I2, OpCode::Stind_I2),
            (TypeSig::UINT16, OpCode::Ldind_U2, OpCode::Stind_I2),
            (TypeSig::CHAR, OpCode::Ldind_U2, OpCode::Stind_I2),
            (TypeSig::INT32, OpCode::Ldind_I4, OpCode::Stind_I4),
            (TypeSig::UINT32, OpCode::Ldind_U4, OpCode::Stind_I4),
            (TypeSig::INT64, OpCode::Ldind_I8, OpCode::Stind_I8),
            (TypeSig::UINT64, OpCode::Ldind_I8, OpCode::Stind_I8),
            (TypeSig::NATIVE_INT, OpCode::Ldind_I, OpCode::Stind_I),
            (TypeSig::NATIVE_UINT, OpCode::Ldind_I, OpCode::Stind_I),
            (TypeSig::FLOAT32, OpCode::Ldind_R4, OpCode::Stind_R4),
            (TypeSig::FLOAT64, OpCode::Ldind_R8, OpCode::Stind_R8),
            (TypeSig::OBJECT, OpCode::Ldind_Ref, OpCode::Stind_Ref),
            (TypeSig::STRING, OpCode::Ldind_Ref, OpCode::Stind_Ref),
            (
                TypeSig::sz_array(TypeSig::INT32),
                OpCode::Ldind_Ref,
                OpCode::Stind_Ref,
            ),
            (
                TypeSig::ptr(TypeSig::INT32),
                OpCode::Ldind_I,
                OpCode::Stind_I,
            ),
        ] {
            let [loaded, stored] = load_and_store(&pointee);
            assert_eq!((loaded.opcode, stored.opcode), (load, store), "{pointee:?}");
        }
    }

    #[test]
    fn a_struct_is_moved_by_its_token() {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let guid = module.corlib_type(SystemType::Guid).unwrap();
        let [load, store] = load_and_store(&TypeSig::value_type(guid.clone()));
        assert_eq!((load.opcode, store.opcode), (OpCode::Ldobj, OpCode::Stobj));
        assert_eq!(load.operand, Operand::Token(guid.clone().into()));
        assert_eq!(store.operand, Operand::Token(guid.into()));
    }
}
