//! Decoding and encoding of custom attribute values (ECMA-335 II.23.3).

use super::{
    serialized_type_name::SerializedTypeName, well_known::SystemType, CustomAttribute,
    CustomAttributeCtor, Entry, TypeDef, TypeDefOrRef,
};
use crate::{
    dotnet::signature::{
        decode_compressed_u32, encode_compressed_u32, MemberRefSig, PrimitiveType, TypeSig,
    },
    error::{HaoError, Result},
    Module,
};

const PROLOG: u16 = 0x0001;
const NAMED_FIELD: u8 = 0x53;
const NAMED_PROPERTY: u8 = 0x54;
const TAG_SZARRAY: u8 = 0x1D;
const TAG_TYPE: u8 = 0x50;
const TAG_BOXED: u8 = 0x51;
const TAG_ENUM: u8 = 0x55;

/// The type of a custom attribute argument.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum CAType {
    /// `bool` through `double`, and `string`.
    Primitive(PrimitiveType),
    /// `System.Type`, stored as a serialized type name.
    Type,
    /// `object`, the value carries its own type.
    Object,
    /// An enum, stored as its underlying integer type.
    Enum {
        /// Serialized name of the enum type, e.g. `System.AttributeTargets`.
        type_name: String,
        /// The enum's underlying integer type.
        underlying: PrimitiveType,
    },
    /// A single-dimension, zero-based array of the element type.
    SzArray(Box<CAType>),
}

/// A custom attribute argument value.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum CAValue {
    /// A `bool`.
    Bool(bool),
    /// A `char` (a UTF-16 code unit).
    Char(u16),
    /// An `sbyte`.
    I1(i8),
    /// A `byte`.
    U1(u8),
    /// A `short`.
    I2(i16),
    /// A `ushort`.
    U2(u16),
    /// An `int`.
    I4(i32),
    /// A `uint`.
    U4(u32),
    /// A `long`.
    I8(i64),
    /// A `ulong`.
    U8(u64),
    /// A `float`.
    R4(f32),
    /// A `double`.
    R8(f64),
    /// A `string`; `None` is `null`.
    String(Option<String>),
    /// A serialized type name such as `System.String, System.Runtime`.
    Type(Option<String>),
    /// An enum value.
    Enum {
        /// Serialized name of the enum type.
        type_name: String,
        /// The value as the enum's underlying integer type.
        value: Box<CAValue>,
    },
    /// An `object` argument.
    Boxed(Box<CAValue>),
    /// An array; `values` is `None` for a `null` array.
    Array {
        /// The element type.
        element: CAType,
        /// The elements, or `None` for `null`.
        values: Option<Vec<CAValue>>,
    },
}

impl CAValue {
    /// The string, for a string, `Type` or boxed string value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(Some(s)) | Self::Type(Some(s)) => Some(s),
            Self::Boxed(v) => v.as_str(),
            _ => None,
        }
    }

    /// The value as a signed integer, for bool/char/integer and enum values (boxed or not).
    pub fn as_i64(&self) -> Option<i64> {
        Some(match self {
            Self::Bool(v) => *v as i64,
            Self::Char(v) => *v as i64,
            Self::I1(v) => *v as i64,
            Self::U1(v) => *v as i64,
            Self::I2(v) => *v as i64,
            Self::U2(v) => *v as i64,
            Self::I4(v) => *v as i64,
            Self::U4(v) => *v as i64,
            Self::I8(v) => *v,
            Self::U8(v) => *v as i64,
            Self::Enum { value, .. } | Self::Boxed(value) => return value.as_i64(),
            _ => return None,
        })
    }

    /// The bool, for a bool or boxed bool value.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            Self::Boxed(v) => v.as_bool(),
            _ => None,
        }
    }

    /// The type this value would be serialized with when boxed or named.
    pub fn ca_type(&self) -> CAType {
        let p = |p| CAType::Primitive(p);
        match self {
            Self::Bool(_) => p(PrimitiveType::Boolean),
            Self::Char(_) => p(PrimitiveType::Char),
            Self::I1(_) => p(PrimitiveType::I1),
            Self::U1(_) => p(PrimitiveType::U1),
            Self::I2(_) => p(PrimitiveType::I2),
            Self::U2(_) => p(PrimitiveType::U2),
            Self::I4(_) => p(PrimitiveType::I4),
            Self::U4(_) => p(PrimitiveType::U4),
            Self::I8(_) => p(PrimitiveType::I8),
            Self::U8(_) => p(PrimitiveType::U8),
            Self::R4(_) => p(PrimitiveType::R4),
            Self::R8(_) => p(PrimitiveType::R8),
            Self::String(_) => p(PrimitiveType::String),
            Self::Type(_) => CAType::Type,
            Self::Boxed(_) => CAType::Object,
            Self::Enum { type_name, value } => CAType::Enum {
                type_name: type_name.clone(),
                underlying: match value.ca_type() {
                    CAType::Primitive(p) => p,
                    _ => PrimitiveType::I4,
                },
            },
            Self::Array { element, .. } => CAType::SzArray(Box::new(element.clone())),
        }
    }
}

