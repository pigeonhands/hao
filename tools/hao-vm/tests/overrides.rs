//! Modeled BCL methods that call an in-module class's overrides of
//! `Equals`, `GetHashCode` and `ToString`, in the order .NET calls them.
//!
//! ```csharp
//! class Key {
//!     public int Id; public string Name;
//!     public Key(int id, string name) { Id = id; Name = name; }
//!     public override int GetHashCode() { Log = Log * 10 + 1; return Id; }
//!     public override bool Equals(object o) { Log = Log * 10 + 2; return o is Key k && k.Id == Id; }
//!     public override string ToString() { Log = Log * 10 + Id + 4; return Name; }
//! }
//! ```

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    DictionaryTMethod, HashSetTMethod, ListTMethod, StringMethod, SystemType, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmOptions};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    log: Entry<Field>,
    key: TypeSig,
    key_ctor: Entry<Method>,
}

/// `log = log * 10 + <the value on the stack>;`
fn append_top(e: &mut Emitter, log: &Entry<Field>) {
    let digit = e.declare_local(TypeSig::INT32);
    e.stloc(digit)
        .ldsfld(log.clone())
        .ldc_i4(10)
        .op(OpCode::Mul)
        .ldloc(digit)
        .op(OpCode::Add)
        .stsfld(log.clone());
}

fn fixture() -> Fixture {
    let mut module = Module::new("Overrides", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Overrides", "Holder").unwrap();
    let log = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Log",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Overrides",
        "Key",
        Some(object),
    ));
    let key = TypeSig::Class(TypeDefOrRef::TypeDef(ty.clone()));
    let public = FieldFlags::Public;
    let id = ty.add_field(Field::new(public, "Id", FieldSig { ty: TypeSig::INT32 }));
    let name = ty.add_field(Field::new(
        public,
        "Name",
        FieldSig {
            ty: TypeSig::STRING,
        },
    ));
    let key_ctor = {
        let (id, name) = (id.clone(), name.clone());
        ty.add_method(
            Method::new(
                MethodFlags::Public
                    | MethodFlags::HideBySig
                    | MethodFlags::SpecialName
                    | MethodFlags::RTSpecialName,
                ".ctor",
                MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32, TypeSig::STRING]),
            )
            .with_body(Emitter::build(move |e| {
                e.ldarg(0).ldarg(1).stfld(id);
                e.ldarg(0).ldarg(2).stfld(name);
                e.ret();
            })),
        )
    };
    let virtual_method = |name: &str, ret: TypeSig, params: Vec<TypeSig>, body: MethodBody| {
        ty.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::HideBySig | MethodFlags::Virtual,
                name,
                MethodSig::new_instance(ret, params),
            )
            .with_body(body),
        );
    };
    let (log_, id_) = (log.clone(), id.clone());
    virtual_method(
        "GetHashCode",
        TypeSig::INT32,
        vec![],
        Emitter::build(move |e| {
            e.ldc_i4(1);
            append_top(e, &log_);
            e.ldarg(0).ldfld(id_).ret();
        }),
    );
    let (log_, id_, ty_) = (log.clone(), id.clone(), ty.clone());
    virtual_method(
        "Equals",
        TypeSig::BOOL,
        vec![TypeSig::OBJECT],
        Emitter::build(move |e| {
            e.ldc_i4(2);
            append_top(e, &log_);
            let not_key = e.label();
            e.ldarg(1).isinst(ty_).op(OpCode::Dup);
            e.branch(OpCode::Brfalse, not_key);
            e.ldfld(id_.clone())
                .ldarg(0)
                .ldfld(id_)
                .op(OpCode::Ceq)
                .ret();
            e.mark(not_key);
            e.op(OpCode::Pop).ldc_i4(0).ret();
        }),
    );
    let (log_, id_) = (log.clone(), id.clone());
    virtual_method(
        "ToString",
        TypeSig::STRING,
        vec![],
        Emitter::build(move |e| {
            e.ldarg(0).ldfld(id_).ldc_i4(4).op(OpCode::Add);
            append_top(e, &log_);
            e.ldarg(0).ldfld(name).ret();
        }),
    );
    Fixture {
        module,
        holder,
        log,
        key,
        key_ctor,
    }
}

impl Fixture {
    fn generic(
        &mut self,
        method: impl Into<WellKnownMethod>,
        type_args: &[TypeSig],
    ) -> MemberToken {
        self.module
            .import_well_known_method_generic(method.into(), type_args, &[])
            .unwrap()
    }

