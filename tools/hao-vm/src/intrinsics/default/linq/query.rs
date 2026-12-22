//! A deferred Linq query: a source, then `Where`/`Select` stages, run one
//! element at a time as it is enumerated, so each delegate runs when .NET
//! would run it (interleaved with the loop that consumes the query). An
//! `OrderBy` reads its whole source when first enumerated, computes every
//! key, then yields the elements in key order; a `Reverse` reads its whole
//! source, then yields it backwards; `Skip` and `Take` read their source as
//! far as they need.

use std::cmp::Ordering;

use hao::dotnet::signature::TypeSig;

use super::super::callback::{function, holds, known, throw, Stop};
use super::super::exceptions;
use super::super::order;
use crate::intrinsics::IntrinsicCall;
use crate::value::{Array, Native, NativeObject, Value};

/// A step a query applies to each element.
#[derive(Debug, Clone)]
pub(crate) enum Stage {
    /// `Where(predicate)`: the elements it holds for.
    Where(Value),
    /// `Select(selector)`: each element mapped.
    Select(Value),
}

/// A key an ordered query sorts by.
#[derive(Debug, Clone)]
pub(crate) struct SortKey {
    pub(crate) selector: Value,
    pub(crate) descending: bool,
    /// The key's type, for how its values compare.
    pub(crate) ty: Option<TypeSig>,
}

/// What a query reads.
#[derive(Debug, Clone)]
enum Source {
    /// An array, a modeled collection or another query.
    Sequence(Value),
    /// `OrderBy`/`ThenBy` over a query.
    Ordered {
        inner: Box<Query>,
        keys: Vec<SortKey>,
    },
    /// `Reverse()` of a query.
    Reversed { inner: Box<Query> },
    /// `Skip`/`Take` of a query that runs no `Where` or `Select`: its first
    /// `skip` elements dropped, then at most `take` of the rest.
    Partition {
        inner: Box<Query>,
        skip: usize,
        take: Option<usize>,
    },
}

/// `IEnumerable<T>` of a deferred query (`Where`, `Select`, `OrderBy`).
#[derive(Debug, Clone)]
pub struct Query {
    source: Source,
    stages: Vec<Stage>,
}

impl NativeObject for Query {
    fn type_name(&self) -> &'static str {
        "IEnumerable`1"
    }
}

fn query_of(value: &Value) -> Option<Query> {
    value.with_native(|q: &Query| q.clone())
}

/// The sequence `source` as a query with no stages yet. A null source throws
/// `ArgumentNullException`, as every Linq operator does on the call.
fn source_query(source: &Value) -> Result<Query, Stop> {
    if let Some(query) = query_of(source) {
        return Ok(query);
    }
    match source {
        Value::Null => Err(throw(exceptions::runtime(
            hao::prelude::well_known::SystemType::ArgumentNullException,
        ))),
        Value::Array(_) => Ok(Query::over(source.clone())),
        Value::Native(_) | Value::Object(_) => match source.bcl_part() {
            // An in-module subclass of a collection is read through its
            // collection part.
            Some(n) if n.collection(|_| ()).is_some() => Ok(Query::over(Value::Native(n))),
            _ => Err(Stop::Unevaluable),
        },
        _ => Err(Stop::Unevaluable),
    }
}

impl Query {
    fn over(source: Value) -> Self {
        Query {
            source: Source::Sequence(source),
            stages: Vec::new(),
        }
    }

    fn into_value(self) -> Value {
        Value::Native(Native::new(self))
    }

    /// Whether running it calls a predicate, which may drop elements.
    fn filters(&self) -> bool {
        let inner = match &self.source {
            Source::Ordered { inner, .. }
            | Source::Reversed { inner }
            | Source::Partition { inner, .. } => inner.filters(),
            Source::Sequence(_) => false,
        };
        inner || self.stages.iter().any(|s| matches!(s, Stage::Where(_)))
    }

    /// Whether running it calls any delegate: a `Where`, a `Select` or an
    /// ordering key.
    fn runs_delegates(&self) -> bool {
        let inner = match &self.source {
            Source::Ordered { .. } => true,
            Source::Reversed { inner } | Source::Partition { inner, .. } => inner.runs_delegates(),
            Source::Sequence(_) => false,
        };
        inner || !self.stages.is_empty()
    }

