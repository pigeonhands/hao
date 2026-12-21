//! Stage 6: names locals and stack temps from how they're used, and places
//! their declarations.
//!
//! A variable is named after the loop it counts (`i`, `j`, `k`), the call
//! or property that produced it (`GetFoo()` → `foo`), the type it's created
//! as or cast to, or else its type (`text`, `num`, `flag`, `stringBuilder`).
//! Names are made unique with a number (`num2`) and never shadow a
//! parameter. Each declaration goes in the innermost block holding every
//! use: on its first assignment when that's a plain store, otherwise as a
//! separate `T x;` before it.

use std::collections::{HashMap, HashSet};

use super::{
    ast::{count_uses_by, walk_exprs, Const, Expr, Stmt, StmtKind},
    types::{member_name, Types},
};
use crate::dotnet::{
    csharp::identifiers::{self, is_keyword, KEYWORDS},
    entries::TypeDefOrRef,
    signature::{PrimitiveType, TypeSig},
};

/// A variable that needs a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Var {
    Local(u16),
    Temp(u32),
    Exception,
}

impl Var {
    pub fn of(e: &Expr) -> Option<Self> {
        Some(match e {
            Expr::Local(i) => Self::Local(*i),
            Expr::Temp(t) => Self::Temp(*t),
            Expr::Exception => Self::Exception,
            _ => return None,
        })
    }

    fn expr(self) -> Expr {
        match self {
            Self::Local(i) => Expr::Local(i),
            Self::Temp(t) => Expr::Temp(t),
            Self::Exception => Expr::Exception,
        }
    }
}

/// The names chosen for a method's variables.
#[derive(Debug, Default)]
pub(crate) struct Names {
    pub vars: HashMap<Var, String>,
    /// Parameter names by IL argument index.
    pub args: HashMap<u16, String>,
    /// Variables declared by the statement that introduces them (`for`,
    /// `using`), whose type is written there.
    pub declared_inline: HashSet<Var>,
}

impl Names {
    pub fn var(&self, v: Var) -> &str {
        self.vars.get(&v).map_or("v", |s| s.as_str())
    }
}

/// `StringBuilder` → `stringBuilder`, ``List`1`` → `list`, `IShape` → `shape`.
fn camel(name: &str) -> String {
    let name = name.split('`').next().unwrap_or(name);
    let name = name.rsplit(['.', '/', '+']).next().unwrap_or(name);
    let mut chars: Vec<char> = name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if chars.len() > 2 && chars[0] == 'I' && chars[1].is_uppercase() && chars[2].is_lowercase() {
        chars.remove(0);
    }
    // Lower the leading run of capitals: `HTTPClient` → `httpClient`.
    let mut i = 0;
    while i < chars.len() && chars[i].is_uppercase() {
        let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
        if i > 0 && next_lower {
            break;
        }
        chars[i] = chars[i].to_ascii_lowercase();
        i += 1;
    }
    let s: String = chars.into_iter().collect();
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
        return "v".into();
    }
    s
}

fn type_def_or_ref_name(t: &TypeDefOrRef) -> String {
    match t {
        TypeDefOrRef::TypeSpec(s) => type_hint(&s.get().signature),
        other => camel(&other.name()),
    }
}

/// A name from a type.
fn type_hint(ty: &TypeSig) -> String {
    match ty.unmodified() {
        TypeSig::Primitive(p) => match p {
            PrimitiveType::Boolean => "flag",
            PrimitiveType::Char => "c",
            PrimitiveType::String => "text",
            PrimitiveType::Object => "obj",
            PrimitiveType::I | PrimitiveType::U => "ptr",
            _ => "num",
        }
        .into(),
        TypeSig::SzArray(e) | TypeSig::Array { element: e, .. } => match e.unmodified() {
            TypeSig::Primitive(_) => "array".into(),
            e => format!("{}Array", type_hint(e)),
        },
        TypeSig::Ptr(_) => "ptr".into(),
        TypeSig::ByRef(t) => type_hint(t),
        TypeSig::Class(t) | TypeSig::ValueType(t) => type_def_or_ref_name(t),
        TypeSig::GenericInst { generic, .. } => type_hint(generic),
        TypeSig::Var(_) | TypeSig::MVar(_) => "val".into(),
        _ => "v".into(),
    }
}

/// A name from the expression that first fills the variable.
fn value_hint(e: &Expr) -> Option<String> {
    match e {
        Expr::Call { method, kind, .. } => {
            if *kind == super::ast::CallKind::New {
                return super::types::declaring_type(method).map(|t| type_def_or_ref_name(&t));
            }
            let name = member_name(method);
            let name = name
                .strip_prefix("Get")
                .filter(|n| n.starts_with(char::is_uppercase))?;
            Some(camel(name))
        }
        Expr::Property { name, .. } if name != "Item" => Some(camel(name)),
        Expr::Cast(t, _) | Expr::As(t, _) => super::types::token_type(t).map(|t| type_hint(&t)),
        _ => None,
    }
}

