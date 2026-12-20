//! What a VM run inside the deobfuscator may see of the module it runs in:
//! its embedded resources, and the assembly they are read through.
//!
//! A decrypter commonly reads its key as
//! `Assembly.GetExecutingAssembly().GetManifestResourceStream(name)`. Both
//! calls answer from the module itself, not from the machine, so a strict
//! (pure) run may make them: [`ModuleIntrinsics`] models the executing
//! assembly as a handle that only resource reads use, and
//! [`ModuleResources`] serves the module's embedded resources.

use hao::dotnet::entries::ResourceData;
use hao::prelude::well_known::{AssemblyMethod, WellKnownField, WellKnownMethod};
use hao::Module;
use hao_vm::{
    DefaultIntrinsics, Intrinsic, IntrinsicCall, Intrinsics, Native, NativeObject,
    ResourceProvider, Value,
};

/// A [`ResourceProvider`] backed by the module's embedded manifest resources.
pub struct ModuleResources<'a> {
    module: &'a Module,
}

impl<'a> ModuleResources<'a> {
    /// The resources of `module`.
    pub fn new(module: &'a Module) -> Self {
        Self { module }
    }
}

impl ResourceProvider for ModuleResources<'_> {
    fn resource(&self, name: &str) -> Option<Vec<u8>> {
        self.module.resources.iter().find_map(|res| {
            let res = res.get();
            match &res.data {
                ResourceData::Embedded(bytes) if res.name == name => Some(bytes.clone()),
                _ => None,
            }
        })
    }
}

/// The assembly being deobfuscated, as `Assembly.GetExecutingAssembly()`
/// returns it: a handle whose only modeled use is reading its resources.
#[derive(Debug)]
struct ExecutingAssembly;

impl NativeObject for ExecutingAssembly {
    fn type_name(&self) -> &'static str {
        "Assembly"
    }
}

/// The [`DefaultIntrinsics`] with the module's resources, plus
/// `Assembly.GetExecutingAssembly()`, which names the module itself.
pub struct ModuleIntrinsics<'a> {
    inner: DefaultIntrinsics<'a>,
}

impl<'a> ModuleIntrinsics<'a> {
    /// Intrinsics that read resources from `resources`.
    pub fn new(resources: &'a dyn ResourceProvider) -> Self {
        Self {
            inner: DefaultIntrinsics::default().with_resources(resources),
        }
    }
}

impl Intrinsics for ModuleIntrinsics<'_> {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::Assembly(AssemblyMethod::GetExecutingAssembly) => {
                Intrinsic::Value(Value::Native(Native::new(ExecutingAssembly)))
            }
            other => self.inner.call(other, call),
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        self.inner.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        self.inner.static_field(field)
    }
}
