//! Shared single-dimension arrays: [`Array`], [`ArrayData`] and the array constructors on [`Value`].

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::signature::{PrimitiveType, TypeSig};

use super::Value;

/// A shared, mutable single-dimension array. Shared (`Rc`) so that `dup`ing an
/// array reference aliases the same storage, as the CLR does.
pub type Array = std::rc::Rc<std::cell::RefCell<ArrayData>>;

/// A single-dimension array's elements and element type. Derefs to its
/// elements, so it reads like the `Vec<Value>` it wraps.
#[derive(Debug)]
pub struct ArrayData {
    /// The element type, when known (`None` for an array built without one).
    /// It is what gives the array a byte layout for `Buffer` operations.
    pub elem: Option<TypeSig>,
    /// The elements.
    pub items: Vec<Value>,
    born: u64,
}

impl Clone for ArrayData {
    /// A new array holding the same elements.
    fn clone(&self) -> Self {
        Self::new(self.elem.clone(), self.items.clone())
    }
}

impl Default for ArrayData {
    fn default() -> Self {
        Self::new(None, Vec::new())
    }
}

impl PartialEq for ArrayData {
    fn eq(&self, other: &Self) -> bool {
        self.elem == other.elem && self.items == other.items
    }
}

impl crate::provenance::Stamped for ArrayData {
    fn born(&self) -> u64 {
        self.born
    }
}

impl ArrayData {
    /// An array of `items` whose elements are of type `elem`.
    pub fn new(elem: Option<TypeSig>, items: Vec<Value>) -> Self {
        Self {
            elem,
            items,
            born: crate::provenance::now(),
        }
    }

    /// A `byte[]` holding `bytes`.
    pub fn bytes(bytes: &[u8]) -> Self {
        Self::new(
            Some(TypeSig::Primitive(PrimitiveType::U1)),
            bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
        )
    }

    /// The size in bytes of one element, for a primitive element type.
    pub fn elem_size(&self) -> Option<usize> {
        use PrimitiveType as P;
        Some(match self.elem.as_ref()? {
            TypeSig::Primitive(p) => match p {
                P::Boolean | P::I1 | P::U1 => 1,
                P::Char | P::I2 | P::U2 => 2,
                P::I4 | P::U4 | P::R4 => 4,
                P::I8 | P::U8 | P::R8 | P::I | P::U => 8,
                P::Void | P::String | P::Object | P::TypedByRef => return None,
            },
            TypeSig::ValueType(_)
            | TypeSig::Class(_)
            | TypeSig::GenericInst { .. }
            | TypeSig::SzArray(_)
            | TypeSig::Array { .. }
            | TypeSig::Ptr(_)
            | TypeSig::ByRef(_)
            | TypeSig::FnPtr(_)
            | TypeSig::Pinned(_)
            | TypeSig::Modified { .. }
            | TypeSig::Var(_)
            | TypeSig::MVar(_) => return None,
        })
    }
}

impl From<Vec<Value>> for ArrayData {
    /// An array of unknown element type.
    fn from(items: Vec<Value>) -> Self {
        Self::new(None, items)
    }
}

impl std::ops::Deref for ArrayData {
    type Target = Vec<Value>;

    fn deref(&self) -> &Vec<Value> {
        &self.items
    }
}

impl std::ops::DerefMut for ArrayData {
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        &mut self.items
    }
}

impl Value {
    /// A fresh array of `items`, of element type `elem`.
    pub fn array(elem: Option<TypeSig>, items: Vec<Value>) -> Value {
        Value::Array(std::rc::Rc::new(std::cell::RefCell::new(ArrayData::new(
            elem, items,
        ))))
    }

    /// The bytes of a byte array whose elements are all known; `None` for any
    /// other value.
    pub fn as_bytes(&self) -> Option<Vec<u8>> {
        match self {
            Value::Array(a) => a.borrow().iter().map(|v| Some(v.as_i32()? as u8)).collect(),
            _ => None,
        }
    }

    /// A fresh `byte[]` holding `bytes`.
    pub fn byte_array(bytes: &[u8]) -> Value {
        Value::Array(std::rc::Rc::new(std::cell::RefCell::new(ArrayData::bytes(
            bytes,
        ))))
    }
}

/// The signature type of an element type named by a `newarr`/`ldelem` token,
/// when it can be stated: a primitive or `string`/`object` by its well-known
/// name, an in-module type, or a type spec's own signature. A reference to
/// any other type gives `None`: the run tells arrays of types it can't see
/// apart by their elements, not by a reference that names them.
pub(crate) fn elem_sig(ty: &TypeDefOrRef) -> Option<TypeSig> {
    match (ty, TypeSig::of_type(ty)) {
        (TypeDefOrRef::TypeDef(_) | TypeDefOrRef::TypeSpec(_), sig) => Some(sig),
        (TypeDefOrRef::TypeRef(_), primitive @ TypeSig::Primitive(_)) => Some(primitive),
        (TypeDefOrRef::TypeRef(_), _) => None,
    }
}
