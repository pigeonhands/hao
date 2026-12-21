//! Lowering state: the lexical scope, grouped-call resolution and the record of preamble needs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Expr, Ident, Type};

use super::super::model::{Import, ManagedBody, Stmt};
use super::super::typing::Scope;
use super::idents::{
    bound_type_name, boxes_as_value, static_field_token_ident, this_ident, type_token_ident,
    type_token_key,
};
use crate::type_token::TypeToken;

/// One `obj.Field` access on a bound local, resolved in the preamble.
/// `owner` evaluates to the full name of the type declaring the field.
pub(super) struct FieldNeed {
    pub(super) token: Ident,
    pub(super) owner: TokenStream,
    pub(super) field: Ident,
}

/// One `new(<value>)` construction, resolved in the preamble.
pub(super) struct ConstructNeed {
    pub(super) id: usize,
    pub(super) owner: Type,
    pub(super) is_ensure: bool,
    pub(super) value: Expr,
}

/// What the lowered body references that the preamble resolves against the
/// module, recorded while emitting.
#[derive(Default)]
pub(super) struct Needs {
    pub(super) type_tokens: BTreeMap<String, TypeToken>,
    pub(super) fields: Vec<FieldNeed>,
    pub(super) static_fields: Vec<(Ident, Ident, Ident)>,
    pub(super) constructs: Vec<ConstructNeed>,
    pub(super) new_objs: Vec<(Ident, usize)>,
    pub(super) type_of: bool,
    pub(super) init_array: bool,
    pub(super) errors: Vec<syn::Error>,
}

impl Needs {
    /// Whether anything needs a module to resolve.
    pub(super) fn any(&self) -> bool {
        !self.type_tokens.is_empty()
            || !self.fields.is_empty()
            || !self.static_fields.is_empty()
            || !self.constructs.is_empty()
            || !self.new_objs.is_empty()
            || self.type_of
            || self.init_array
    }
}

/// Lowering state: grouped-call resolution, the lexical scope, and the record
/// of preamble needs. `Type.M(..)` resolves to the group's method with no
/// receiver; `recv.M(..)` resolves to the group method of `recv`'s declared
/// type in scope (an instance call); anything else is a flat method call.
pub(crate) struct LowerCtx {
    pub(super) groups: HashSet<(String, String)>,
    /// type name → every member its group imports, in order: `new <Type>(..)`
    /// picks the constructor among them by catalog call kind and arity.
    pub(super) members: HashMap<String, Vec<String>>,
    /// The method's params, in order, for `boxed_params()`.
    pub(super) params: Vec<(Ident, TypeToken)>,
    /// Whether argument 0 is `this`, shifting the params to `ldarg 1..`.
    pub(super) has_this: bool,
    /// The full name of `this`'s type, for `this.Field`.
    this_type_name: Option<TokenStream>,
    /// The method's result type, which `result = ..;` converts to.
    pub(super) result: TypeToken,
    pub(super) scope: Scope,
    /// Each statement's position in a pre-order walk, naming its preamble
    /// bindings uniquely.
    stmt_ids: HashMap<*const Stmt, usize>,
    pub(super) needs: RefCell<Needs>,
}

