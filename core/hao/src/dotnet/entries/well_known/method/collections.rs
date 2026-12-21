//! Collections and enumeration: the generic collections and their interfaces,
//! the non-generic `ArrayList`/`IEnumerable`/`IEnumerator`, and LINQ's
//! `Enumerable`.

use super::super::{
    ListNestedType, SystemCollectionsGenericType, SystemCollectionsType, SystemLinqType, SystemType,
};
use super::WellKnownMethod;
use crate::MethodRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::IEnumerable_1, member_of = WellKnownMethod::IEnumerableT, type_generics(T))]
pub enum IEnumerableTMethod {
    #[sig(instance "GetEnumerator" () -> (inst { SystemCollectionsGenericType::IEnumerator_1 } (typegeneric T)))]
    GetEnumerator,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::IEnumerator_1, member_of = WellKnownMethod::IEnumeratorT, type_generics(T))]
pub enum IEnumeratorTMethod {
    #[sig(instance "get_Current" () -> (typegeneric T))]
    GetCurrent,
    // `MoveNext` is inherited from the non-generic `IEnumerator`
    // (`IEnumeratorMethod::MoveNext`); `IEnumerator<T>` doesn't declare it.
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::List_1, member_of = WellKnownMethod::ListT, type_generics(T))]
pub enum ListTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
    #[sig(ctor ".ctor" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (typegeneric T))) -> void)]
    NewFrom,
    #[sig(instance "Add" ((typegeneric T)) -> void)]
    Add,
    #[sig(instance "AddRange" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (typegeneric T))) -> void)]
    AddRange,
    #[sig(instance "Insert" (i32, (typegeneric T)) -> void)]
    Insert,
    #[sig(instance "Remove" ((typegeneric T)) -> bool)]
    Remove,
    #[sig(instance "RemoveAt" (i32) -> void)]
    RemoveAt,
    #[sig(instance "get_Item" (i32) -> (typegeneric T))]
    GetItem,
    #[sig(instance "set_Item" (i32, (typegeneric T)) -> void)]
    SetItem,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "IndexOf" ((typegeneric T)) -> i32)]
    IndexOf,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "Reverse" () -> void)]
    Reverse,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(instance "GetEnumerator" () -> (inst { ListNestedType::Enumerator } (typegeneric T)))]
    GetEnumerator,
    #[sig(instance "Sort" () -> void)]
    Sort,
    #[sig(instance "Sort" ((inst { SystemType::Comparison_1 } (typegeneric T))) -> void)]
    SortComparison,
    #[sig(instance "Find" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> (typegeneric T))]
    Find,
    #[sig(instance "FindIndex" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> i32)]
    FindIndex,
    #[sig(instance "FindAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> (inst { SystemCollectionsGenericType::List_1 } (typegeneric T)))]
    FindAll,
    #[sig(instance "Exists" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> bool)]
    Exists,
    #[sig(instance "TrueForAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> bool)]
    TrueForAll,
    #[sig(instance "RemoveAll" ((inst { SystemType::Predicate_1 } (typegeneric T))) -> i32)]
    RemoveAll,
    #[sig(instance "ForEach" ((inst { SystemType::Action_1 } (typegeneric T))) -> void)]
    ForEach,
    #[sig(instance <TOutput> "ConvertAll" ((inst { SystemType::Converter_2 } (typegeneric T) (generic TOutput))) -> (inst { SystemCollectionsGenericType::List_1 } (generic TOutput)))]
    ConvertAll,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = ListNestedType::Enumerator, member_of = WellKnownMethod::ListEnumerator, type_generics(T))]
pub enum ListEnumeratorMethod {
    #[sig(instance "MoveNext" () -> bool)]
    MoveNext,
    #[sig(instance "get_Current" () -> (typegeneric T))]
    GetCurrent,
    #[sig(instance "Dispose" () -> void)]
    Dispose,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Dictionary_2, member_of = WellKnownMethod::DictionaryT, type_generics(TKey, TValue))]
pub enum DictionaryTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
    #[sig(instance "Add" ((typegeneric TKey), (typegeneric TValue)) -> void)]
    Add,
    #[sig(instance "set_Item" ((typegeneric TKey), (typegeneric TValue)) -> void)]
    SetItem,
    #[sig(instance "get_Item" ((typegeneric TKey)) -> (typegeneric TValue))]
    GetItem,
    #[sig(instance "ContainsKey" ((typegeneric TKey)) -> bool)]
    ContainsKey,
    #[sig(instance "TryGetValue" ((typegeneric TKey), (byref (typegeneric TValue))) -> bool)]
    TryGetValue,
    #[sig(instance "Remove" ((typegeneric TKey)) -> bool)]
    Remove,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::HashSet_1, member_of = WellKnownMethod::HashSetT, type_generics(T))]
pub enum HashSetTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Add" ((typegeneric T)) -> bool)]
    Add,
    #[sig(instance "Remove" ((typegeneric T)) -> bool)]
    Remove,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Queue_1, member_of = WellKnownMethod::QueueT, type_generics(T))]