/// The first value stored in each variable.
fn first_stores(stmts: &[Stmt], out: &mut HashMap<Var, Expr>) {
    walk_exprs(stmts, &mut |e| {
        e.any(&mut |x| {
            if let Expr::Assign(t, v) = x {
                if let Some(var) = Var::of(t) {
                    out.entry(var).or_insert_with(|| (**v).clone());
                }
            }
            false
        });
    });
}

/// Loop counters by nesting depth, and foreach/catch variables.
fn special_vars(
    stmts: &[Stmt],
    depth: usize,
    counters: &mut HashMap<Var, usize>,
    construct: &mut HashSet<Var>,
) {
    for s in stmts {
        let mut inner = depth;
        match &s.kind {
            StmtKind::For {
                init: Some(init), ..
            } => {
                let var = match &init.kind {
                    StmtKind::Expr(Expr::Assign(t, _)) => Var::of(t),
                    StmtKind::Decl(t, _) => Var::of(t),
                    _ => None,
                };
                if let Some(v) = var {
                    counters.entry(v).or_insert(depth);
                }
                inner += 1;
            }
            StmtKind::Foreach { var, .. } => {
                if let Some(v) = Var::of(var) {
                    construct.insert(v);
                }
            }
            StmtKind::Try { catches, .. } => {
                for c in catches {
                    if let Some(v) = c.var.as_ref().and_then(Var::of) {
                        construct.insert(v);
                    }
                }
            }
            _ => {}
        }
        s.blocks(&mut |b| special_vars(b, inner, counters, construct));
    }
}

fn collect_foreach_vars(stmts: &[Stmt], out: &mut HashSet<Var>) {
    for s in stmts {
        if let StmtKind::Foreach { var, .. } = &s.kind {
            out.extend(Var::of(var));
        }
        s.blocks(&mut |b| collect_foreach_vars(b, out));
    }
}

/// Every variable, in the order of first occurrence.
fn all_vars(stmts: &[Stmt]) -> Vec<Var> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    walk_exprs(stmts, &mut |e| {
        e.any(&mut |x| {
            if let Some(v) = Var::of(x) {
                if seen.insert(v) {
                    ordered.push(v);
                }
            }
            false
        });
    });
    ordered
}

/// Uses of each variable in `stmts`, nested blocks included.
type UseCounts = HashMap<Var, usize>;

fn use_counts(stmts: &[Stmt]) -> UseCounts {
    count_uses_by(stmts, Var::of)
}

/// [`use_counts`] of each statement of `list`.
fn statement_use_counts(list: &[Stmt]) -> Vec<UseCounts> {
    list.iter()
        .map(|s| use_counts(std::slice::from_ref(s)))
        .collect()
}

/// Chooses names for every variable and places declarations.
pub(crate) fn name(stmts: &mut Vec<Stmt>, types: &Types) -> Names {
    let mut names = Names::default();
    let m = types.method;
    let mut taken: HashSet<String> = KEYWORDS.iter().map(|s| s.to_string()).collect();
    let param_names = identifiers::param_names(m);
    let first = (!m.is_static()) as u16;
    if !m.is_static() {
        names.args.insert(0, "this".into());
    }
    for (i, name) in param_names.into_iter().enumerate() {
        taken.insert(name.clone());
        names.args.insert(i as u16 + first, name);
    }

    let vars = all_vars(stmts);
    let mut stores = HashMap::new();
    first_stores(stmts, &mut stores);
    let mut counters = HashMap::new();
    let mut construct = HashSet::new();
    special_vars(stmts, 0, &mut counters, &mut construct);
    let mut foreach_vars = HashSet::new();
    collect_foreach_vars(stmts, &mut foreach_vars);

    for &var in &vars {
        let ty = types.of(&var.expr());
        let base = if var == Var::Exception {
            "ex".to_string()
        } else if foreach_vars.contains(&var) {
            match ty.as_ref().map(|t| t.unmodified()) {
                Some(
                    TypeSig::Var(_) | TypeSig::MVar(_) | TypeSig::Primitive(PrimitiveType::Object),
                )
                | None => "item".to_string(),
                Some(t) => type_hint(t),
            }
        } else if let (Some(&depth), true) = (
            counters.get(&var),
            ty.as_ref().is_some_and(|t| {
                matches!(
                    t.unmodified(),
                    TypeSig::Primitive(PrimitiveType::I4 | PrimitiveType::I8 | PrimitiveType::U4)
                )
            }),
        ) {
            ["i", "j", "k", "l", "m", "n"]
                .get(depth)
                .unwrap_or(&"i")
                .to_string()
        } else if let Some(hint) = stores.get(&var).and_then(value_hint) {
            hint
        } else if let Some(ty) = &ty {
            type_hint(ty)
        } else {
            "v".into()
        };
        let base = if is_keyword(&base) {
            format!("{base}Value")
        } else {
            base
        };
        let mut name = base.clone();
        let mut n = 2;
        while taken.contains(&name) {
            name = format!("{base}{n}");
            n += 1;
        }
        taken.insert(name.clone());
        names.vars.insert(var, name);
    }

    // Declarations. Placing one never changes where another goes: a
    // declaration replaces a store of the same variable or is inserted before
    // the statement that first uses it, after those placed earlier.
    let totals = use_counts(stmts);
    let to_declare: Vec<(Var, usize)> = vars
        .into_iter()
        .filter(|var| *var != Var::Exception && !construct.contains(var))
        .map(|var| (var, totals.get(&var).copied().unwrap_or(0)))
        .collect();
    let counts = statement_use_counts(stmts);
    place_declarations(stmts, counts, &to_declare, &mut names.declared_inline);
    names
}

