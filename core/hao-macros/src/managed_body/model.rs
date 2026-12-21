//! The parsed AST of a `managed_body!` invocation (no parsing or codegen logic).

use proc_macro2::TokenStream;
use syn::{Block, Expr, Ident, LitInt};

use crate::type_token::TypeToken;

#[derive(Clone)]
pub(crate) enum TypeKind {
    Class,
    ValueType,
    Array,
    /// `sig(expr)`: `expr` is already a `TypeSig`, used as is (e.g. a registry
    /// import, which decides `class`/`valuetype` and nesting itself).
    Sig,
}

pub(crate) struct TypeDecl {
    pub(crate) name: Ident,
    pub(crate) kind: TypeKind,
    pub(crate) expr: Expr,
}

pub(crate) struct MethodDecl {
    pub(crate) name: Ident,
    pub(crate) kind: Ident, // static / instance / virtual / ctor (CallKind variant)
    pub(crate) expr: Expr,
}

/// A registry dependency the macro imports itself (once), rather than the
/// caller importing and passing a token in. A type resolves through its
/// `RegistryImport` (a `TypeSig`: nested types scoped to their enclosing type,
/// value types `valuetype`), a method through its `MethodRegistry` enum's import
/// (a `ManagedMethod` with the registry's call kind). Both need a module in
/// scope, so an `import { .. }` forces the fallible path.
pub(crate) enum Import {
    /// `type Name [: valuetype] = <registry type>` — a type usable in signatures.
    /// An explicit `valuetype` forces a value-type reference.
    Type {
        name: Ident,
        value_type: bool,
        ty: Expr,
    },
    /// `[kind] name[<Args>] = <registry method>` — a callable method. `kind`
    /// (`static`/`instance`/`virtual`/`ctor`) is optional; when `None` the
    /// registry's call kind is used. `<Args>` instantiates a generic method
    /// (`IndexOf<i32> = ArrayMethod::IndexOf` imports `Array.IndexOf<int>`, a
    /// `MethodSpec`).
    Method {
        name: Ident,
        kind: Option<Ident>,
        wk: Expr,
        method_args: Vec<TypeToken>,
    },
    /// `class <TypePath> { [kind] <WellKnownMethod>, .. }` — imports the type and
    /// its methods. A `static` method (the default) is callable type-qualified as
    /// `<TypeName>.<Method>(..)`; a `virtual`/`instance` one binds a flat
    /// `<Method>` called on a receiver (`recv.<Method>(..)`). `type_name` / each
    /// method name are the path's last segment. (Paths, not `Expr`, so the
    /// trailing `{ .. }` isn't misread as a struct literal.)
    Group {
        type_name: Ident,
        ty: syn::Path,
        /// Type arguments for a generic-instance group
        /// (`class List<object> = List_1 { .. }`): empty for a plain group. When
        /// non-empty, `ty` is the *open* type and each method is imported
        /// instantiated (via the registry method's `import_instantiated`).
        type_args: Vec<TypeToken>,
        /// `(method name, optional explicit call kind, registry method path)`.
        /// The call *form* (type-qualified vs receiver) is decided at the call
        /// site; a `None` kind is the registry's.
        methods: Vec<(Ident, Option<Ident>, syn::Path)>,
    },
    /// `<Path>;` — a bare registry import (a type *or* a method), bound via
    /// `RegistryImport::import_into`; the concrete Rust type of `<Path>` picks the
    /// impl (type → a `TypeSig`, method → a `ManagedMethod`). `name` is the path's
    /// last segment.
    Bare { name: Ident, path: syn::Path },
}

pub(crate) struct Catch {
    pub(crate) binding: Ident,
    pub(crate) result_binding: Option<Ident>,
    pub(crate) body: Block,
}

/// A binop/compound/index operand: a local name, an integer literal, or a
/// floating-point literal.
#[derive(Clone)]
pub(crate) enum Operand {
    Local(Ident),
    Int(TokenStream),
    /// `const <expr>` — a Rust expression evaluated at macro-expansion time and
    /// pushed with `ldc.i4` (the same lowering as a `const` call argument /
    /// result source). Accepted where an operand may be a compile-time value: the
    /// RHS of a static-field write and the count of an `array(..)` allocation.
    Const(Expr),
    /// A float literal (`ldc.r8`). The stack's unified `F` type lets an `r8`
    /// literal mix with `r4`/`r8` locals in arithmetic, so a single variant
    /// suffices; a typed bare constant (`let x: f32 = …;`) narrows to `r4`.
    Float(TokenStream),
    /// The `null` literal (`ldnull`): a null reference, usable anywhere an
    /// operand source is (a bare `let x: object = null;`, `x = null;`, an arg).
    Null,
}

