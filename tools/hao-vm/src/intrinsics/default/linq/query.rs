//! A deferred Linq query: a source, then `Where`/`Select` stages, run one
//! element at a time as it is enumerated, so each delegate runs when .NET
//! would run it (interleaved with the loop that consumes the query). An
//! `OrderBy` reads its whole source when first enumerated, computes every
//! key, then yields the elements in key order.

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
        Value::Native(n) if n.collection(|_| ()).is_some() => Ok(Query::over(source.clone())),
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
            Source::Ordered { inner, .. } => inner.filters(),
            Source::Sequence(_) => false,
        };
        inner || self.stages.iter().any(|s| matches!(s, Stage::Where(_)))
    }

    /// The same query without its orderings, which don't change how many
    /// elements it has.
    fn unordered(&self) -> Query {
        match &self.source {
            Source::Ordered { inner, .. } => {
                let mut query = inner.unordered();
                query.stages.extend(self.stages.iter().cloned());
                query
            }
            Source::Sequence(_) => self.clone(),
        }
    }

    /// The number of elements of the sequence it reads, without running
    /// anything.
    fn source_len(&self) -> Option<usize> {
        match &self.source {
            Source::Ordered { inner, .. } => inner.source_len(),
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
    /// The elements of an ordered query, sorted.
    Sorted { items: Vec<Value>, index: usize },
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
                *self = Cursor::Sorted { items, index: 0 };
                self.next(call)
            }
            Cursor::Sorted { items, index } => {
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