impl From<&str> for CAValue {
    fn from(value: &str) -> Self {
        Self::String(Some(value.into()))
    }
}

impl From<i32> for CAValue {
    fn from(value: i32) -> Self {
        Self::I4(value)
    }
}

impl From<bool> for CAValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

/// A field or property set by name in an attribute, like `[Obsolete(DiagnosticId = "X")]`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct CANamedArgument {
    /// `true` for a field, `false` for a property.
    pub is_field: bool,
    /// The field or property name.
    pub name: String,
    /// The field or property type, which the value is encoded as.
    pub ty: CAType,
    /// The value set.
    pub value: CAValue,
}

impl CANamedArgument {
    /// Sets property `name`, typed from `value`.
    pub fn property(name: impl Into<String>, value: CAValue) -> Self {
        Self {
            is_field: false,
            name: name.into(),
            ty: value.ca_type(),
            value,
        }
    }

    /// Sets field `name`, typed from `value`.
    pub fn field(name: impl Into<String>, value: CAValue) -> Self {
        Self {
            is_field: true,
            ..Self::property(name, value)
        }
    }
}

/// A custom attribute's decoded arguments: what [`CustomAttribute::decode`] returns
/// and [`CustomAttribute::new`] encodes.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct CustomAttributeValue {
    /// Constructor arguments, in order.
    pub fixed: Vec<CAValue>,
    /// Fields and properties set by name.
    pub named: Vec<CANamedArgument>,
}

impl CustomAttributeValue {
    /// The value of the named field or property `name`, if set.
    pub fn named(&self, name: &str) -> Option<&CAValue> {
        self.named.iter().find(|n| n.name == name).map(|n| &n.value)
    }

    /// Appends a positional constructor argument, e.g.
    /// `CustomAttributeValue::default().arg(1).arg("x")` for `[Foo(1, "x")]`.
    pub fn arg(mut self, value: impl Into<CAValue>) -> Self {
        self.fixed.push(value.into());
        self
    }

    /// Sets a named property, e.g. `.property("Bar", 2)` for `[Foo(Bar = 2)]`.
    pub fn property(mut self, name: impl Into<String>, value: impl Into<CAValue>) -> Self {
        self.named
            .push(CANamedArgument::property(name, value.into()));
        self
    }

    /// Sets a named field (as opposed to a [`property`](Self::property)).
    pub fn field(mut self, name: impl Into<String>, value: impl Into<CAValue>) -> Self {
        self.named.push(CANamedArgument::field(name, value.into()));
        self
    }
}

fn error(msg: impl Into<String>) -> HaoError {
    HaoError::InvalidCustomAttribute(msg.into())
}

fn constructor_params(ctor: &CustomAttributeCtor) -> Result<Vec<TypeSig>> {
    match ctor {
        CustomAttributeCtor::Method(m) => Ok(m.get().signature.params.clone()),
        CustomAttributeCtor::MemberRef(m) => match &m.get().signature {
            MemberRefSig::Method(sig) => Ok(sig.params.clone()),
            MemberRefSig::Field(_) => Err(error("constructor is a field reference")),
        },
    }
}

fn underlying_type(ty: &Entry<TypeDef>) -> Result<PrimitiveType> {
    let ty = ty.get();
    let field = ty
        .enum_underlying_field()
        .ok_or_else(|| error(format!("{} is not an enum", ty.full_name())))?;
    let underlying = field.get().signature.ty.clone();
    match underlying {
        TypeSig::Primitive(p) => Ok(p),
        _ => Err(error(format!(
            "{} has a non primitive underlying type",
            ty.full_name()
        ))),
    }
}