/// A binary operator. Its opcode depends on the operand type: `/`, `%`, `>>`
/// and the ordering comparisons use the unsigned (`.un`) forms for unsigned
/// operands, and `<=`/`>=` on floats compare unordered so a NaN operand makes
/// them false. `!=`, `<=` and `>=` have no single opcode; they negate the
/// opposite comparison (`ceq`/`cgt`/`clt`, then `ldc.i4.0; ceq`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

impl BinOp {
    /// Whether the result is a 0/1 `int32` comparing the operands, rather than
    /// a value of the operands' type.
    pub(crate) fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Gt | Self::Le | Self::Ge
        )
    }

    /// Whether the right operand is a shift count (an `int32`) rather than a
    /// value of the left operand's type.
    pub(crate) fn is_shift(self) -> bool {
        matches!(self, Self::Shl | Self::Shr)
    }
}

/// Comma-separated call arguments: a local, `const expr`, `str expr`, or a
/// by-reference local (`out x` / `ref x`).
pub(crate) enum Arg {
    Local(Ident),
    Const(Expr),
    Str(Expr),
    /// `out x` / `ref x` — the local `x` passed by reference (`ldloca`), for a
    /// `byref`/`out` parameter (e.g. a P/Invoke `out` argument).
    Ref(Ident),
    /// `null` — a null reference argument (`ldnull`).
    Null,
    /// `box x` — the value-type local `x` boxed to an object reference
    /// (`ldloc; box <x's type>`), for an `object` parameter. A reference-typed
    /// `x` is loaded as-is.
    Box(Ident),
    /// `typeof(T)` — the `System.Type` for `T` (`ldtoken T; call
    /// Type.GetTypeFromHandle`). Boxed to keep [`Arg`] small.
    Typeof(Box<TypeToken>),
    /// `boxed_params()` — an `object[]` of all the method's params, each boxed.
    BoxedParams,
}