fn head_uses(s: &Stmt, var: &Expr) -> usize {
    let mut n = 0;
    s.exprs(&mut |e| {
        e.any(&mut |x| {
            if x == var {
                n += 1;
            }
            false
        });
    });
    n
}

fn is_loop(s: &Stmt) -> bool {
    matches!(
        s.kind,
        StmtKind::While(..)
            | StmtKind::DoWhile(..)
            | StmtKind::For { .. }
            | StmtKind::Foreach { .. }
    )
}

/// Where one variable's declaration goes within a statement list.
enum Placement {
    /// In block `block` of statement `statement`, all of whose uses it holds.
    Nested { statement: usize, block: usize },
    /// At statement `statement` of this list, the first to use it.
    Here {
        statement: usize,
        all_uses_here: bool,
    },
}

/// Declares each of `vars` (with its total use count) in the innermost block
/// holding every use: on its first assignment when that is a plain store,
/// else as a separate `T x;` before the first statement using it. `counts`
/// are the [`statement_use_counts`] of `list`.
///
/// Every placement is decided on the list as given, then applied; a
/// declaration of one variable never moves another's.
fn place_declarations(
    list: &mut Vec<Stmt>,
    counts: Vec<UseCounts>,
    vars: &[(Var, usize)],
    inline: &mut HashSet<Var>,
) {
    if vars.is_empty() {
        return;
    }
    // Per statement, per block, per statement of the block: uses.
    let mut block_counts: HashMap<usize, Vec<Vec<UseCounts>>> = HashMap::new();
    let mut placements = Vec::with_capacity(vars.len());
    for &(var, total) in vars {
        let Some(first) = counts.iter().position(|c| c.contains_key(&var)) else {
            continue;
        };
        let all_uses_here = counts[first].get(&var) == Some(&total);
        let mut placement = Placement::Here {
            statement: first,
            all_uses_here,
        };
        if all_uses_here && head_uses(&list[first], &var.expr()) == 0 {
            let looped = is_loop(&list[first]);
            let mut blocks = Vec::new();
            list[first].blocks(&mut |b| blocks.push(b));
            let nested = block_counts
                .entry(first)
                .or_insert_with(|| blocks.iter().map(|b| statement_use_counts(b)).collect());
            let chosen = nested.iter().zip(&blocks).position(|(statements, block)| {
                let uses: usize = statements.iter().filter_map(|c| c.get(&var)).sum();
                uses == total && (!looped || starts_with_store(block, statements, var))
            });
            if let Some(block) = chosen {
                placement = Placement::Nested {
                    statement: first,
                    block,
                };
            }
        }
        placements.push((var, total, placement));
    }

    // Nested declarations, one block at a time, in variable order.
    // ((statement, block), variables with their totals), in first-use order.
    type BlockGroup = ((usize, usize), Vec<(Var, usize)>);
    let mut by_block: Vec<BlockGroup> = Vec::new();
    for &(var, total, ref placement) in &placements {
        if let Placement::Nested { statement, block } = *placement {
            match by_block
                .iter_mut()
                .find(|(at, _)| *at == (statement, block))
            {
                Some((_, group)) => group.push((var, total)),
                None => by_block.push(((statement, block), vec![(var, total)])),
            }
        }
    }
    for ((statement, block), group) in by_block {
        let nested = block_counts
            .get_mut(&statement)
            .expect("counted when chosen");
        let mut counts = Some(std::mem::take(&mut nested[block]));
        let mut index = 0;
        list[statement].blocks_mut(&mut |b| {
            if index == block {
                if let Some(counts) = counts.take() {
                    place_declarations(b, counts, &group, inline);
                }
            }
            index += 1;
        });
    }

    // Declarations at this level, in variable order; inserted ones go before
    // their statement, after any inserted there earlier.
    let mut inserted: Vec<(usize, Stmt)> = Vec::new();
    for (var, _, placement) in placements {
        let Placement::Here {
            statement,
            all_uses_here,
        } = placement
        else {
            continue;
        };
        if !declare_at(&mut list[statement], var, all_uses_here, inline) {
            inserted.push((statement, Stmt::bare(StmtKind::Decl(var.expr(), None))));
        }
    }
    if !inserted.is_empty() {
        inserted.sort_by_key(|(statement, _)| *statement);
        let old = std::mem::take(list);
        let mut inserted = inserted.into_iter().peekable();
        for (index, stmt) in old.into_iter().enumerate() {
            while let Some((_, decl)) = inserted.next_if(|(at, _)| *at == index) {
                list.push(decl);
            }
            list.push(stmt);
        }
    }
}

