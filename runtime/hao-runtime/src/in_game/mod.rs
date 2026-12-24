//! What a mod loaded into a game needs: attaching to the game's runtime, changing
//! an assembly before it runs, the engine's main thread, and somewhere to log.

#[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
pub mod attach;
pub mod console;
pub mod dispatch;
#[cfg(feature = "coreclr")]
pub mod profiler;
#[cfg(feature = "hao")]
pub mod rewrite;