pub enum QueueTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Enqueue" ((typegeneric T)) -> void)]
    Enqueue,
    #[sig(instance "Dequeue" () -> (typegeneric T))]
    Dequeue,
    #[sig(instance "Peek" () -> (typegeneric T))]
    Peek,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsGenericType::Stack_1, member_of = WellKnownMethod::StackT, type_generics(T))]
pub enum StackTMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Push" ((typegeneric T)) -> void)]
    Push,
    #[sig(instance "Pop" () -> (typegeneric T))]
    Pop,
    #[sig(instance "Peek" () -> (typegeneric T))]
    Peek,
    #[sig(instance "Contains" ((typegeneric T)) -> bool)]
    Contains,
    #[sig(instance "get_Count" () -> i32)]
    GetCount,
    #[sig(instance "Clear" () -> void)]
    Clear,
    #[sig(instance "ToArray" () -> [(typegeneric T)])]
    ToArray,
    #[sig(ctor ".ctor" (i32) -> void)]
    NewCapacity,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemLinqType::Enumerable, member_of = WellKnownMethod::Enumerable)]
pub enum EnumerableMethod {
    #[sig(static <TSource> "Where" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Where,
    #[sig(static <TSource, TResult> "Select" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TResult))) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TResult)))]
    Select,
    #[sig(static <TSource, TKey> "OrderBy" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    OrderBy,
    #[sig(static <TSource, TKey> "OrderByDescending" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    OrderByDescending,
    #[sig(static <TSource, TKey> "ThenBy" ((inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    ThenBy,
    #[sig(static <TSource, TKey> "ThenByDescending" ((inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemLinqType::IOrderedEnumerable_1 } (generic TSource)))]
    ThenByDescending,
    #[sig(static <TSource> "ToList" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (inst { SystemCollectionsGenericType::List_1 } (generic TSource)))]
    ToList,
    #[sig(static <TSource> "ToArray" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> [(generic TSource)])]
    ToArray,
    #[sig(static <TSource, TKey> "ToDictionary" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) (generic TKey))) -> (inst { SystemCollectionsGenericType::Dictionary_2 } (generic TKey) (generic TSource)))]
    ToDictionary,
    #[sig(static <TSource> "Count" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> i32)]
    Count,
    #[sig(static <TSource> "Count" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> i32)]
    CountPredicate,
    #[sig(static <TSource> "Any" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> bool)]
    Any,
    #[sig(static <TSource> "Any" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> bool)]
    AnyPredicate,
    #[sig(static <TSource> "All" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> bool)]
    All,
    #[sig(static <TSource> "First" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    First,
    #[sig(static <TSource> "First" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (generic TSource))]
    FirstPredicate,
    #[sig(static <TSource> "FirstOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    FirstOrDefault,
    #[sig(static <TSource> "FirstOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) bool)) -> (generic TSource))]
    FirstOrDefaultPredicate,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } i32)) -> i32)]
    SumInt32,
    #[sig(static <TSource> "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (inst { SystemType::Func_2 } (generic TSource) i32)) -> i32)]
    SumSelectorInt32,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } i64)) -> i64)]
    SumInt64,
    #[sig(static "Sum" ((inst { SystemCollectionsGenericType::IEnumerable_1 } f64)) -> f64)]
    SumDouble,
    #[sig(static <TSource> "LongCount" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> i64)]
    LongCount,
    #[sig(static <TSource> "Contains" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), (generic TSource)) -> bool)]
    Contains,
    #[sig(static <TSource> "ElementAt" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (generic TSource))]
    ElementAt,
    #[sig(static <TSource> "ElementAtOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (generic TSource))]
    ElementAtOrDefault,
    #[sig(static <TSource> "Last" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Last,
    #[sig(static <TSource> "LastOrDefault" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    LastOrDefault,
    #[sig(static <TSource> "Min" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Min,
    #[sig(static <TSource> "Max" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (generic TSource))]
    Max,
    #[sig(static <TSource> "Reverse" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource))) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Reverse,
    #[sig(static <TSource> "Skip" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Skip,
    #[sig(static <TSource> "Take" ((inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)), i32) -> (inst { SystemCollectionsGenericType::IEnumerable_1 } (generic TSource)))]
    Take,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::ArrayList, member_of = WellKnownMethod::ArrayList)]
pub enum ArrayListMethod {
    #[sig(ctor ".ctor" () -> void)]
    New,
    #[sig(instance "Add" (object) -> i32)]
    Add,
    #[sig(instance "ToArray" () -> [object])]
    ToArray,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::IEnumerable, member_of = WellKnownMethod::IEnumerable)]
pub enum IEnumerableMethod {
    #[sig(instance "GetEnumerator" () -> { SystemCollectionsType::IEnumerator })]
    GetEnumerator,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, MethodRegistry)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[allow(non_camel_case_types, missing_docs)]
#[registry(on = SystemCollectionsType::IEnumerator, member_of = WellKnownMethod::IEnumerator)]
pub enum IEnumeratorMethod {
    #[sig(instance "MoveNext" () -> bool)]
    MoveNext,
    #[sig(instance "get_Current" () -> object)]
    GetCurrent,
    // `IEnumerator.Reset` is an interface method, so `virtual` → `callvirt`.
    #[sig(virtual "Reset" () -> void)]
    Reset,
}
