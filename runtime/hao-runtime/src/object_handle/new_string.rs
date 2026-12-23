//! Managed strings made from Rust text, rooted as they are made.

use super::ObjectHandle;
use crate::{Result, Runtime};

impl Runtime {
    /// A new `System.String` holding `text`, in a handle. The string is
    /// rooted before a collection can run, so unlike the address
    /// [`new_managed_string`](Self::new_managed_string) returns it can be
    /// kept, and passed to a call from any thread. A NUL in `text` is a
    /// character like any other.
    ///
    /// On CoreCLR a thread in cooperative mode can make one once
    /// [`warm_try_call`](Self::warm_try_call) has run; before that it is an
    /// error. Text of more than `i32::MAX` UTF-16 units is one too.
    ///
    /// ```no_run
    /// use hao_runtime::{ObjectHandle, Result, Runtime};
    ///
    /// /// `void Player.set_Name(string name)` at `set_name`.
    /// fn rename(
    ///     runtime: &Runtime,
    ///     set_name: usize,
    ///     player: &ObjectHandle,
    ///     name: &str,
    /// ) -> Result<()> {
    ///     use hao_runtime::{HandleCallArgument, HandleCallResultKind};
    ///
    ///     let name = runtime.new_string_handle(name)?;
    ///     let arguments = [
    ///         HandleCallArgument::Handle(player),
    ///         HandleCallArgument::Handle(&name),
    ///     ];
    ///     // SAFETY: `set_name` takes the player and a string and returns nothing.
    ///     unsafe {
    ///         runtime.call_with_handles(set_name, &arguments, HandleCallResultKind::Nothing)
    ///     }?;
    ///     Ok(())
    /// }
    /// ```
    pub fn new_string_handle(&self, text: &str) -> Result<ObjectHandle> {
        self.attach_thread();
        let raw = self.0.new_string_handle(text)?;
        // SAFETY: the backend made the handle for this call alone.
        Ok(unsafe { ObjectHandle::from_raw(self, raw) })
    }
}
