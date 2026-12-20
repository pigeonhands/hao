//! [`Value`]'s equality and `Debug` output, which follow references by
//! identity rather than walking into the storage they share, so neither
//! recurses without bound through a cyclic object graph.

use std::fmt;
use std::rc::Rc;

use crate::value::Value;

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        use Value as V;
        match (self, other) {
            (V::Unknown, V::Unknown) | (V::Null, V::Null) => true,
            (V::I32(a), V::I32(b)) => a == b,
            (V::I64(a), V::I64(b)) => a == b,
            (V::F64(a, wa), V::F64(b, wb)) => a == b && wa == wb,
            (V::Str(a), V::Str(b)) => a == b,
            (V::Encoding(a), V::Encoding(b)) => a == b,
            (V::Array(a), V::Array(b)) => Rc::ptr_eq(a, b),
            (V::ElemRef(a, i), V::ElemRef(b, j)) | (V::BytePtr(a, i), V::BytePtr(b, j)) => {
                Rc::ptr_eq(a, b) && i == j
            }
            (V::Native(a), V::Native(b)) => a == b,
            (V::Object(a), V::Object(b)) => Rc::ptr_eq(a, b),
            (V::FieldRef(a, f), V::FieldRef(b, g)) => Rc::ptr_eq(a, b) && f.ptr_eq(g),
            (V::LocalRef(a), V::LocalRef(b)) | (V::ArgRef(a), V::ArgRef(b)) => a == b,
            (V::BoxRef(a), V::BoxRef(b)) => Rc::ptr_eq(a, b),
            (V::TypedRef(a), V::TypedRef(b)) => a == b,
            (V::StaticRef(a), V::StaticRef(b)) => a == b,
            // Two boxes are equal when they hold equal values of one type
            // (`ceq` compares them by identity, through `same_reference`).
            (V::Boxed(a), V::Boxed(b)) => a == b,
            (V::Bcl(a), V::Bcl(b)) => a == b,
            (V::Type(a), V::Type(b)) => a == b,
            // Values of different kinds are never equal.
            _ => false,
        }
    }
}

/// A value printed without what a reference holds: what [`Value`]'s `Debug`
/// shows for the values inside an array, object or box.
struct Shallow<'a>(&'a Value);

impl fmt::Debug for Shallow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Array(a) => write!(f, "Array(len {})", a.borrow().items.len()),
            Value::Object(o) => write!(f, "Object({})", o.borrow().ty.get().name),
            Value::Boxed(b) => write!(f, "Boxed({:?})", b.ty),
            Value::ElemRef(_, i) => write!(f, "ElemRef(_, {i})"),
            Value::BytePtr(_, i) => write!(f, "BytePtr(_, {i})"),
            Value::FieldRef(_, field) => write!(f, "FieldRef(_, {})", field.get().name),
            Value::BoxRef(_) => f.write_str("BoxRef(_)"),
            Value::TypedRef(r) => write!(f, "TypedRef({:?})", r.ty),
            other => fmt::Debug::fmt(other, f),
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Unknown => f.write_str("Unknown"),
            Value::Null => f.write_str("Null"),
            Value::I32(v) => f.debug_tuple("I32").field(v).finish(),
            Value::I64(v) => f.debug_tuple("I64").field(v).finish(),
            Value::F64(v, w) => f.debug_tuple("F64").field(v).field(w).finish(),
            Value::Str(s) => f.debug_tuple("Str").field(s).finish(),
            Value::Encoding(e) => f.debug_tuple("Encoding").field(e).finish(),
            Value::Array(a) => {
                let array = a.borrow();
                f.write_str("Array")?;
                f.debug_list()
                    .entries(array.items.iter().map(Shallow))
                    .finish()
            }
            Value::ElemRef(a, i) => f
                .debug_tuple("ElemRef")
                .field(&Shallow(&Value::Array(a.clone())))
                .field(i)
                .finish(),
            Value::BytePtr(a, i) => f
                .debug_tuple("BytePtr")
                .field(&Shallow(&Value::Array(a.clone())))
                .field(i)
                .finish(),
            Value::Native(n) => fmt::Debug::fmt(n, f),
            Value::Object(o) => {
                let object = o.borrow();
                let name = object.ty.get().name.clone();
                let mut out = f.debug_struct(&format!("Object({name})"));
                for (field, value) in &object.fields {
                    out.field(&field.get().name, &Shallow(value));
                }
                out.finish()
            }
            Value::FieldRef(o, field) => f
                .debug_tuple("FieldRef")
                .field(&Shallow(&Value::Object(o.clone())))
                .field(&field.get().name)
                .finish(),
            Value::LocalRef(n) => f.debug_tuple("LocalRef").field(n).finish(),
            Value::ArgRef(n) => f.debug_tuple("ArgRef").field(n).finish(),
            Value::BoxRef(b) => f.debug_tuple("BoxRef").field(&Shallow(&b.value)).finish(),
            Value::TypedRef(r) => f
                .debug_tuple("TypedRef")
                .field(&Shallow(&r.pointer))
                .field(&r.ty)
                .finish(),
            Value::StaticRef(s) => f.debug_tuple("StaticRef").field(s).finish(),
            Value::Boxed(b) => f
                .debug_tuple("Boxed")
                .field(&b.ty)
                .field(&Shallow(&b.value))
                .finish(),
            Value::Bcl(v) => f.debug_tuple("Bcl").field(v).finish(),
            Value::Type(t) => f.debug_tuple("Type").field(t).finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn references_compare_by_identity() {
        let a = Value::array(None, vec![Value::I32(1)]);
        let b = Value::array(None, vec![Value::I32(1)]);
        assert_eq!(a, a.clone());
        assert_ne!(a, b);
        assert_eq!(Value::I32(1), Value::I32(1));
        assert_eq!(Value::Str("x".into()), Value::Str("x".into()));
    }

    #[test]
    fn a_cyclic_graph_compares_and_prints() {
        // object[] a = new object[1]; a[0] = a;
        let a = Value::array(None, vec![Value::Null]);
        if let Value::Array(storage) = &a {
            storage.borrow_mut().items[0] = a.clone();
        }
        assert_eq!(a, a.clone());
        assert_eq!(format!("{a:?}"), "Array[Array(len 1)]");

        // class Node { Node Next; }  n.Next = n;
        let mut module = Module::new("Cyc", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(well_known::SystemType::Object).unwrap();
        let node = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Cyc",
            "Node",
            Some(object),
        ));
        let next = node.add_field(Field::new(
            FieldFlags::Public,
            "Next",
            FieldSig {
                ty: TypeSig::Class(TypeDefOrRef::TypeDef(node.clone())),
            },
        ));
        let n = crate::value::ObjectState::new(node).into_object();
        if let Value::Object(o) = &n {
            o.borrow_mut().store(&next, n.clone());
        }
        let copy = n.clone();
        assert_eq!(n, copy);
        assert_eq!(format!("{n:?}"), "Object(Node) { Next: Object(Node) }");
        // An object's own state still compares by content, one level deep.
        if let (Value::Object(x), Value::Object(y)) = (&n, &copy) {
            assert_eq!(*x.borrow(), *y.borrow());
        }
    }
}
