//! Well-known .NET assemblies ([`WellKnownModule`]) and the [`AssemblyName`]
//! trait that lets an assembly be named by a plain string, a `WellKnownModule`,
//! or either of those plus an explicit [`Version`] — mirroring how [`TypeName`]
//! unifies type-name arguments.
//!
//! [`TypeName`]: super::TypeName

use strum::{EnumString, IntoStaticStr};

use crate::dotnet::entries::{AssemblyRef, Version};

well_known_modules! {
    //  Variant                      => assembly name                   : token
    Mscorlib                       => "mscorlib"                      : Ecma,
    SystemPrivateCoreLib           => "System.Private.CoreLib"        : CoreLib,
    SystemRuntime                  => "System.Runtime"                : Microsoft,
    NetStandard                    => "netstandard"                   : NetStandard,
    SystemConsole                  => "System.Console"                : Microsoft,
    SystemSecurityCryptography     => "System.Security.Cryptography"   : Microsoft,
    SystemIoCompression            => "System.IO.Compression"          : Microsoft,
    SystemRuntimeExtensions        => "System.Runtime.Extensions"     : Microsoft,
    SystemCollections              => "System.Collections"            : Microsoft,
    SystemObjectModel              => "System.ObjectModel"            : Microsoft,
    SystemLinq                     => "System.Linq"                   : Microsoft,
    SystemLinqExpressions          => "System.Linq.Expressions"       : Microsoft,
    SystemRuntimeInteropServices   => "System.Runtime.InteropServices": Microsoft,
    SystemThreadingTasks           => "System.Threading.Tasks"        : Microsoft,
    SystemThreading                => "System.Threading"              : Microsoft,
    SystemComponentModelPrimitives => "System.ComponentModel.Primitives" : Microsoft,
    SystemXmlLinq                  => "System.Xml.XDocument"          : Microsoft,
    MicrosoftCSharp                => "Microsoft.CSharp"              : Microsoft,
    MicrosoftVisualBasic           => "Microsoft.VisualBasic.Core"    : Microsoft,
    SystemWindowsForms             => "System.Windows.Forms"          : Ecma,
    SystemThreadingThread          => "System.Threading.Thread"       : Microsoft,
    SystemThreadingThreadPool      => "System.Threading.ThreadPool"   : Microsoft,
    SystemThreadingTasksParallel   => "System.Threading.Tasks.Parallel" : Microsoft,
    SystemCollectionsNonGeneric    => "System.Collections.NonGeneric" : Microsoft,
    SystemDiagnosticsProcess       => "System.Diagnostics.Process"    : Microsoft,
    SystemDiagnosticsTraceSource   => "System.Diagnostics.TraceSource" : Microsoft,
    SystemDiagnosticsStackTrace    => "System.Diagnostics.StackTrace" : Microsoft,
    SystemTextEncodingExtensions   => "System.Text.Encoding.Extensions" : Microsoft,
    SystemReflectionEmitLightweight => "System.Reflection.Emit.Lightweight" : Microsoft,
    SystemReflectionEmitIlGeneration => "System.Reflection.Emit.ILGeneration" : Microsoft,
    // Facades older .NET (Core) and .NET Standard libraries reference: listed
    // so their type references are recognized as BCL types.
    SystemDiagnosticsDebug         => "System.Diagnostics.Debug"      : Microsoft,
    SystemReflection               => "System.Reflection"             : Microsoft,
    SystemIo                       => "System.IO"                     : Microsoft,
    SystemTextEncoding             => "System.Text.Encoding"          : Microsoft,
    SystemGlobalization            => "System.Globalization"          : Microsoft,
    SystemRuntimeCompilerServicesUnsafe => "System.Runtime.CompilerServices.Unsafe" : Microsoft,
    SystemMemory                   => "System.Memory"                 : NetStandard,
    SystemThreadingTasksExtensions => "System.Threading.Tasks.Extensions" : NetStandard,
    // .NET Framework assemblies (see `WellKnown::framework_module`).
    System                         => "System"                        : Ecma,
    SystemCore                     => "System.Core"                   : Ecma,
    SystemXmlLinqFramework         => "System.Xml.Linq"               : Ecma,
    MicrosoftVisualBasicFramework  => "Microsoft.VisualBasic"         : Microsoft,
}

/// An assembly reference, named by any of the forms below. The counterpart to
/// [`TypeName`](super::TypeName) for `add_assembly_ref`/`import`:
///
/// | form | name | version | public-key token |
/// |---|---|---|---|
/// | `&str` / `String` | the string | `0.0.0.0` | none |
/// | `(&str, Version)` | the string | given | none |
/// | `(&str, Version, &[u8])` | the string | given | given |
/// | [`WellKnownModule`] | its `assembly_name()` | `0.0.0.0` | its stable token |
/// | `(WellKnownModule, Version)` | its `assembly_name()` | given | its stable token |
/// | [`AssemblyRef`] | passed through unchanged | | |
///
/// ```
/// # use hao::dotnet::entries::well_known::{AssemblyName, WellKnownModule};
/// let r = WellKnownModule::SystemConsole.assembly_ref();
/// assert_eq!(r.name, "System.Console");
/// assert_eq!(r.public_key_or_token, vec![0xb0,0x3f,0x5f,0x7f,0x11,0xd5,0x0a,0x3a]);
/// ```
pub trait AssemblyName {
    /// The assembly reference this value names (name, version, public-key token).
    fn assembly_ref(&self) -> AssemblyRef;
}

