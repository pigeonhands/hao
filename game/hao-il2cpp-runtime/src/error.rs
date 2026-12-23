use thiserror::Error;

/// A result whose error is [`Error`](enum@Error).
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Error, Debug)]
/// What went wrong loading the game binary, finding things in it, or calling
/// and hooking its methods.
#[non_exhaustive]
pub enum Error {
    /// The game binary couldn't be opened, or isn't loaded in this process.
    #[error("could not load the game binary: {0}")]
    Load(native::Error),
    /// An `il2cpp_*` function this crate needs isn't exported by the game
    /// binary, e.g. the binary isn't an Il2Cpp `GameAssembly`.
    #[error("the game binary does not export {0}: {1}")]
    MissingExport(&'static str, native::Error),
    /// The game binary is for another platform, e.g. a Windows build running
    /// under Wine/Proton seen from a Linux mod.
    #[error("{0}")]
    UnsupportedBinary(String),
    /// A hook's or call's Rust types don't match the method's real signature.
    #[error("signature mismatch, {0}")]
    Signature(String),
    /// A value isn't of the type of the field it is written to, or the field
    /// can't be used that way: an instance field without an object, or a
    /// constant written to.
    #[error("wrong value, {0}")]
    Value(String),
    /// A managed type has no C layout this crate can work out: a
    /// `TypedReference`, value types nested too deep, or a class asked for
    /// a value's layout that is not a value type. Holds the type's name.
    #[error("no native layout for {0}")]
    NoNativeLayout(String),
    /// `il2cpp_init` returned failure in [`Il2Cpp::init_standalone`](crate::Il2Cpp::init_standalone).
    #[error("il2cpp_init failed")]
    Init,
    /// The game binary is loaded, but the game has yet to start the runtime
    /// in it; from [`Il2Cpp::started`](crate::Il2Cpp::started).
    #[error("the game has not started its Il2Cpp runtime yet")]
    NotStarted,
    /// An assembly, class, method, field or object wasn't found, or couldn't be allocated.
    #[error("could not find {0}")]
    NotFound(String),
    /// A name passed to the runtime contains a nul byte, so it can't be a C string.
    #[error("{0} contains a nul byte")]
    Nul(String),
    /// Installing or removing a hook failed.
    #[error("hooking failed: {0:?}")]
    Hook(hooking::error::HookingError),
    /// The operation isn't available on this platform, e.g. a System V-only
    /// hook trampoline on Windows x64.
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    /// The called method threw a managed exception; holds its `ToString()`.
    #[error("{0}")]
    Exception(String),
    /// Work handed to the main thread wasn't run; holds the reason.
    #[error("main-thread dispatch: {0}")]
    Dispatch(String),
}