    /// Pushes `new Key(id, name)`.
    fn new_key(&self, e: &mut Emitter, id: i32, name: &str) {
        e.ldc_i4(id).ldstr(name).newobj(self.key_ctor.clone());
    }

    /// Runs `static <ret> Entry() { Log = 0; <body> }`: its result and `Log`.
    fn run(&self, ret: TypeSig, body: impl FnOnce(&mut Emitter)) -> (Option<Value>, Value) {
        let mut emit = Emitter::new();
        emit.ldc_i4(0).stsfld(self.log.clone());
        body(&mut emit);
        let entry = self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(emit.finish()),
        );
        let mut statics = StaticStore::new();
        let value = Run::method(&entry)
            .statics(&mut statics)
            .options(VmOptions::default())
            .value();
        (value, statics.get(&self.log))
    }
}

/// `d.Add(new Key(1), 10); d.Add(new Key(2), 20); return d[new Key(1)];`
/// asks each key's hash once, and `Equals` only of the stored key with the
/// same hash: `1 1 1 2`.
#[test]
fn a_dictionary_key_compares_by_its_own_equals_and_hash() {
    let mut f = fixture();
    let args = [f.key.clone(), TypeSig::INT32];
    let new = f.generic(DictionaryTMethod::New, &args);
    let add = f.generic(DictionaryTMethod::Add, &args);
    let get = f.generic(DictionaryTMethod::GetItem, &args);
    let (value, log) = f.run(TypeSig::INT32, |e| {
        let dictionary = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(dictionary);
        for (id, value) in [(1, 10), (2, 20)] {
            e.ldloc(dictionary);
            f.new_key(e, id, "stored");
            e.ldc_i4(value).callvirt(add.clone());
        }
        e.ldloc(dictionary);
        f.new_key(e, 1, "probe");
        e.callvirt(get).ret();
    });
    assert_eq!(value, Some(Value::I32(10)));
    assert_eq!(log, Value::I32(1112));
}

/// Adding an equal key to a `HashSet` again answers `false`.
#[test]
fn a_set_holds_one_of_equal_elements() {
    let mut f = fixture();
    let args = [f.key.clone()];
    let new = f.generic(HashSetTMethod::New, &args);
    let add = f.generic(HashSetTMethod::Add, &args);
    let (value, log) = f.run(TypeSig::BOOL, |e| {
        let set = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(set);
        e.ldloc(set);
        f.new_key(e, 3, "first");
        e.callvirt(add.clone()).op(OpCode::Pop);
        e.ldloc(set);
        f.new_key(e, 3, "again");
        e.callvirt(add).ret();
    });
    assert_eq!(value, Some(Value::I32(0)));
    assert_eq!(log, Value::I32(112));
}

/// `List.IndexOf` asks each stored element's `Equals` in turn.
#[test]
fn a_list_finds_an_equal_element() {
    let mut f = fixture();
    let args = [f.key.clone()];
    let new = f.generic(ListTMethod::New, &args);
    let add = f.generic(ListTMethod::Add, &args);
    let index_of = f.generic(ListTMethod::IndexOf, &args);
    let (value, log) = f.run(TypeSig::INT32, |e| {
        e.newobj(new);
        for id in [1, 2] {
            e.op(OpCode::Dup);
            f.new_key(e, id, "stored");
            e.callvirt(add.clone());
        }
        f.new_key(e, 2, "probe");
        e.callvirt(index_of).ret();
    });
    assert_eq!(value, Some(Value::I32(1)));
    assert_eq!(log, Value::I32(22));
}

/// `string.Concat((object)a, b)` renders left to right; `string.Format`
/// in the order its placeholders name the arguments.
#[test]
fn text_renders_through_a_to_string_override() {
    let mut f = fixture();
    for (method, format, expected, expected_log) in [
        (StringMethod::ConcatObj2, None, "ab", 56),
        (StringMethod::FormatObj2, Some("{1}-{0}"), "b-a", 65),
    ] {
        let concat = f.module.import_well_known_method(method).unwrap();
        let (value, log) = f.run(TypeSig::STRING, |e| {
            if let Some(format) = format {
                e.ldstr(format);
            }
            f.new_key(e, 1, "a");
            f.new_key(e, 2, "b");
            e.call(concat).ret();
        });
        assert_eq!(value, Some(Value::Str(expected.into())), "{method:?}");
        assert_eq!(log, Value::I32(expected_log), "{method:?}");
    }
}