fn named_ref(name: &str, version: Version, token: &[u8]) -> AssemblyRef {
    AssemblyRef {
        name: name.to_string(),
        version,
        public_key_or_token: token.to_vec(),
        ..Default::default()
    }
}

impl AssemblyName for &str {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(self, Version::default(), &[])
    }
}

impl AssemblyName for String {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(self, Version::default(), &[])
    }
}

impl AssemblyName for (&str, Version) {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(self.0, self.1, &[])
    }
}

impl AssemblyName for (&str, Version, &[u8]) {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(self.0, self.1, self.2)
    }
}

impl AssemblyName for WellKnownModule {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(
            self.assembly_name(),
            Version::default(),
            &self.public_key_token(),
        )
    }
}

impl AssemblyName for (WellKnownModule, Version) {
    fn assembly_ref(&self) -> AssemblyRef {
        named_ref(self.0.assembly_name(), self.1, &self.0.public_key_token())
    }
}

/// Another module's reference, copied: its custom attributes stay behind,
/// since they're rows of that module.
impl AssemblyName for &AssemblyRef {
    fn assembly_ref(&self) -> AssemblyRef {
        AssemblyRef {
            custom_attributes: Vec::new(),
            ..(*self).clone()
        }
    }
}

impl AssemblyName for AssemblyRef {
    fn assembly_ref(&self) -> AssemblyRef {
        (&self).assembly_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_known_modules_by_assembly_name() {
        assert_eq!(
            WellKnownModule::from_assembly_name("System.Console"),
            Some(WellKnownModule::SystemConsole)
        );
        assert_eq!(WellKnownModule::from_assembly_name("Game"), None);
    }

    #[test]
    fn well_known_module_metadata() {
        assert_eq!(
            WellKnownModule::SystemRuntime.assembly_name(),
            "System.Runtime"
        );
        assert_eq!(
            WellKnownModule::SystemRuntime.public_key_token(),
            [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a]
        );
        assert_eq!(WellKnownModule::Mscorlib.assembly_name(), "mscorlib");
        assert_eq!(
            WellKnownModule::Mscorlib.public_key_token(),
            [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89]
        );
    }

    #[test]
    fn public_key_tokens() {
        const MICROSOFT: [u8; 8] = [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a];
        const ECMA: [u8; 8] = [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89];
        const CORE_LIB: [u8; 8] = [0x7c, 0xec, 0x85, 0xd7, 0xbe, 0xa7, 0x79, 0x8e];
        const NET_STANDARD: [u8; 8] = [0xcc, 0x7b, 0x13, 0xff, 0xcd, 0x2d, 0xdd, 0x51];
        use WellKnownModule::*;
        for (module, token) in [
            (Mscorlib, ECMA),
            (SystemPrivateCoreLib, CORE_LIB),
            (SystemRuntime, MICROSOFT),
            (NetStandard, NET_STANDARD),
            (SystemConsole, MICROSOFT),
            (SystemSecurityCryptography, MICROSOFT),
            (SystemIoCompression, MICROSOFT),
            (SystemRuntimeExtensions, MICROSOFT),
            (SystemCollections, MICROSOFT),
            (SystemObjectModel, MICROSOFT),
            (SystemLinq, MICROSOFT),
            (SystemLinqExpressions, MICROSOFT),
            (SystemRuntimeInteropServices, MICROSOFT),
            (SystemThreadingTasks, MICROSOFT),
            (SystemThreading, MICROSOFT),
            (SystemComponentModelPrimitives, MICROSOFT),
            (SystemXmlLinq, MICROSOFT),
            (MicrosoftCSharp, MICROSOFT),
            (MicrosoftVisualBasic, MICROSOFT),
            (SystemWindowsForms, ECMA),
            (SystemThreadingThread, MICROSOFT),
            (SystemThreadingThreadPool, MICROSOFT),
            (SystemThreadingTasksParallel, MICROSOFT),
            (SystemCollectionsNonGeneric, MICROSOFT),
            (SystemDiagnosticsProcess, MICROSOFT),
            (SystemDiagnosticsTraceSource, MICROSOFT),
            (SystemDiagnosticsStackTrace, MICROSOFT),
            (SystemTextEncodingExtensions, MICROSOFT),
            (SystemDiagnosticsDebug, MICROSOFT),
            (SystemReflection, MICROSOFT),
            (SystemIo, MICROSOFT),
            (SystemTextEncoding, MICROSOFT),
            (SystemGlobalization, MICROSOFT),
            (SystemRuntimeCompilerServicesUnsafe, MICROSOFT),
            (SystemMemory, NET_STANDARD),
            (SystemThreadingTasksExtensions, NET_STANDARD),
            (System, ECMA),
            (SystemCore, ECMA),
            (SystemXmlLinqFramework, ECMA),
            (MicrosoftVisualBasicFramework, MICROSOFT),
        ] {
            assert_eq!(module.public_key_token(), token, "{module:?}");
        }
    }

    #[test]
    fn assembly_name_forms() {
        // bare name: default version, no token
        let r = "MyLib".assembly_ref();
        assert_eq!(r.name, "MyLib");
        assert_eq!(r.version, Version::default());
        assert!(r.public_key_or_token.is_empty());

        // well-known: stable token, default version
        let r = WellKnownModule::SystemConsole.assembly_ref();
        assert_eq!(r.name, "System.Console");
        assert_eq!(r.public_key_or_token.len(), 8);

        // well-known + explicit version
        let v = Version {
            major: 8,
            ..Default::default()
        };
        let r = (WellKnownModule::SystemRuntime, v).assembly_ref();
        assert_eq!(r.version.major, 8);
        assert_eq!(r.public_key_or_token.len(), 8);
    }
}