    /// Whether it has a `Where` or `Select` stage, at any depth.
    fn has_stages(&self) -> bool {
        let inner = match &self.source {
            Source::Ordered { inner, .. }
            | Source::Reversed { inner }
            | Source::Partition { inner, .. } => inner.has_stages(),
            Source::Sequence(_) => false,
        };
        inner || !self.stages.is_empty()
    }

    /// The query `Count()` runs: an ordering or a reversal it ends with
    /// doesn't change how many elements it has, so .NET counts what it
    /// orders or reverses without running its keys. An ordering followed by
    /// more stages runs, since those see the elements in order.
    fn unordered(&self) -> Query {
        if !self.stages.is_empty() {
            return self.clone();
        }
        match &self.source {
            Source::Ordered { inner, .. } | Source::Reversed { inner } => inner.unordered(),
            Source::Partition { inner, skip, take } => Query {
                source: Source::Partition {
                    inner: Box::new(inner.unordered()),
                    skip: *skip,
                    take: *take,
                },
                stages: Vec::new(),
            },
            Source::Sequence(_) => self.clone(),
        }
    }

    /// The number of elements of the sequence it reads, without running
    /// anything (its `Where` stages aside, which may drop some).
    fn source_len(&self) -> Option<usize> {
        match &self.source {
            Source::Ordered { inner, .. } | Source::Reversed { inner } => inner.source_len(),
            Source::Partition { inner, skip, take } => {
                let len = inner.source_len()?.saturating_sub(*skip);
                Some(take.map_or(len, |take| len.min(take)))
            }
            Source::Sequence(Value::Array(a)) => Some(a.borrow().len()),
            Source::Sequence(Value::Native(n)) => n.collection(|c| c.items().len()),
            Source::Sequence(_) => None,
        }
    }

    /// A run of the query from its first element.
    pub(crate) fn start(&self) -> Result<Run, Stop> {
        let cursor = match &self.source {
            Source::Sequence(Value::Array(array)) => Cursor::Array {
                array: array.clone(),
                index: 0,
            },
            Source::Sequence(Value::Native(n)) => {
                let (items, version) = known(n.collection(|c| (c.items(), c.version())))?;
                Cursor::Collection {
                    source: n.clone(),
                    version,
                    items,
                    index: 0,
                }
            }
            Source::Sequence(_) => return Err(Stop::Unevaluable),
            Source::Ordered { inner, keys } => Cursor::Ordered {
                inner: Box::new(inner.start()?),
                keys: keys.clone(),
            },
            Source::Reversed { inner } => Cursor::Reversed {
                inner: Box::new(inner.start()?),
            },
            // Nothing to yield: .NET reads none of the source (an ordering
            // computes no keys).
            Source::Partition { take: Some(0), .. } => Cursor::Buffered {
                items: Vec::new(),
                index: 0,
            },
            Source::Partition { inner, skip, .. }
                if inner.source_len().is_some_and(|len| len <= *skip) =>
            {
                Cursor::Buffered {
                    items: Vec::new(),
                    index: 0,
                }
            }
            Source::Partition { inner, skip, take } => Cursor::Partition {
                inner: Box::new(inner.start()?),
                skip: *skip,
                remaining: *take,
            },
        };
        Ok(Run {
            cursor,
            stages: self.stages.clone(),
        })
    }
}

/// `source.Where(predicate)` or `source.Select(selector)`.
pub(crate) fn then(source: &Value, stage: Stage) -> Result<Value, Stop> {
    let mut query = source_query(source)?;
    query.stages.push(stage);
    Ok(query.into_value())
}

/// `source.OrderBy(key)` or `OrderByDescending`.
pub(crate) fn order_by(source: &Value, key: SortKey) -> Result<Value, Stop> {
    let inner = source_query(source)?;
    Ok(Query {
        source: Source::Ordered {
            inner: Box::new(inner),
            keys: vec![key],
        },
        stages: Vec::new(),
    }
    .into_value())
}

/// `source.Reverse()`.
pub(crate) fn reverse(source: &Value) -> Result<Value, Stop> {
    let inner = source_query(source)?;
    Ok(Query {
        source: Source::Reversed {
            inner: Box::new(inner),
        },
        stages: Vec::new(),
    }
    .into_value())
}

/// `source.Skip(skip)` or `source.Take(take)`. Over a query with a `Where`
/// or `Select`, .NET's partitions may skip running a selector for the
/// elements they drop, which isn't modeled.
pub(crate) fn partition(source: &Value, skip: usize, take: Option<usize>) -> Result<Value, Stop> {
    let inner = source_query(source)?;
    if inner.has_stages() {
        return Err(Stop::Unevaluable);
    }
    Ok(Query {
        source: Source::Partition {
            inner: Box::new(inner),
            skip,
            take,
        },
        stages: Vec::new(),
    }
    .into_value())
}

