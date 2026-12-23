use pewter::pe::sections::cor20::{Cor20Flags, ImageCor20Header};

use super::Module;
use crate::dotnet::{
    entries::{
        well_known::{SystemType, WellKnown},
        *,
    },
    md::streams::tables_stream::{AssemblyFlags, TypeAttributes},
};

/// What kind of image [`Module::new`] creates, which sets its file extension
/// and PE subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum ModuleKind {
    /// A class library (`.dll`).
    #[default]
    Dll,
    /// A console application (`.exe`); set [`Module::entry_point`] to its `Main`.
    Console,
    /// A GUI application (`.exe`) that opens no console window.
    Windows,
}

impl ModuleKind {
    /// The file extension, without the dot: `dll` or `exe`.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Dll => "dll",
            Self::Console | Self::Windows => "exe",
        }
    }

    /// The kind a PE image is: a DLL by its `FILE_DLL` characteristic,
    /// otherwise an executable whose subsystem says console or GUI.
    pub(crate) fn of_image(pe: &crate::io::PEFile) -> Self {
        use pewter::pe::{coff::ImageFileCharacteristics, optional_header::ImageSubsystem};
        if pe
            .coff_header
            .characteristics
            .contains(ImageFileCharacteristics::FILE_DLL)
        {
            return Self::Dll;
        }
        match pe
            .optional_header
            .as_ref()
            .map(|h| h.windows_specific_fields.subsystem())
        {
            Some(ImageSubsystem::WindowsGui) => Self::Windows,
            _ => Self::Console,
        }
    }
}

/// The core library new modules reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum TargetRuntime {
    /// .NET (Core) 5+, referencing `System.Runtime` with the given major version.
    NetCore(u16),
    /// .NET Framework 4.x and Mono (including Unity), referencing `mscorlib`.
    NetFramework,
    /// .NET (Core) referencing the implementation assembly `System.Private.CoreLib`,
    /// where every core type lives. Only suitable for code that runs on the
    /// runtime it is generated for, as the reference ties it to that version.
    NetCoreImplementation(u16),
}

impl TargetRuntime {
    fn corlib(self) -> AssemblyRef {
        let (name, version, token) = match self {
            Self::NetCore(major) => (
                "System.Runtime",
                Version {
                    major,
                    ..Default::default()
                },
                [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a],
            ),
            Self::NetCoreImplementation(major) => (
                "System.Private.CoreLib",
                Version {
                    major,
                    ..Default::default()
                },
                [0x7c, 0xec, 0x85, 0xd7, 0xbe, 0xa7, 0x79, 0x8e],
            ),
            Self::NetFramework => (
                "mscorlib",
                Version {
                    major: 4,
                    ..Default::default()
                },
                [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89],
            ),
        };
        AssemblyRef {
            name: name.into(),
            version,
            public_key_or_token: token.to_vec(),
            ..Default::default()
        }
    }

    /// Microsoft's public key token (`b03f5f7f11d50a3a`), which the .NET
    /// (Core) reference assemblies other than the core library use. On .NET
    /// Framework it depends on the assembly (`System` and `System.Core` use the
    /// ECMA key, `b77a5c561934e089`), so reference those through
    /// [`WellKnownModule`](crate::dotnet::entries::WellKnownModule), which
    /// carries each assembly's own token.
    pub fn framework_token(self) -> [u8; 8] {
        [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a]
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn new_mvid(_name: &str) -> uuid::Uuid {
    uuid::Uuid::new_v4()
}

/// Browser wasm has no randomness, so derive the id from the name (FNV-1a).
/// Set `module.module.get_mut().mvid` if it has to be unique.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn new_mvid(name: &str) -> uuid::Uuid {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for byte in name.bytes() {
        hash ^= byte as u128;
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013B);
    }
    uuid::Builder::from_random_bytes(hash.to_le_bytes()).into_uuid()
}

