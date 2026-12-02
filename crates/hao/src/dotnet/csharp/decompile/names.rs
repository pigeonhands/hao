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
    ast::{count_uses, walk_exprs, Const, Expr, Stmt, StmtKind},
    types::{member_name, Types},
};
use crate::dotnet::{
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

const KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "base",
    "bool",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "decimal",
    "default",
    "delegate",
    "do",
    "double",
    "else",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "finally",
    "fixed",
    "float",
    "for",
    "foreach",
    "goto",
    "if",
    "implicit",
    "in",
    "int",
    "interface",
    "internal",
    "is",
    "lock",
    "long",
    "namespace",
    "new",
    "null",
    "object",
    "operator",
    "out",
    "override",
    "params",
    "private",
    "protected",
    "public",
    "readonly",
    "ref",
    "return",
    "sbyte",
    "sealed",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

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

fn all_vars(stmts: &[Stmt]) -> Vec<Var> {
    let mut seen = Vec::new();
    walk_exprs(stmts, &mut |e| {
        e.any(&mut |x| {
            if let Some(v) = Var::of(x) {
                if !seen.contains(&v) {
                    seen.push(v);
                }
            }
            false
        });
    });
    seen
}

/// Chooses names for every variable and places declarations.
pub(crate) fn name(stmts: &mut Vec<Stmt>, types: &Types) -> Names {
    let mut names = Names::default();
    let m = types.method;
    let mut taken: HashSet<String> = KEYWORDS.iter().map(|s| s.to_string()).collect();
    let first = (!m.is_static()) as u16;
    if !m.is_static() {
        names.args.insert(0, "this".into());
    }
    for i in 0..m.signature.params.len() {
        let name = m.param_name(i);
        taken.insert(name.clone());
        names.args.insert(i as u16 + first, name);
    }

    let mut stores = HashMap::new();
    first_stores(stmts, &mut stores);
    let mut counters = HashMap::new();
    let mut construct = HashSet::new();
    special_vars(stmts, 0, &mut counters, &mut construct);
    let mut foreach_vars = HashSet::new();
    collect_foreach_vars(stmts, &mut foreach_vars);

    for var in all_vars(stmts) {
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
        let base = if KEYWORDS.contains(&base.as_str()) {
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

    // Declarations, outermost-first order doesn't matter: each is independent.
    for var in all_vars(stmts) {
        if var == Var::Exception || construct.contains(&var) {
            continue;
        }
        let e = var.expr();
        let total = count_uses(stmts, &e);
        place_declaration(stmts, &e, total, &mut names.declared_inline);
    }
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

/// Whether the first statement of `list` that uses `var` stores to it.
fn starts_with_store(list: &[Stmt], var: &Expr) -> bool {
    list.iter()
        .find(|s| count_uses(std::slice::from_ref(s), var) > 0)
        .is_some_and(|s| matches!(&s.kind, StmtKind::Expr(Expr::Assign(t, _)) if **t == *var))
}

fn place_declaration(
    list: &mut Vec<Stmt>,
    var: &Expr,
    total: usize,
    inline: &mut HashSet<Var>,
) -> bool {
    let counts: Vec<usize> = list
        .iter()
        .map(|s| count_uses(std::slice::from_ref(s), var))
        .collect();
    let Some(first) = counts.iter().position(|&c| c > 0) else {
        return false;
    };
    if counts[first] == total && head_uses(&list[first], var) == 0 {
        let looped = is_loop(&list[first]);
        let mut placed = false;
        list[first].blocks_mut(&mut |b| {
            if !placed && count_uses(b, var) == total && (!looped || starts_with_store(b, var)) {
                placed = place_declaration(b, var, total, inline);
            }
        });
        if placed {
            return true;
        }
    }
    let all_here = counts[first] == total;
    let stmt = &mut list[first];
    match &mut stmt.kind {
        StmtKind::Expr(Expr::Assign(t, value)) if **t == *var => {
            let value = std::mem::replace(&mut **value, Expr::Const(Const::Null));
            stmt.kind = StmtKind::Decl(var.clone(), Some(value));
            return true;
        }
        StmtKind::For {
            init: Some(init), ..
        } if all_here => {
            if let StmtKind::Expr(Expr::Assign(t, value)) = &mut init.kind {
                if **t == *var {
                    let value = std::mem::replace(&mut **value, Expr::Const(Const::Null));
                    init.kind = StmtKind::Decl(var.clone(), Some(value));
                    return true;
                }
            }
        }
        StmtKind::Using(Expr::Assign(t, _), _) if all_here && **t == *var => {
            if let Some(v) = Var::of(var) {
                inline.insert(v);
            }
            return true;
        }
        _ => {}
    }
    list.insert(first, Stmt::bare(StmtKind::Decl(var.clone(), None)));
    true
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