/// The elements of `source` when reading them runs no delegate (an array, a
/// modeled collection, or a query of `Skip`/`Take`/`Reverse` over one);
/// `Unevaluable` otherwise, for the operators whose delegate calls .NET
/// optimizes in ways not modeled (`Last` of a `Select` calls its selector
/// once, and of a `Where` tests from the end).
pub(crate) fn delegate_free_items(
    source: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<Vec<Value>, Stop> {
    let query = source_query(source)?;
    if query.runs_delegates() {
        return Err(Stop::Unevaluable);
    }
    query.start()?.drain(call)
}

/// `ordered.ThenBy(key)` or `ThenByDescending`: a further key for the
/// elements the earlier ones leave tied.
pub(crate) fn then_by(ordered: &Value, key: SortKey) -> Result<Value, Stop> {
    let mut query = source_query(ordered)?;
    match (&mut query.source, query.stages.is_empty()) {
        (Source::Ordered { keys, .. }, true) => keys.push(key),
        // Not the result of an `OrderBy`: not an `IOrderedEnumerable`.
        _ => return Err(Stop::Unevaluable),
    }
    Ok(query.into_value())
}

/// How far a run has read its source.
#[derive(Debug)]
enum Cursor {
    /// An array, read live by index.
    Array { array: Array, index: usize },
    /// A modeled collection: its elements when the run started, and its
    /// version then; a change to it before the run ends makes .NET throw.
    Collection {
        source: Native,
        version: u64,
        items: Vec<Value>,
        index: usize,
    },
    /// An ordered query not read yet.
    Ordered { inner: Box<Run>, keys: Vec<SortKey> },
    /// A reversed query not read yet.
    Reversed { inner: Box<Run> },
    /// A partition: `skip` elements still to drop, then `remaining` to yield.
    Partition {
        inner: Box<Run>,
        skip: usize,
        remaining: Option<usize>,
    },
    /// Elements already read: an ordered query's sorted, a reversed one's
    /// backwards.
    Buffered { items: Vec<Value>, index: usize },
}

impl Cursor {
    fn next(&mut self, call: &mut IntrinsicCall<'_>) -> Result<Option<Value>, Stop> {
        match self {
            Cursor::Array { array, index } => {
                let item = array.borrow().items.get(*index).cloned();
                *index += usize::from(item.is_some());
                Ok(item)
            }
            Cursor::Collection {
                source,
                version,
                items,
                index,
            } => {
                if known(source.collection(|c| c.version()))? != *version {
                    return Err(Stop::Unevaluable);
                }
                let item = items.get(*index).cloned();
                *index += usize::from(item.is_some());
                Ok(item)
            }
            Cursor::Ordered { inner, keys } => {
                let items = sorted(inner.drain(call)?, keys, call)?;
                *self = Cursor::Buffered { items, index: 0 };
                self.next(call)
            }
            Cursor::Reversed { inner } => {
                let mut items = inner.drain(call)?;
                items.reverse();
                *self = Cursor::Buffered { items, index: 0 };
                self.next(call)
            }
            Cursor::Partition {
                inner,
                skip,
                remaining,
            } => {
                // `Take` stops reading its source once it has its count.
                if *remaining == Some(0) {
                    return Ok(None);
                }
                while *skip > 0 {
                    if inner.next(call)?.is_none() {
                        return Ok(None);
                    }
                    *skip -= 1;
                }
                let item = inner.next(call)?;
                if let (Some(_), Some(remaining)) = (&item, remaining) {
                    *remaining -= 1;
                }
                Ok(item)
            }
            Cursor::Buffered { items, index } => {
                let item = items.get(*index).cloned();
                *index += usize::from(item.is_some());
                Ok(item)
            }
        }
    }
}

/// `items` in the order of `keys`, as `OrderBy(…).ThenBy(…)` yields them:
/// every element's first key computed in order, then every element's
/// second, and so on; a stable sort on them.
fn sorted(
    items: Vec<Value>,
    keys: &[SortKey],
    call: &mut IntrinsicCall<'_>,
) -> Result<Vec<Value>, Stop> {
    let mut columns = Vec::with_capacity(keys.len());
    for key in keys {
        let mut column = Vec::with_capacity(items.len());
        for item in &items {
            column.push(function(call, &key.selector, std::slice::from_ref(item))?);
        }
        columns.push(column);
    }
    let mut failed = false;
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        for (key, column) in keys.iter().zip(&columns) {
            let Some(o) = order::compare(&column[a], &column[b], key.ty.as_ref()) else {
                failed = true;
                return Ordering::Equal;
            };
            let o = if key.descending { o.reverse() } else { o };
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    if failed {
        return Err(Stop::Unevaluable);
    }
    Ok(order.into_iter().map(|i| items[i].clone()).collect())
}

/// A query being run.
#[derive(Debug)]
pub(crate) struct Run {
    cursor: Cursor,
    stages: Vec<Stage>,
}

impl Run {
    /// The next element, its stages applied; `None` past the last.
    pub(crate) fn next(&mut self, call: &mut IntrinsicCall<'_>) -> Result<Option<Value>, Stop> {
        'element: loop {
            let Some(mut item) = self.cursor.next(call)? else {
                return Ok(None);
            };
            for stage in &self.stages {
                match stage {
                    Stage::Where(predicate) => {
                        if !holds(call, predicate, &item)? {
                            continue 'element;
                        }
                    }
                    Stage::Select(selector) => {
                        item = function(call, selector, std::slice::from_ref(&item))?;
                    }
                }
            }
            return Ok(Some(item));
        }
    }

    /// Every element left.
    pub(crate) fn drain(&mut self, call: &mut IntrinsicCall<'_>) -> Result<Vec<Value>, Stop> {
        let mut items = Vec::new();
        while let Some(item) = self.next(call)? {
            items.push(item);
        }
        Ok(items)
    }
}

/// A run of `source`, a query or any sequence a query can read.
pub(crate) fn run_of(source: &Value) -> Result<Run, Stop> {
    source_query(source)?.start()
}

/// `Count()` of `source`: its orderings don't run (.NET counts what they
/// order), but its `Where` and `Select` delegates do.
pub(crate) fn count(source: &Value, call: &mut IntrinsicCall<'_>) -> Result<usize, Stop> {
    let query = source_query(source)?.unordered();
    let mut run = query.start()?;
    let mut count = 0;
    while run.next(call)?.is_some() {
        count += 1;
    }
    Ok(count)
}

/// `Any()` of `source`: with no `Where` in it, .NET reads only the length
/// of the sequence it starts from, running none of its delegates.
pub(crate) fn any(source: &Value, call: &mut IntrinsicCall<'_>) -> Result<bool, Stop> {
    let query = source_query(source)?;
    if !query.filters() {
        return Ok(known(query.source_len())? > 0);
    }
    Ok(query.start()?.next(call)?.is_some())
}

/// The enumerator a query's `GetEnumerator` returns.
#[derive(Debug)]
pub struct QueryEnumerator {
    /// The run; out of the object while a step runs delegates.
    run: Option<Run>,
    current: Option<Value>,
}

impl NativeObject for QueryEnumerator {
    fn type_name(&self) -> &'static str {
        "IEnumerator`1"
    }
}

