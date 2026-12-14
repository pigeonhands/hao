//! The anti-dump protection (managed IL + P/Invoke).
//!
//! Injects startup code into the module's static constructor (`<Module>::.cctor`,
//! created if absent) that scrubs this assembly's PE headers *in memory*: it
//! zeroes the PE signature and the Cor20 (CLI) metadata-directory entry, so a
//! process memory dump can no longer be reopened or rebuilt as a valid .NET
//! assembly by tools like dnSpy. The CLR has already parsed the headers at load
//! time, so the running process is unaffected (verified under Wine against
//! .NET 9: the process stays alive and reflection/GC keep working after the
//! scrub).
//!
//! # Platform
//!
//! The scrub runs only on Windows. This is not an arbitrary limit — the header
//! scrub is fundamentally a Windows-PE technique:
//!
//! - **Windows** maps PE images copy-on-write, so `VirtualProtect` can make a
//!   header page writable (a private copy) and the zeroing sticks in the image a
//!   dumper would read, while the live process keeps its parsed copy.
//! - **Linux** (CoreCLR) maps the assembly as a *read-only, file-backed shared*
//!   region (`r--s` in `/proc/self/maps`). `mprotect(PROT_WRITE)` on it fails
//!   with `EACCES` — you cannot gain write access to a `MAP_SHARED` mapping of a
//!   read-only file. And it would be pointless: the mapping is file-backed, so a
//!   memory dump just mirrors the on-disk file the attacker already has. (Both
//!   observed empirically on native .NET 9.)
//!
//! So the pass guards the scrub with an explicit runtime OS check
//! (`RuntimeInformation.IsOSPlatform(OSPlatform.Windows)`) and cleanly no-ops on
//! non-Windows — verified: an anti-dump-obfuscated assembly runs unharmed on
//! Linux with its headers intact.
//!
//! The whole helper type is declared with [`dotnet_class!`](hao::dotnet_class):
//! the two `kernel32` imports via its `extern fn … = pinvoke(..)` form (with
//! `VirtualProtect`'s `out` parameter as a byref `out <local>`), and the scrub as
//! a managed body that passes the `out` argument the same way.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::{
    MarshalMethod, OSPlatformMethod, RuntimeInformationMethod, SystemRuntimeInteropServicesType,
};
use hao::prelude::*;

/// `PAGE_READWRITE` memory protection.
const PAGE_READWRITE: i32 = 0x04;
/// One page — the PE/COFF/optional headers all live in the first page.
const HEADER_PAGE: i32 = 0x1000;

/// The anti-dump protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AntiDump {}

impl AntiDump {
    /// An anti-dump protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for AntiDump {
    fn name(&self) -> &str {
        "anti-dump"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let module_name = cx.module.name();
        // The OSPlatform value type for the guard's `plat` local. Imported here
        // (via its own assembly) rather than through the class-level `type` import,
        // which resolves against corlib.
        let os_platform = TypeSig::value_type(
            cx.module
                .import_well_known_type(SystemRuntimeInteropServicesType::OSPlatform)?,
        );
        // uint, for the `VirtualProtect` `out old` local (there is no `u4`
        // managed-body type keyword).
        let u4 = TypeSig::Primitive(PrimitiveType::U4);

        // One `dotnet_class!` declares the whole helper type: the two kernel32
        // P/Invokes (`extern fn ... = pinvoke(..)`) and the managed `Scrub` body.
        // Scrub reads e_lfanew, derives the Cor20 data-directory offset
        // (base + e_lfanew + 232 for PE32; PE32+ adds 16, chosen branchlessly via
        // `magic == 0x20B`), makes the header page writable, zeroes the PE
        // signature and the Cor20 dir RVA/size, then restores the protection — all
        // behind an explicit `RuntimeInformation.IsOSPlatform(OSPlatform.Windows)`
        // guard, so it is a clean no-op off Windows.
        let class = hao::dotnet_class! { &mut *cx.module =>
            static class "Hao".AntiDump {
                import {
                    static read_i32 = MarshalMethod::ReadInt32;
                    static write_i32 = MarshalMethod::WriteInt32;
                    static is_os_platform = RuntimeInformationMethod::IsOSPlatform;
                    static os_windows = OSPlatformMethod::GetWindows;
                }
                extern fn GetModuleHandleW(name: string) -> nint
                    = pinvoke("kernel32.dll", "GetModuleHandleW", no_mangle unicode winapi);
                extern fn VirtualProtect(addr: nint, size: u4, prot: u4, out old: u4) -> bool
                    = pinvoke("kernel32.dll", "VirtualProtect", winapi last_error);
                fn Scrub() -> () = managed {
                    methods {
                        get_module: static GetModuleHandleW,
                        virtual_protect: static VirtualProtect,
                    },
                    body {
                        let plat: { os_platform.clone() } = os_windows();
                        if is_os_platform(plat) {
                            let base: nint = get_module(str module_name);
                            let e_lfanew: i32 = read_i32(base, const 0x3C);
                            let magic_off: i32 = e_lfanew + 24;
                            let magic_raw: i32 = read_i32(base, magic_off);
                            let magic: i32 = magic_raw & 0xFFFF;
                            let is_plus: i32 = magic == 0x20B;
                            let dd_extra: i32 = is_plus * 16;
                            let cor_base: i32 = e_lfanew + 232;
                            let cor_off: i32 = cor_base + dd_extra;
                            let cor_off4: i32 = cor_off + 4;
                            let old: { u4.clone() } = 0;
                            let _ok0: bool = virtual_protect(base, const HEADER_PAGE, const PAGE_READWRITE, out old);
                            write_i32(base, e_lfanew, const 0);
                            write_i32(base, cor_off, const 0);
                            write_i32(base, cor_off4, const 0);
                            let _ok1: bool = virtual_protect(base, const HEADER_PAGE, old, out old);
                        }
                    },
                };
            }
        }?;

        // Run `AntiDump.Scrub()` at module load via the shared cctor helper.
        if let Some(scrub) = class
            .get()
            .methods
            .iter()
            .find(|m| m.get().name == "Scrub")
            .cloned()
        {
            super::inject_module_cctor_call(cx.module, scrub);
        }
        Ok(())
    }
}