pub(crate) enum Stmt {
    /// `<target> = <rhs>;` in all its spellings: a `let`, an assignment to a
    /// local / field / static field / array element, a discarded (`_ = ..`) or
    /// void call. The target decides where the value goes (and the type a
    /// literal right-hand side is loaded at); the right-hand side decides how
    /// the value is computed.
    Bind {
        target: Target,
        rhs: Rhs,
    },
    LetStr {
        dst: Ident,
        ty: TypeToken,
        s: Expr,
    },
    LetLen {
        dst: Ident,
        arr: Ident,
    },
    LetRaw {
        dst: Ident,
        ty: TypeToken,
        binding: Ident,
        body: Block,
    },
    LetArrayIndex {
        dst: Ident,
        ty: TypeToken,
        arr: Ident,
        idx: Operand,
    },
    /// `let a: [T] = array(n);` — allocate a single-dimension array of `T` with
    /// `n` elements (`newarr`). `n` is a local or an integer literal.
    LetArrayAlloc {
        dst: Ident,
        ty: TypeToken,
        n: Operand,
    },
    /// `let o: object = box x;` — the value-type local `x` boxed (`box <x's type>`).
    LetBox {
        dst: Ident,
        ty: TypeToken,
        src: Ident,
    },
    /// `let v: T = x as T;` (`unbox.any`) or `let v: T = x as! T;` (`castclass`).
    /// `target` is the explicit cast type; `unbox` picks the opcode.
    LetCast {
        dst: Ident,
        ty: TypeToken,
        src: Ident,
        target: TypeToken,
        unbox: bool,
    },
    /// `let t: Ty = typeof(T);` — materialize a `System.Type` (`ldtoken T; call
    /// Type.GetTypeFromHandle`).
    LetTypeof {
        dst: Ident,
        ty: TypeToken,
        target: TypeToken,
    },
    /// `let a: [object] = boxed_params();` — an `object[]` of all the method's
    /// params, each boxed (the reflection-invoke marshal array).
    LetBoxedParams {
        dst: Ident,
        ty: TypeToken,
    },
    /// `init_array(arr, Type::Field);` — fill the array `arr` from a static
    /// array-initializer data field (`ldtoken Type::Field; call
    /// RuntimeHelpers.InitializeArray`), the const/resource decrypt-stub shape.
    InitArray {
        arr: Operand,
        type_name: Ident,
        field: Ident,
    },
    LetConst {
        dst: Ident,
        ty: TypeToken,
        /// A bare numeric constant RHS (an [`Operand::Int`] or [`Operand::Float`],
        /// never a local); pushed with a load matching the declared type.
        v: Operand,
    },
    LetBinop {
        dst: Ident,
        ty: TypeToken,
        a: Operand,
        op: BinOp,
        b: Operand,
    },
    /// `let dst: ty = obj.Field;` — load a field of a `bind(T)` local.
    LetField {
        dst: Ident,
        ty: TypeToken,
        obj: Ident,
        field: Ident,
    },
    /// `let dst: ty = &obj.Field;` — the address of a field of a `bind(T)` local
    /// (`ldflda`), e.g. to pass a field by reference. Mirrors [`LetField`].
    LetFieldAddr {
        dst: Ident,
        ty: TypeToken,
        obj: Ident,
        field: Ident,
    },
    /// `let dst: ty = Type::Field;` — read a static field (`ldsfld`). `Type` is a
    /// `types`/`import`-bound type whose static field `Field` is resolved against
    /// the module in the preamble.
    LetStaticField {
        dst: Ident,
        ty: TypeToken,
        type_name: Ident,
        field: Ident,
    },
    /// `Type::Field = v;` — store into a static field (`stsfld`).
    StaticFieldStore {
        type_name: Ident,
        field: Ident,
        val: Operand,
    },
    /// `Type::Field = a <op> b;` — `stsfld` the result of a binary op.
    StaticFieldStoreBinop {
        type_name: Ident,
        field: Ident,
        a: Operand,
        op: BinOp,
        b: Operand,
    },
    /// `obj.Field = val;` — store into a field of a `bind(T)` local.
    FieldStore {
        obj: Ident,
        field: Ident,
        val: Operand,
    },
    /// `obj.Field = a <op> b;` — `stfld` the result of a binary op.
    FieldStoreBinop {
        obj: Ident,
        field: Ident,
        a: Operand,
        op: BinOp,
        b: Operand,
    },
    /// `let dst: bind(T) = new(<expr: T value>);` — `newobj` the .NET type
    /// and stfld each (constant) field from `expr.dotnet_object()`.
    Construct {
        dst: Ident,
        ty: TypeToken,
        value: Expr,
    },
    /// `result = <source>;` — store into the return slot, no exit.
    SetResult(ResultSource),
    /// `return <source>;` — store into the return slot, then exit.
    ReturnValue(ResultSource),
    Return,
    /// `continue;` — branch to the enclosing loop's continue target.
    Continue,
    /// `x = <local|int>;` — assign a bare operand to an existing local.
    Assign {
        x: Ident,
        src: Operand,
    },
    For {
        x: Ident,
        ty: TypeToken,
        arr: Ident,
        body: Vec<Stmt>,
    },
    Loop {
        body: Vec<Stmt>,
    },
    While {
        cond: Cond,
        body: Vec<Stmt>,
    },
    Switch {
        idx: Operand,
        cases: Vec<Vec<Stmt>>,
        default: Vec<Stmt>,
    },
    If {
        cond: Cond,
        then: Vec<Stmt>,
        els: Option<Vec<Stmt>>,
    },
    Raw {
        binding: Ident,
        result_binding: Option<Ident>,
        body: Block,
    },
    AssignArrayIndex {
        x: Ident,
        arr: Ident,
        idx: Operand,
    },
    AssignBinop {
        x: Ident,
        a: Operand,
        op: BinOp,
        b: Operand,
    },
    Compound {
        x: Ident,
        op: BinOp,
        b: Operand,
    },
    ArrayStore {
        arr: Ident,
        idx: Operand,
        val: Operand,
    },
}

/// Where a [`Stmt::Bind`] puts its value.
pub(crate) enum Target {
    /// `let dst: ty = ..;` — a fresh local, declared after the value is pushed
    /// (so the right-hand side still sees a shadowed outer `dst`). The type is
    /// boxed to keep [`Target`] small.
    Let { dst: Ident, ty: Box<TypeToken> },
    /// `x = ..;` — an existing local.
    Local(Ident),
    /// `_ = ..;` — the value is popped.
    Discard,
    /// `m(args);` / `recv.m(args);` — a call whose result (if any) is not
    /// consumed: nothing is stored or popped.
    Effect,
}

/// How a [`Stmt::Bind`] computes its value.
pub(crate) enum Rhs {
    /// `[recv.]m(args)` — a call; with a receiver it resolves as a grouped
    /// static, a grouped instance or a flat instance call (see `emit_recv_call`).
    Call {
        recv: Option<Ident>,
        m: Ident,
        args: Vec<Arg>,
    },
    /// `new <Type>(args)` — `newobj` via the `<Type>` group's constructor taking
    /// that many arguments (the member whose call kind is `Ctor`, as the catalog
    /// declares it).
    NewObj { type_name: Ident, args: Vec<Arg> },
}