/// `query.GetEnumerator()`, or `None` when `value` isn't a query.
pub(crate) fn enumerator(value: &Value) -> Option<Result<Value, Stop>> {
    let query = query_of(value)?;
    Some(query.start().map(|run| {
        Value::Native(Native::new(QueryEnumerator {
            run: Some(run),
            current: None,
        }))
    }))
}

/// `MoveNext()` on a query's enumerator, or `None` when `value` isn't one.
pub(crate) fn move_next(value: &Value, call: &mut IntrinsicCall<'_>) -> Option<Result<bool, Stop>> {
    let taken = value.with_native_mut(|e: &mut QueryEnumerator| e.run.take())?;
    // A delegate of the query enumerating it again, mid-step.
    let Some(mut run) = taken else {
        return Some(Err(Stop::Unevaluable));
    };
    let step = run.next(call);
    value.with_native_mut(|e: &mut QueryEnumerator| {
        e.run = Some(run);
        e.current = step.as_ref().ok().cloned().flatten();
    });
    Some(step.map(|item| item.is_some()))
}

/// `Current` on a query's enumerator, or `None` when `value` isn't one.
pub(crate) fn current(value: &Value) -> Option<Option<Value>> {
    value.with_native(|e: &QueryEnumerator| e.current.clone())
}

/// Whether `value` is a query's enumerator.
pub(crate) fn is_enumerator(value: &Value) -> bool {
    value.with_native(|_: &QueryEnumerator| ()).is_some()
}