/// Whether the first statement of `block` that uses `var` stores to it;
/// `counts` are the block's [`statement_use_counts`].
fn starts_with_store(block: &[Stmt], counts: &[UseCounts], var: Var) -> bool {
    counts
        .iter()
        .position(|c| c.contains_key(&var))
        .is_some_and(|i| {
            matches!(&block[i].kind, StmtKind::Expr(Expr::Assign(t, _)) if Var::of(t) == Some(var))
        })
}

/// Declares `var` at `stmt`, its first use, by turning a store into a
/// declaration (`x = e` → `T x = e`, also as a `for` initializer) or
/// marking a `using` variable as declared there. `false` when `stmt` can't
/// declare it, so a separate declaration has to go before it.
fn declare_at(stmt: &mut Stmt, var: Var, all_uses_here: bool, inline: &mut HashSet<Var>) -> bool {
    let e = var.expr();
    match &mut stmt.kind {
        StmtKind::Expr(Expr::Assign(t, value)) if **t == e => {
            let value = std::mem::replace(&mut **value, Expr::Const(Const::Null));
            stmt.kind = StmtKind::Decl(e, Some(value));
            true
        }
        StmtKind::For {
            init: Some(init), ..
        } if all_uses_here => match &mut init.kind {
            StmtKind::Expr(Expr::Assign(t, value)) if **t == e => {
                let value = std::mem::replace(&mut **value, Expr::Const(Const::Null));
                init.kind = StmtKind::Decl(e, Some(value));
                true
            }
            _ => false,
        },
        StmtKind::Using(Expr::Assign(t, _), _) if all_uses_here && **t == e => {
            inline.insert(var);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_cases_type_names() {
        assert_eq!(camel("StringBuilder"), "stringBuilder");
        assert_eq!(camel("List`1"), "list");
        assert_eq!(camel("IShape"), "shape");
        assert_eq!(camel("HTTPClient"), "httpClient");
        assert_eq!(camel("Counter/Snapshot"), "snapshot");
        assert_eq!(type_hint(&TypeSig::STRING), "text");
        assert_eq!(type_hint(&TypeSig::sz_array(TypeSig::INT32)), "array");
    }

    #[test]
    fn declares_at_first_store_in_the_narrowest_block() {
        use crate::dotnet::{
            entries::Method, md::streams::tables_stream::MethodFlags, signature::MethodSig,
        };
        let m = Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "M",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::BOOL]),
        );
        let locals = [TypeSig::INT32, TypeSig::STRING];
        let types = Types {
            method: &m,
            locals: &locals,
            temps: HashMap::new(),
        };
        let store = |v: Expr, e: Expr| Stmt::bare(StmtKind::Expr(Expr::assign(v, e)));
        // if (a) { x = 1; x = x + 1; } s = "a"; s = s;
        let mut stmts = vec![
            Stmt::bare(StmtKind::If(
                Expr::Arg(0),
                vec![
                    store(Expr::Local(0), Expr::i4(1)),
                    store(Expr::Local(0), Expr::Local(0)),
                ],
                vec![],
            )),
            store(Expr::Local(1), Expr::Const(Const::Str("a".into()))),
            store(Expr::Local(1), Expr::Local(1)),
        ];
        let names = name(&mut stmts, &types);
        assert_eq!(names.var(Var::Local(0)), "num");
        assert_eq!(names.var(Var::Local(1)), "text");
        let StmtKind::If(_, then, _) = &stmts[0].kind else {
            panic!()
        };
        assert!(matches!(
            then[0].kind,
            StmtKind::Decl(Expr::Local(0), Some(_))
        ));
        assert!(matches!(
            stmts[1].kind,
            StmtKind::Decl(Expr::Local(1), Some(_))
        ));
    }
}
