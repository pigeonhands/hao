#![allow(dead_code)]

//! A module to build test methods on BCL value structs (`decimal`,
//! `DateTime`, `TimeSpan`) in, and their runs.

use hao::dotnet::il::{Emitter, Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{SystemType, WellKnownField, WellKnownMethod};
use hao::prelude::*;
use hao_vm::{
    BclValue, DefaultIntrinsics, EnvProvider, Host, Run, StaticStore, Value, VmError, VmOptions,
    VmReport,
};

pub struct Fixture {
    pub module: Module,
    holder: Entry<TypeDef>,
}

impl Fixture {
    pub fn new() -> Self {
        let mut module = Module::new("Time", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Time", "Holder").unwrap();
        Fixture { module, holder }
    }

    /// The signature type of a BCL struct (`DateTime`, `TimeSpan`).
    pub fn ty(&mut self, ty: SystemType) -> TypeSig {
        TypeSig::ValueType(self.module.corlib_type(ty).unwrap())
    }

    /// The type token of a BCL type, for `box`/`initobj`.
    pub fn token_of(&mut self, ty: SystemType) -> TypeDefOrRef {
        self.module.corlib_type(ty).unwrap()
    }

    /// A catalog method as a call token.
    pub fn method(&mut self, method: impl Into<WellKnownMethod>) -> MemberToken {
        self.module.import_well_known_method(method.into()).unwrap()
    }

    /// A catalog field as a token.
    pub fn field(&mut self, field: WellKnownField) -> MemberToken {
        self.module.import_well_known_field(field).unwrap()
    }

    /// `static <ret> Entry(<params>) { <body> }`.
    pub fn method_of(
        &mut self,
        ret: TypeSig,
        params: Vec<TypeSig>,
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Entry<Method> {
        let mut emit = Emitter::new();
        body(self, &mut emit);
        self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, params))
                .with_body(emit.finish()),
        )
    }

    /// Runs `static <ret> Entry() { <body> }`.
    pub fn run(
        &mut self,
        ret: TypeSig,
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Result<Value, VmError> {
        let method = self.method_of(ret, vec![], body);
        Run::method(&method)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained()
    }

    /// Runs `Entry` with `env` as the environment.
    pub fn run_in(
        &mut self,
        env: &dyn EnvProvider,
        ret: TypeSig,
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> Result<Value, VmError> {
        let method = self.method_of(ret, vec![], body);
        let intrinsics = DefaultIntrinsics::default().with_env(env);
        let opts = VmOptions {
            host: Host {
                intrinsics: &intrinsics,
                ..Host::default()
            },
            ..VmOptions::default()
        };
        Run::method(&method)
            .statics(&mut StaticStore::new())
            .options(opts)
            .explained()
    }

    /// Runs `Entry(args)`, reporting.
    pub fn run_reported(
        &mut self,
        ret: TypeSig,
        params: Vec<TypeSig>,
        args: &[Value],
        body: impl FnOnce(&mut Self, &mut Emitter),
    ) -> (Option<Value>, VmReport) {
        let method = self.method_of(ret, params, body);
        Run::method(&method)
            .args(args)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .reported()
            .unwrap()
    }
}

/// `ldc.r8 value`.
pub fn ldc_r8(emit: &mut Emitter, value: f64) {
    emit.emit(Instruction::new(OpCode::Ldc_R8, Operand::Float64(value)));
}

/// A `DateTime` result's stored ticks and kind.
pub fn date_data(value: Result<Value, VmError>) -> u64 {
    match value {
        Ok(Value::Bcl(BclValue::DateTime(data))) => data,
        other => panic!("not a DateTime: {other:?}"),
    }
}

/// A `TimeSpan` result's ticks.
pub fn span_ticks(value: Result<Value, VmError>) -> i64 {
    match value {
        Ok(Value::Bcl(BclValue::TimeSpan(ticks))) => ticks,
        other => panic!("not a TimeSpan: {other:?}"),
    }
}

/// The type of the exception a run left uncaught.
pub fn thrown(value: Result<Value, VmError>) -> String {
    match value {
        Err(VmError::Threw {
            description: exception,
            ..
        }) => exception.split(':').next().unwrap_or_default().to_owned(),
        other => panic!("no exception: {other:?}"),
    }
}
