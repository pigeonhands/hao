//! `System.Collections.*` and LINQ (`System.Linq`, `System.Linq.Expressions`),
//! with `List<T>`'s nested types.

use super::super::{WellKnown, WellKnownNamespace};
use crate::TypeRegistry;

/// Well-known types in the `System.Collections.Generic` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsGeneric, module = SystemCollections)]
pub enum SystemCollectionsGenericType {
    #[registry(module = SystemRuntime)]
    KeyNotFoundException,
    #[registry(name = "HashSet`1")]
    HashSet_1,
    #[registry(name = "Queue`1")]
    Queue_1,
    #[registry(name = "Stack`1")]
    Stack_1,
    #[registry(name = "LinkedList`1")]
    LinkedList_1,
    #[registry(name = "SortedDictionary`2")]
    SortedDictionary_2,
    #[registry(name = "SortedList`2")]
    SortedList_2,
    #[registry(name = "SortedSet`1")]
    SortedSet_1,
    #[registry(name = "ISet`1")]
    #[registry(module = SystemRuntime)]
    ISet_1,
    #[registry(name = "IReadOnlySet`1")]
    #[registry(module = SystemRuntime)]
    IReadOnlySet_1,
    #[registry(name = "IComparer`1")]
    #[registry(module = SystemRuntime)]
    IComparer_1,
    #[registry(name = "IEqualityComparer`1")]
    #[registry(module = SystemRuntime)]
    IEqualityComparer_1,
    #[registry(name = "Comparer`1")]
    Comparer_1,
    #[registry(name = "IEnumerable`1")]
    #[registry(module = SystemRuntime)]
    IEnumerable_1,
    #[registry(name = "IList`1")]
    #[registry(module = SystemRuntime)]
    IList_1,
    #[registry(name = "ICollection`1")]
    #[registry(module = SystemRuntime)]
    ICollection_1,
    #[registry(name = "IEnumerator`1")]
    #[registry(module = SystemRuntime)]
    IEnumerator_1,
    #[registry(name = "IReadOnlyList`1")]
    #[registry(module = SystemRuntime)]
    IReadOnlyList_1,
    #[registry(name = "IReadOnlyCollection`1")]
    #[registry(module = SystemRuntime)]
    IReadOnlyCollection_1,
    #[registry(name = "EqualityComparer`1")]
    EqualityComparer_1,
    #[registry(name = "List`1")]
    List_1,
    #[registry(name = "IDictionary`2")]
    #[registry(module = SystemRuntime)]
    IDictionary_2,
    #[registry(name = "Dictionary`2")]
    Dictionary_2,
    #[registry(name = "IReadOnlyDictionary`2")]
    #[registry(module = SystemRuntime)]
    IReadOnlyDictionary_2,
    #[registry(name = "KeyValuePair`2")]
    #[registry(value_type)]
    #[registry(module = SystemRuntime)]
    KeyValuePair_2,
    #[registry(name = "IAsyncEnumerable`1")]
    #[registry(module = SystemRuntime)]
    IAsyncEnumerable_1,
    #[registry(name = "IAsyncEnumerator`1")]
    #[registry(module = SystemRuntime)]
    IAsyncEnumerator_1,
}

/// Well-known types in the `System.Collections` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollections, module = SystemRuntime)]
pub enum SystemCollectionsType {
    Hashtable,
    ArrayList,
    IDictionary,
    IComparer,
    IEqualityComparer,
    #[registry(module = SystemCollectionsNonGeneric)]
    Queue,
    #[registry(module = SystemCollectionsNonGeneric)]
    Stack,
    #[registry(module = SystemCollections)]
    BitArray,
    #[registry(value_type)]
    DictionaryEntry,
    IEnumerator,
    IEnumerable,
    IList,
    ICollection,
}

/// Well-known types in the `System.Collections.ObjectModel` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsObjectModel, module = SystemRuntime)]
pub enum SystemCollectionsObjectModelType {
    #[registry(name = "Collection`1")]
    Collection_1,
    #[registry(name = "ReadOnlyCollection`1")]
    ReadOnlyCollection_1,
}

/// Well-known types in the `System.Collections.Specialized` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsSpecialized, module = SystemObjectModel)]
pub enum SystemCollectionsSpecializedType {
    INotifyCollectionChanged,
}

/// Well-known types in the `System.Linq` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemLinq, module = SystemLinq)]
pub enum SystemLinqType {
    Enumerable,
    #[registry(name = "IOrderedEnumerable`1")]
    IOrderedEnumerable_1,
    #[registry(module = SystemLinqExpressions)]
    IQueryable,
    #[registry(name = "IQueryable`1")]
    #[registry(module = SystemLinqExpressions)]
    IQueryable_1,
    SystemCore_EnumerableDebugView,
    #[registry(name = "SystemCore_EnumerableDebugView`1")]
    SystemCore_EnumerableDebugView_1,
}

/// Well-known types in the `System.Linq.Expressions` namespace. Each variant is the .NET
/// type name; a generic type ends in `_N` for its arity (.NET's `` `N `` suffix).
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemLinqExpressions, module = SystemLinqExpressions)]
pub enum SystemLinqExpressionsType {
    Expression,
    #[registry(name = "Expression`1")]
    Expression_1,
    ParameterExpression,
    ElementInit,
    MemberBinding,
    #[registry(value_type)]
    ExpressionType,
}

/// Well-known types nested inside `System.Collections.Generic.List<T>`.
#[allow(non_camel_case_types, missing_docs)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, TypeRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[registry(namespace = WellKnownNamespace::SystemCollectionsGeneric, member_of = WellKnown, module = SystemCollections)]
pub enum ListNestedType {
    #[registry(nested_in = SystemCollectionsGenericType::List_1)]
    #[registry(value_type)]
    Enumerator,
}
