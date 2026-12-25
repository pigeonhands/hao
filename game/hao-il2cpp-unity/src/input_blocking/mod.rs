//! Keeping the input an overlay's UI wants from the game.
//!
//! The game's reads of its input are hooked: those of the legacy input manager
//! in [`legacy`], which decides with a [`Filter`], and the events of the Input
//! System package in [`input_system`]. This crate's own reads
//! ([`crate::input`]) go around that, see [`reading_real_input`].
//!
//! What a UI wants is known once it has run, at the end of a frame, and holds
//! for the game's reads in the next one.

mod filter;
mod held_keys;
mod input_system;
mod legacy;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, MutexGuard, Once,
};

use filter::Filter;

use crate::{input, input::reading_real_input, key_names};

static ENABLED: AtomicBool = AtomicBool::new(true);
/// [`Filter::is_active`], so that the game's reads take no lock while there is
/// nothing to withhold.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FILTER: Mutex<Option<Filter>> = Mutex::new(None);
static HOOKS: Once = Once::new();

/// Sets whether input the UI wants is kept from the game; it is by default.
///
/// Clicks, drags and scrolling on an egui window, and what is typed while a
/// widget has the keyboard, then don't also act in the game. That works by
/// hooking the game's reads of `UnityEngine.Input` and the events of the Input
/// System package. Turn it off for a game that has trouble with that: called
/// before [`on_egui`](crate::egui::on_egui), no hook is installed. Called later, it
/// takes effect in the next frame, and the hooks pass everything through.
///
/// ```no_run
/// use hao_il2cpp_unity::egui;
///
/// fn main() -> Result<(), hao_il2cpp_unity::runtime::Error> {
///     egui::set_input_blocking(false);
///     egui::on_egui(|ctx| {
///         egui::Window::new("my mod").show(ctx, |ui| {
///             ui.label("a click here is a click in the game too");
///         });
///     })?;
///     Ok(())
/// }
/// ```
///
/// Some input always reaches the game: modifier keys, gamepads, touches, the
/// position of the mouse, and what a game reads from the system by itself, not
/// through Unity.
pub fn set_input_blocking(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Whether input the UI wants is kept from the game (see
/// [`set_input_blocking`]).
pub fn input_blocking() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// The input a UI has a use for, which the game shouldn't act on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WantedInput {
    pub(crate) pointer: bool,
    pub(crate) keyboard: bool,
}

/// One overlay's say in what is kept from the game.
pub(crate) struct OverlayInput {
    index: usize,
}

impl OverlayInput {
    pub(crate) fn new() -> Self {
        Self {
            index: with_filter(|filter| filter.add_overlay()),
        }
    }

    /// Starts the overlay's part of `frame`, before its UI runs. Until
    /// [`set_wanted`](Self::set_wanted), it wants nothing.
    pub(crate) fn begin_frame(&self, frame: Option<i32>) {
        if !input_blocking() {
            with_filter(Filter::clear);
            return;
        }
        HOOKS.call_once(|| {
            legacy::install();
            if let Err(e) = input_system::install() {
                tracing::debug!("not watching the Input System's events: {e}");
            }
        });
        with_filter(|filter| {
            filter.settle(frame, key_names::readable_keys(), is_down);
            filter.set_wanted(self.index, WantedInput::default());
        });
    }

    /// Sets what the overlay's UI wants, after it has run.
    pub(crate) fn set_wanted(&self, wanted: WantedInput) {
        if input_blocking() {
            with_filter(|filter| filter.set_wanted(self.index, wanted));
        }
    }
}

/// Whether `key` is really down, also if that is kept from the game.
fn is_down(key: crate::KeyCode) -> bool {
    input::key(key).unwrap_or(false)
}

fn with_filter<R>(run: impl FnOnce(&mut Filter) -> R) -> R {
    let mut guard: MutexGuard<Option<Filter>> = FILTER.lock().unwrap_or_else(|e| e.into_inner());
    let filter = guard.get_or_insert_with(Filter::new);
    let result = run(filter);
    ACTIVE.store(filter.is_active(), Ordering::Relaxed);
    result
}

/// Whether the read of input under way is one the filter has a say in.
fn is_filtering() -> bool {
    ACTIVE.load(Ordering::Relaxed) && !reading_real_input() && !crate::is_shutting_down()
}

fn filter_input_system_events(events: &mut [u8], event_count: usize) {
    if !input_blocking() || crate::is_shutting_down() {
        return;
    }
    with_filter(|filter| {
        let wanted = filter.wanted();
        filter
            .input_system
            .filter_events(events, event_count, wanted);
    });
}