impl Module {
    /// A new, empty assembly. `name` is the assembly name without an extension.
    ///
    /// ```
    /// use hao::{Module, dotnet::module::{ModuleKind, TargetRuntime}};
    ///
    /// let module = Module::new("Generated", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// assert_eq!(module.name(), "Generated.dll");
    /// ```
    pub fn new(name: &str, kind: ModuleKind, runtime: TargetRuntime) -> Self {
        let extension = kind.extension();
        let global_type = TypeDef {
            flags: TypeAttributes::empty(),
            name: "<Module>".into(),
            ..Default::default()
        };
        let mut module = Self::default();
        module.module = Entry::new(ModuleDef {
            name: format!("{}.{}", name, extension),
            mvid: new_mvid(name),
            ..Default::default()
        });
        module.assembly = Some(Entry::new(Assembly {
            hash_alg_id: 0x8004,
            version: Version {
                major: 1,
                ..Default::default()
            },
            flags: AssemblyFlags::empty(),
            name: name.into(),
            ..Default::default()
        }));
        module.types = vec![Entry::new(global_type)];
        module.assembly_refs = vec![Entry::new(runtime.corlib())];
        module.runtime_version = "v4.0.30319".into();
        module.kind = kind;
        module.cor20 = ImageCor20Header {
            major_rt_version: 2,
            minor_rt_version: 5,
            flags: Cor20Flags::IL_ONLY,
            ..Default::default()
        };
        module
    }

    /// The reference to the core library (`System.Runtime`, `mscorlib`, ...).
    pub fn corlib(&self) -> Option<Entry<AssemblyRef>> {
        self.assembly_refs
            .iter()
            .find(|a| a.get().is_corlib())
            .cloned()
    }

    /// The [`TargetRuntime`] this module's corlib reference implies — the inverse
    /// of what [`Module::new`] stamps. `None` if
    /// the module has no recognizable corlib reference.
    pub fn target_runtime(&self) -> Option<TargetRuntime> {
        let corlib = self.corlib()?;
        let corlib = corlib.get();
        let major = corlib.version.major;
        Some(match corlib.name.as_str() {
            "System.Private.CoreLib" => TargetRuntime::NetCoreImplementation(major),
            "mscorlib" => TargetRuntime::NetFramework,
            // `System.Runtime` and any other facade corlib ⇒ reference-style Core.
            _ => TargetRuntime::NetCore(major),
        })
    }

    /// A type from the core library, e.g. `SystemType::Object` or `"System.Object"`.
    pub fn corlib_type(&mut self, ty: impl TypeName) -> crate::error::Result<TypeDefOrRef> {
        let (namespace, name) = ty.type_name();
        self.corlib_type_named(&namespace, &name)
    }

    /// Non-generic core of [`Module::corlib_type`], shared by the corlib helpers.
    fn corlib_type_named(
        &mut self,
        namespace: &str,
        name: &str,
    ) -> crate::error::Result<TypeDefOrRef> {
        let corlib = self.corlib().ok_or(crate::error::HaoError::BadImageFormat(
            "module has no core library reference",
        ))?;
        let asm_name = corlib.get().name.clone();
        self.import_type_from_named(&asm_name, namespace, name)
    }

    /// A method of a core library type, e.g. `SystemType::Math` / `"System.Math"` `::Max`.
    pub fn import_corlib_method(
        &mut self,
        ty: impl TypeName,
        name: &str,
        signature: crate::dotnet::signature::MethodSig,
    ) -> crate::error::Result<crate::dotnet::il::MemberToken> {
        let (namespace, type_name) = ty.type_name();
        let ty = self.corlib_type_named(&namespace, &type_name)?;
        self.import_method_on(&ty, name, signature)
    }

    /// The parameterless constructor of a core library attribute, for
    /// [`Method::with_attribute`](crate::dotnet::entries::Method::with_attribute), e.g.
    /// `SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute`.
    pub fn corlib_attribute(
        &mut self,
        ty: impl TypeName,
    ) -> crate::error::Result<crate::dotnet::entries::CustomAttributeCtor> {
        let (namespace, name) = ty.type_name();
        self.corlib_attribute_named(&namespace, &name)
    }