impl Module {
    /// Finds a type by its serialized (reflection) name, e.g.
    /// `Ns.Outer+Inner, Assembly` or ``Ns.Box`1[[System.Int32, mscorlib]]``,
    /// in this module or a loaded dependency. A generic instance resolves to
    /// its generic type definition.
    ///
    /// An assembly-qualified name is looked up only in that assembly: this
    /// module when it names this assembly, otherwise the loaded dependency of
    /// that name (`None` if it isn't loaded). An unqualified name is looked up
    /// here first, then in every loaded dependency.
    pub fn resolve_serialized_type(&self, type_name: &str) -> Option<Entry<TypeDef>> {
        let parsed = SerializedTypeName::parse(type_name)?;
        let (namespace, name) = parsed.namespace_and_name();
        let nested = parsed.nested_names();
        let find = |module: &Module| {
            let mut ty = module.resolve_type(namespace, name)?;
            for part in nested {
                let next = ty
                    .get()
                    .nested_types
                    .iter()
                    .find(|t| t.get().name == *part)
                    .cloned()?;
                ty = next;
            }
            Some(ty)
        };
        match parsed.assembly_simple_name() {
            Some(assembly) if assembly.eq_ignore_ascii_case(&self.assembly_name()) => find(self),
            Some(assembly) => {
                let module = self.find_assembly_ref(assembly)?.get().resolved_module()?;
                find(&module)
            }
            None => find(self).or_else(|| {
                self.assembly_refs.iter().find_map(|a| {
                    let module = a.get().resolved_module()?;
                    find(&module)
                })
            }),
        }
    }
}

fn serialized_name(ty: &TypeDefOrRef) -> String {
    ty.full_name().replace('/', "+")
}

/// How deeply array element types and boxed values may nest in one argument.
/// C# can't express more than a couple of levels; deeper input is forged.
const MAX_ARGUMENT_NESTING: usize = 32;

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
    module: &'a Module,
    /// Current array/boxed nesting level, bounded by [`MAX_ARGUMENT_NESTING`].
    nesting: usize,
}