/// The right-hand side of `result = <source>;` and `return <source>;`: what to
/// push and store into the return slot. Shared so both spell the same shapes.
pub(crate) enum ResultSource {
    /// `const <expr>` — a constant pushed with `ldc_i4`.
    Const(Expr),
    /// `null` — a null reference (`ldnull`).
    Null,
    /// a local, loaded.
    Local(Ident),
    /// `recv.m(args)` — an instance call.
    RecvCall {
        recv: Ident,
        m: Ident,
        args: Vec<Arg>,
    },
    /// `m(args)` — a static/direct call.
    Call { m: Ident, args: Vec<Arg> },
}

/// A composable boolean condition for `if`/`while`. A bare [`Cond::Leaf`] (or a
/// negated leaf) lowers exactly like the former single-condition form; `&&`/`||`
/// (and `!`/parentheses) build a tree lowered to a short-circuit branch chain.
pub(crate) enum Cond {
    /// A single comparison / call / truthy test.
    Leaf(IfCond),
    /// `!<cond>` — logical negation (swaps the branch sense when lowered).
    Not(Box<Cond>),
    /// `<a> && <b>` — short-circuit conjunction.
    And(Box<Cond>, Box<Cond>),
    /// `<a> || <b>` — short-circuit disjunction.
    Or(Box<Cond>, Box<Cond>),
}

pub(crate) enum IfCond {
    /// `a <op> b` — a comparison of two locals (`==`, `!=`, `<`, `>`, `<=`,
    /// `>=`); the opcodes come from the operands' types (see [`BinOp`]).
    Cmp {
        a: Ident,
        op: BinOp,
        b: Ident,
    },
    RecvCall {
        recv: Ident,
        m: Ident,
        args: Vec<Arg>,
    },
    Call {
        m: Ident,
        args: Vec<Arg>,
    },
    /// `x is T` — a type test (`isinst`): pushes `x` typed as `T` or `null`, which
    /// the enclosing `if`/`while` consumes with `brtrue`/`brfalse`. `ty` is boxed so
    /// the (small) [`Cond::Leaf`] variant stays compact.
    IsInst {
        x: Ident,
        ty: Box<TypeToken>,
    },
    Truthy(Ident),
}

/// An instance method's receiver: `this: <type>` (standalone) or
/// `this(<type>, <type full name>)` (injected by `dotnet_class!`).
pub(crate) struct ThisParam {
    pub(crate) ty: TypeToken,
    /// The full name of the receiver's .NET type, resolving `this.Field`; for a
    /// `bind(T)` receiver it comes from `T` instead.
    pub(crate) type_name: Option<Expr>,
}

pub(crate) struct ManagedBody {
    /// A `&mut Module` the body resolves bound types/fields against. `Some` makes
    /// the expansion fallible (`Result<MethodBody>`); `None` keeps today's
    /// infallible `MethodBody` and forbids `bind(T)` / field access.
    pub(crate) module: Option<Expr>,
    /// Well-known types/methods the macro imports once (requires `module`).
    pub(crate) imports: Vec<Import>,
    /// `(type, method)` pairs for type-qualified group calls injected by
    /// `dotnet_class!`'s class-level `import {}` (the method `ManagedMethod`s
    /// arrive pre-built via `imported(..)`; these names tell the body codegen to
    /// treat `Type.Method(..)` as the no-receiver group call).
    pub(crate) bridged_groups: Vec<(Ident, Ident)>,
    /// Pre-built `(name, &ManagedMethod expr)` bindings forwarded by
    /// `dotnet_class!` — the class resolved each import method once (with its
    /// derived/explicit kind) and shares it; the body just binds `let name = expr`.
    pub(crate) imported: Vec<(Ident, Expr)>,
    pub(crate) exception: Option<Expr>,
    pub(crate) types: Vec<TypeDecl>,
    pub(crate) methods: Vec<MethodDecl>,
    /// The receiver of an instance method, bound as the `this` local (from
    /// argument 0); the parameters then start at argument 1.
    pub(crate) this: Option<ThisParam>,
    pub(crate) params: Vec<(Ident, TypeToken)>,
    pub(crate) result: TypeToken,
    pub(crate) result_default: Option<LitInt>,
    pub(crate) body: Vec<Stmt>,
    pub(crate) catch: Option<Catch>,
}