    /// Non-generic core of [`Module::corlib_attribute`].
    fn corlib_attribute_named(
        &mut self,
        namespace: &str,
        name: &str,
    ) -> crate::error::Result<crate::dotnet::entries::CustomAttributeCtor> {
        use crate::dotnet::signature::{MethodSig, TypeSig};
        let ty = self.corlib_type_named(namespace, name)?;
        let ctor =
            self.import_method_on(&ty, ".ctor", MethodSig::new_instance(TypeSig::VOID, vec![]))?;
        ctor.try_into().map_err(|_| {
            crate::error::HaoError::BadImageFormat("attribute constructor is not a method")
        })
    }

    /// Imports a [`WellKnown`] type, resolving its assembly for this module's
    /// runtime (see [`import_type_in`](Self::import_type_in)) and adding the reference automatically
    /// — so no assembly name is needed, e.g.
    /// `import_well_known_type(WellKnown::System(SystemType::Uri))`.
    pub fn import_well_known_type(
        &mut self,
        ty: impl Into<WellKnown>,
    ) -> crate::error::Result<TypeDefOrRef> {
        self.import_type_or_corlib(ty.into())
    }

    /// Adds a new top level type. Its `declaring_type` is cleared, as a top
    /// level type has none, and the fields, methods and nested types it lists
    /// get it as their declaring type.
    ///
    /// To add a copy of an existing type, pass its
    /// [`deep_clone`](TypeDef::deep_clone): a plain clone shares its member
    /// entries with the original, and a member listed by two types can't be
    /// written.
    pub fn add_type(&mut self, mut ty: TypeDef) -> Entry<TypeDef> {
        ty.declaring_type = WeakEntry::new();
        let ty = Entry::new(ty);
        ty.adopt_members();
        self.types.push(ty.clone());
        ty
    }

    /// Adds (or reuses) a reference to a native library or sibling module by
    /// name — e.g. `kernel32.dll` for a P/Invoke, used as the
    /// [`ImplMap`](crate::dotnet::entries::ImplMap) scope of a
    /// [`Method::new_pinvoke`](crate::dotnet::entries::Method::new_pinvoke).
    /// Deduplicated by name, so repeated calls return the same row.
    pub fn add_module_ref(&mut self, name: impl Into<String>) -> Entry<ModuleRef> {
        let name = name.into();
        if let Some(existing) = self.module_refs.iter().find(|m| m.get().name == name) {
            return existing.clone();
        }
        let entry = Entry::new(ModuleRef {
            name,
            custom_attributes: Vec::new(),
        });
        self.module_refs.push(entry.clone());
        entry
    }

    /// Adds a `public static class`.
    pub fn add_static_class(
        &mut self,
        namespace: &str,
        name: &str,
    ) -> crate::error::Result<Entry<TypeDef>> {
        let object = self.corlib_type(SystemType::Object)?;
        Ok(self.add_type(TypeDef::new_static_class(namespace, name, object)))
    }

    /// Adds a `public sealed` delegate type whose `Invoke` has signature `invoke`.
    ///
    /// Resolves `System.MulticastDelegate` as the base and builds the type with
    /// [`TypeDef::new_delegate`] — a runtime-implemented `.ctor(object, native int)`
    /// and `virtual newslot Invoke(<invoke>)` — then wires each method's
    /// declaring-type back-reference to the added type.
    pub fn add_delegate(
        &mut self,
        namespace: &str,
        name: &str,
        invoke: crate::dotnet::signature::MethodSig,
    ) -> crate::error::Result<Entry<TypeDef>> {
        let multicast_delegate = self.corlib_type(SystemType::MulticastDelegate)?;
        Ok(self.add_type(TypeDef::new_delegate(
            namespace,
            name,
            multicast_delegate,
            invoke,
        )))
    }

    /// Renames the assembly, e.g. to load an edited copy next to the original.
    /// The module file keeps its extension (`.exe` for an executable).
    pub fn set_assembly_name(&mut self, name: &str) {
        if let Some(assembly) = &self.assembly {
            assembly.get_mut().name = name.to_string();
        }
        let extension = self
            .name()
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_string())
            .unwrap_or_else(|| self.kind.extension().to_string());
        self.module.get_mut().name = format!("{name}.{extension}");
    }
}