impl<'a> Reader<'a> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let slice = self
            .data
            .get(self.position..self.position + N)
            .ok_or_else(|| error("unexpected end of blob"))?;
        self.position += N;
        Ok(slice.try_into().unwrap())
    }

    fn u8(&mut self) -> Result<u8> {
        self.bytes::<1>().map(|b| b[0])
    }

    fn compressed(&mut self) -> Result<u32> {
        let (value, len) = decode_compressed_u32(&self.data[self.position.min(self.data.len())..])
            .ok_or_else(|| error("invalid compressed integer"))?;
        self.position += len;
        Ok(value)
    }

    fn ser_string(&mut self) -> Result<Option<String>> {
        if self.data.get(self.position) == Some(&0xFF) {
            self.position += 1;
            return Ok(None);
        }
        let len = self.compressed()? as usize;
        let bytes = self
            .data
            .get(self.position..self.position + len)
            .ok_or_else(|| error("string runs past the end of the blob"))?;
        self.position += len;
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| error("invalid utf-8 string"))
    }

    fn sig_type(&self, sig: &TypeSig) -> Result<CAType> {
        Ok(match sig.unmodified() {
            TypeSig::Primitive(PrimitiveType::Object) => CAType::Object,
            TypeSig::Primitive(p) => CAType::Primitive(*p),
            TypeSig::SzArray(element) => CAType::SzArray(Box::new(self.sig_type(element)?)),
            TypeSig::Class(t) if t.full_name_is(SystemType::Type) => CAType::Type,
            TypeSig::ValueType(t) => {
                let def = t.resolve().ok_or_else(|| {
                    error(format!(
                        "can't resolve enum {}, load the module's dependencies",
                        t.full_name()
                    ))
                })?;
                CAType::Enum {
                    type_name: serialized_name(t),
                    underlying: underlying_type(&def)?,
                }
            }
            other => return Err(error(format!("unsupported argument type {:?}", other))),
        })
    }

    /// Runs `read` one nesting level deeper, failing past the limit.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.nesting >= MAX_ARGUMENT_NESTING {
            return Err(error("argument types nest too deeply"));
        }
        self.nesting += 1;
        let result = read(self);
        self.nesting -= 1;
        result
    }

    fn tagged_type(&mut self) -> Result<CAType> {
        let tag = self.u8()?;
        Ok(match tag {
            TAG_SZARRAY => CAType::SzArray(Box::new(self.nested(Self::tagged_type)?)),
            TAG_TYPE => CAType::Type,
            TAG_BOXED => CAType::Object,
            TAG_ENUM => {
                let type_name = self
                    .ser_string()?
                    .ok_or_else(|| error("null enum type name"))?;
                let def = self
                    .module
                    .resolve_serialized_type(&type_name)
                    .ok_or_else(|| {
                        error(format!(
                            "can't resolve enum {}, load the module's dependencies",
                            type_name
                        ))
                    })?;
                CAType::Enum {
                    underlying: underlying_type(&def)?,
                    type_name,
                }
            }
            tag => CAType::Primitive(
                PrimitiveType::from_repr(tag)
                    .filter(|p| p.size().is_some() || *p == PrimitiveType::String)
                    .ok_or_else(|| error(format!("invalid element type {:#x}", tag)))?,
            ),
        })
    }

    fn value(&mut self, ty: &CAType) -> Result<CAValue> {
        Ok(match ty {
            CAType::Primitive(p) => match p {
                PrimitiveType::Boolean => CAValue::Bool(self.u8()? != 0),
                PrimitiveType::Char => CAValue::Char(u16::from_le_bytes(self.bytes()?)),
                PrimitiveType::I1 => CAValue::I1(self.u8()? as i8),
                PrimitiveType::U1 => CAValue::U1(self.u8()?),
                PrimitiveType::I2 => CAValue::I2(i16::from_le_bytes(self.bytes()?)),
                PrimitiveType::U2 => CAValue::U2(u16::from_le_bytes(self.bytes()?)),
                PrimitiveType::I4 => CAValue::I4(i32::from_le_bytes(self.bytes()?)),
                PrimitiveType::U4 => CAValue::U4(u32::from_le_bytes(self.bytes()?)),
                PrimitiveType::I8 => CAValue::I8(i64::from_le_bytes(self.bytes()?)),
                PrimitiveType::U8 => CAValue::U8(u64::from_le_bytes(self.bytes()?)),
                PrimitiveType::R4 => CAValue::R4(f32::from_le_bytes(self.bytes()?)),
                PrimitiveType::R8 => CAValue::R8(f64::from_le_bytes(self.bytes()?)),
                PrimitiveType::String => CAValue::String(self.ser_string()?),
                p => {
                    return Err(error(format!(
                        "{} can't be an attribute argument",
                        p.keyword()
                    )))
                }
            },
            CAType::Type => CAValue::Type(self.ser_string()?),
            CAType::Object => self.nested(|r| {
                let ty = r.tagged_type()?;
                Ok(CAValue::Boxed(Box::new(r.value(&ty)?)))
            })?,
            CAType::Enum {
                type_name,
                underlying,
            } => CAValue::Enum {
                type_name: type_name.clone(),
                value: Box::new(self.value(&CAType::Primitive(*underlying))?),
            },
            CAType::SzArray(element) => {
                let count = u32::from_le_bytes(self.bytes()?);
                let values =
                    if count == u32::MAX {
                        None
                    } else {
                        if count as usize > self.data.len() {
                            return Err(error("array is larger than the blob"));
                        }
                        Some(self.nested(|r| {
                            (0..count).map(|_| r.value(element)).collect::<Result<_>>()
                        })?)
                    };
                CAValue::Array {
                    element: (**element).clone(),
                    values,
                }
            }
        })
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn ser_string(&mut self, value: &Option<String>) -> Result<()> {
        match value {
            None => self.0.push(0xFF),
            Some(s) => {
                encode_compressed_u32(&mut self.0, s.len() as u32)?;
                self.0.extend_from_slice(s.as_bytes());
            }
        }
        Ok(())
    }

    fn tagged_type(&mut self, ty: &CAType) -> Result<()> {
        match ty {
            CAType::Primitive(p) => self.0.push(*p as u8),
            CAType::Type => self.0.push(TAG_TYPE),
            CAType::Object => self.0.push(TAG_BOXED),
            CAType::Enum { type_name, .. } => {
                self.0.push(TAG_ENUM);
                self.ser_string(&Some(type_name.clone()))?;
            }
            CAType::SzArray(element) => {
                self.0.push(TAG_SZARRAY);
                self.tagged_type(element)?;
            }
        }
        Ok(())
    }

    fn value(&mut self, value: &CAValue) -> Result<()> {
        match value {
            CAValue::Bool(v) => self.0.push(*v as u8),
            CAValue::Char(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::I1(v) => self.0.push(*v as u8),
            CAValue::U1(v) => self.0.push(*v),
            CAValue::I2(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::U2(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::I4(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::U4(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::I8(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::U8(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::R4(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::R8(v) => self.0.extend_from_slice(&v.to_le_bytes()),
            CAValue::String(s) | CAValue::Type(s) => self.ser_string(s)?,
            CAValue::Enum { value, .. } => self.value(value)?,
            CAValue::Boxed(inner) => {
                self.tagged_type(&inner.ca_type())?;
                self.value(inner)?;
            }
            CAValue::Array { values, .. } => match values {
                None => self.0.extend_from_slice(&u32::MAX.to_le_bytes()),
                Some(values) => {
                    self.0
                        .extend_from_slice(&(values.len() as u32).to_le_bytes());
                    for v in values {
                        self.value(v)?;
                    }
                }
            },
        }
        Ok(())
    }
}

impl CustomAttributeValue {
    /// Encodes to the attribute blob format (II.23.3). Fails only if a string or
    /// array is too long to encode.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = Writer(PROLOG.to_le_bytes().to_vec());
        for value in &self.fixed {
            w.value(value)?;
        }
        w.0.extend_from_slice(&(self.named.len() as u16).to_le_bytes());
        for named in &self.named {
            w.0.push(if named.is_field {
                NAMED_FIELD
            } else {
                NAMED_PROPERTY
            });
            w.tagged_type(&named.ty)?;
            w.ser_string(&Some(named.name.clone()))?;
            w.value(&named.value)?;
        }
        Ok(w.0)
    }
}

impl CustomAttribute {
    /// An attribute applied with `constructor` and the arguments in `value`, encoded
    /// into its blob.
    pub fn new(constructor: CustomAttributeCtor, value: &CustomAttributeValue) -> Result<Self> {
        Ok(Self {
            constructor,
            value: value.encode()?,
            decoded: Default::default(),
        })
    }

    /// Decodes the arguments. `module` is used to find enum types, so load its
    /// dependencies first if attributes use enums from other assemblies.
    ///
    /// The result is memoized on the attribute, so repeated calls return the
    /// cached value instead of re-parsing the blob, until
    /// [`value`](Self::value) or [`constructor`](Self::constructor) is changed.
    /// A failed decode is not cached, so it can be retried (e.g. after loading
    /// dependencies).
    pub fn decode(&self, module: &Module) -> Result<CustomAttributeValue> {
        if let Some(cached) = crate::sync::read(&self.decoded.0)
            .as_ref()
            .filter(|c| c.blob == self.value && c.constructor == self.constructor)
        {
            return Ok(cached.value.clone());
        }
        let value = self.decode_uncached(module)?;
        *crate::sync::write(&self.decoded.0) = Some(super::attributes::DecodedValue {
            blob: self.value.clone(),
            constructor: self.constructor.clone(),
            value: value.clone(),
        });
        Ok(value)
    }

    fn decode_uncached(&self, module: &Module) -> Result<CustomAttributeValue> {
        let params = constructor_params(&self.constructor)?;
        let mut r = Reader {
            data: &self.value,
            position: 0,
            module,
            nesting: 0,
        };
        if self.value.is_empty() {
            return Ok(CustomAttributeValue::default());
        }
        if u16::from_le_bytes(r.bytes()?) != PROLOG {
            return Err(error("missing prolog"));
        }

        let fixed = params
            .iter()
            .map(|p| {
                let ty = r.sig_type(p)?;
                r.value(&ty)
            })
            .collect::<Result<Vec<_>>>()?;

        let count = u16::from_le_bytes(r.bytes()?);
        let named = (0..count)
            .map(|_| {
                let is_field = match r.u8()? {
                    NAMED_FIELD => true,
                    NAMED_PROPERTY => false,
                    _ => return Err(error("invalid named argument kind")),
                };
                let ty = r.tagged_type()?;
                let name = r.ser_string()?.ok_or_else(|| error("null argument name"))?;
                let value = r.value(&ty)?;
                Ok(CANamedArgument {
                    is_field,
                    name,
                    ty,
                    value,
                })
            })
            .collect::<Result<_>>()?;

        Ok(CustomAttributeValue { fixed, named })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::{CustomAttributeCtor, HasCustomAttributes, Method, TypeDef};
    use crate::dotnet::md::streams::tables_stream::TypeAttributes;
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::dotnet::signature::TypeSig;

    #[test]
    fn fluent_builder_attaches_and_round_trips_positional_and_named_args() {
        let mut module = Module::new("Attr", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let attribute_base = module.corlib_type(("System", "Attribute")).unwrap();

        // An in-module attribute type `Foo(int, string)`.
        let foo = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Attr",
            "FooAttribute",
            Some(attribute_base),
        ));
        let ctor = foo.add_method(Method::new_ctor(vec![TypeSig::INT32, TypeSig::STRING]));

        // `[Foo(1, "x", Bar = 2)]`, built fluently and attached to a type.
        let args = CustomAttributeValue::default()
            .arg(1)
            .arg("x")
            .property("Bar", 2);
        let target = TypeDef::new(TypeAttributes::Public, "Attr", "Target", None)
            .with_attribute_args(CustomAttributeCtor::Method(ctor), &args)
            .unwrap();

        assert_eq!(target.custom_attributes.len(), 1);
        let decoded = target.custom_attributes[0].decode(&module).unwrap();
        assert_eq!(
            decoded.fixed,
            vec![CAValue::I4(1), CAValue::String(Some("x".into()))]
        );
        assert_eq!(decoded.named("Bar").unwrap().as_i64(), Some(2));
        assert_eq!(decoded.named.len(), 1);
        assert!(!decoded.named[0].is_field); // a property, not a field
    }

    #[test]
    fn decode_is_memoized() {
        let mut module = Module::new("Attr", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let attribute_base = module.corlib_type(("System", "Attribute")).unwrap();

        let foo = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Attr",
            "FooAttribute",
            Some(attribute_base),
        ));
        let ctor = foo.add_method(Method::new_ctor(vec![TypeSig::INT32, TypeSig::STRING]));

        let args = CustomAttributeValue::default()
            .arg(1)
            .arg("x")
            .property("Bar", 2);
        let target = TypeDef::new(TypeAttributes::Public, "Attr", "Target", None)
            .with_attribute_args(CustomAttributeCtor::Method(ctor), &args)
            .unwrap();
        let attribute = &target.custom_attributes[0];

        // Cache starts empty.
        assert!(crate::sync::read(&attribute.decoded.0).is_none());

        let first = attribute.decode(&module).unwrap();

        // After one decode the slot is populated, so a second call is a lookup.
        assert!(crate::sync::read(&attribute.decoded.0).is_some());
        let second = attribute.decode(&module).unwrap();

        assert_eq!(first, second);
        assert_eq!(
            crate::sync::read(&attribute.decoded.0)
                .as_ref()
                .map(|c| &c.value),
            Some(&first)
        );
    }

    #[test]
    fn decode_follows_edits_to_the_blob_and_constructor() {
        let mut module = Module::new("Attr", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let attribute_base = module.corlib_type(("System", "Attribute")).unwrap();
        let foo = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Attr",
            "FooAttribute",
            Some(attribute_base),
        ));
        let by_int = foo.add_method(Method::new_ctor(vec![TypeSig::INT32]));
        let by_string = foo.add_method(Method::new_ctor(vec![TypeSig::STRING]));

        let mut attribute = CustomAttribute::new(
            CustomAttributeCtor::Method(by_int),
            &CustomAttributeValue::default().arg(1),
        )
        .unwrap();
        assert_eq!(attribute.decode(&module).unwrap().fixed, [CAValue::I4(1)]);

        attribute.value = CustomAttributeValue::default().arg(2).encode().unwrap();
        assert_eq!(attribute.decode(&module).unwrap().fixed, [CAValue::I4(2)]);

        attribute.constructor = CustomAttributeCtor::Method(by_string);
        attribute.value = CustomAttributeValue::default().arg("x").encode().unwrap();
        assert_eq!(
            attribute.decode(&module).unwrap().fixed,
            [CAValue::String(Some("x".into()))]
        );
    }
}