impl LowerCtx {
    pub(super) fn new(mb: &ManagedBody) -> Self {
        let mut groups = HashSet::new();
        let mut members: HashMap<String, Vec<String>> = HashMap::new();
        let mut add = |t: String, m: String| {
            if groups.insert((t.clone(), m.clone())) {
                members.entry(t).or_default().push(m);
            }
        };
        for im in &mb.imports {
            if let Import::Group {
                type_name, methods, ..
            } = im
            {
                for (m, _, _) in methods {
                    add(type_name.to_string(), m.to_string());
                }
            }
        }
        for (t, m) in &mb.bridged_groups {
            add(t.to_string(), m.to_string());
        }
        let mut stmt_ids = HashMap::new();
        Stmt::walk(&mb.body, &mut |s| {
            let next = stmt_ids.len();
            stmt_ids.insert(s as *const Stmt, next);
        });
        let scope = Scope::default();
        if let Some(this) = &mb.this {
            scope.declare(&this_ident(), this.ty.clone());
        }
        for (name, ty) in &mb.params {
            scope.declare(name, ty.clone());
        }
        let this_type_name = mb.this.as_ref().and_then(|this| match &this.type_name {
            Some(name) => Some(quote!(#name)),
            None => this.ty.bind_type().map(bound_type_name),
        });
        Self {
            groups,
            members,
            params: mb.params.clone(),
            has_this: mb.this.is_some(),
            this_type_name,
            result: mb.result.clone(),
            scope,
            stmt_ids,
            needs: RefCell::new(Needs::default()),
        }
    }

    pub(super) fn stmt_id(&self, s: &Stmt) -> usize {
        self.stmt_ids[&(s as *const Stmt)]
    }

    pub(super) fn error(&self, span: proc_macro2::Span, message: impl std::fmt::Display) {
        self.needs
            .borrow_mut()
            .errors
            .push(syn::Error::new(span, message));
    }

    /// `__tt_<key>.clone()` — the preamble-resolved type token for `ty`
    /// (recorded as needed), or a `compile_error!` for a shape that has none.
    pub(super) fn type_token(&self, ty: &TypeToken) -> TokenStream {
        match type_token_key(ty) {
            Some(key) => {
                let id = type_token_ident(&key);
                self.needs
                    .borrow_mut()
                    .type_tokens
                    .entry(key)
                    .or_insert_with(|| ty.clone());
                quote!(#id.clone())
            }
            None => quote!(::core::compile_error!(
                "this type has no resolvable type token here (arrays, generics and \
                 `bind(T)` are not supported as a box/cast/`typeof`/`newarr` element)"
            )),
        }
    }

    /// The value type to `box` the local `name` with, or `None` when it is a
    /// reference or unknown (so no `box`).
    pub(super) fn box_type(&self, name: &Ident) -> Option<TypeToken> {
        self.scope.lookup(name).filter(boxes_as_value)
    }

    /// `#x.load(__e); box T` for a value-type local, or a plain load.
    pub(super) fn load_boxed(&self, x: &Ident) -> TokenStream {
        match self.box_type(x) {
            Some(t) => {
                let tok = self.type_token(&t);
                quote! { #x.load(__e); __e.box_(#tok); }
            }
            None => quote!(#x.load(__e);),
        }
    }

    /// The element type of the array local `arr`, if known.
    pub(super) fn element_type(&self, arr: &Ident) -> Option<TypeToken> {
        match self.scope.lookup(arr) {
            Some(TypeToken::Array(inner)) => Some(*inner),
            _ => None,
        }
    }

    /// The field token for a field access in statement `s` on the bound local
    /// `obj` (a `bind(T)`/`register(T)` param or `new` target in scope).
    pub(super) fn field_token(&self, s: &Stmt, obj: &Ident, field: &Ident) -> TokenStream {
        let owner = match self.scope.lookup(obj) {
            Some(TypeToken::Bind(t) | TypeToken::Register(t)) => Some(bound_type_name(&t)),
            Some(_) if *obj == this_ident() => self.this_type_name.clone(),
            Some(_) | None => None,
        };
        let Some(owner) = owner else {
            self.error(
                obj.span(),
                format!(
                    "field access `{obj}.{field}` requires `{obj}` to be a `bind(T)` local \
                     or the `this` of a `dotnet_class!` instance method"
                ),
            );
            return quote!(::core::unreachable!());
        };
        let mut needs = self.needs.borrow_mut();
        // A statement both reading and writing a field (`o.F = p.G;`) needs
        // two tokens.
        let id = self.stmt_id(s);
        let token = (0..)
            .map(|n: usize| match n {
                0 => format_ident!("__field_{}", id),
                n => format_ident!("__field_{}_{}", id, n),
            })
            .find(|token| needs.fields.iter().all(|f| f.token != *token))
            .expect("an unused field token name");
        needs.fields.push(FieldNeed {
            token: token.clone(),
            owner,
            field: field.clone(),
        });
        quote!(#token.clone())
    }

    /// The static field token for `Type::field`.
    pub(super) fn static_field_token(&self, type_name: &Ident, field: &Ident) -> TokenStream {
        let token = static_field_token_ident(type_name, field);
        let mut needs = self.needs.borrow_mut();
        if !needs.static_fields.iter().any(|(t, _, _)| *t == token) {
            needs
                .static_fields
                .push((token.clone(), type_name.clone(), field.clone()));
        }
        quote!(#token.clone())
    }

    pub(super) fn uses_type_of(&self) {
        self.needs.borrow_mut().type_of = true;
    }
}
