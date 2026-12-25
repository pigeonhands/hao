//! What the game may see of the legacy input manager (`UnityEngine.Input`).

use std::collections::HashSet;

use super::{held_keys::HeldKeys, input_system::InputSystemFilter, WantedInput};
use crate::KeyCode;

const MODIFIERS: std::ops::RangeInclusive<i32> = 303..=313;
const WHEEL: std::ops::RangeInclusive<i32> = 321..=322;
const FIRST_MOUSE_BUTTON: i32 = 323;
const FIRST_JOYSTICK_BUTTON: i32 = 330;

/// The key code of mouse `button`.
pub(super) fn mouse_button(button: i32) -> KeyCode {
    KeyCode(FIRST_MOUSE_BUTTON.saturating_add(button))
}

fn is_mouse(key: KeyCode) -> bool {
    WHEEL.contains(&key.0) || (FIRST_MOUSE_BUTTON..FIRST_JOYSTICK_BUTTON).contains(&key.0)
}

fn is_joystick(key: KeyCode) -> bool {
    // The keys added after the joystick buttons (F16 and on) are above them.
    (FIRST_JOYSTICK_BUTTON..=509).contains(&key.0)
}

/// Whether the keys an axis or a virtual button is bound to can be told from
/// its name: the input manager's settings aren't readable at run time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamedDevice {
    Mouse,
    Joystick,
    Unknown,
}

fn named_device(name: &str) -> NamedDevice {
    let starts_with = |prefix: &str| {
        name.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    if starts_with("mouse") {
        NamedDevice::Mouse
    } else if starts_with("joy") {
        NamedDevice::Joystick
    } else {
        NamedDevice::Unknown
    }
}

#[derive(Debug)]
pub(super) struct Filter {
    /// What each overlay wants, by its index.
    overlays: Vec<WantedInput>,
    /// What any of them wants.
    wanted: WantedInput,
    held: HeldKeys<KeyCode>,
    /// Axes a withheld key has moved, by name and whether they are smoothed.
    /// A smoothed axis takes a while to return to zero after the key is
    /// released, and is withheld until it has.
    moved_axes: HashSet<(String, bool)>,
    /// The frame the held keys were last read in.
    settled_frame: Option<i32>,
    pub(super) input_system: InputSystemFilter,
}

impl Filter {
    pub(super) fn new() -> Self {
        Self {
            overlays: Vec::new(),
            wanted: WantedInput::default(),
            held: HeldKeys::new(),
            moved_axes: HashSet::new(),
            settled_frame: None,
            input_system: InputSystemFilter::new(),
        }
    }

    pub(super) fn add_overlay(&mut self) -> usize {
        self.overlays.push(WantedInput::default());
        self.overlays.len() - 1
    }

    pub(super) fn set_wanted(&mut self, overlay: usize, wanted: WantedInput) {
        self.overlays[overlay] = wanted;
        self.wanted = WantedInput {
            pointer: self.overlays.iter().any(|overlay| overlay.pointer),
            keyboard: self.overlays.iter().any(|overlay| overlay.keyboard),
        };
    }

    pub(super) fn wanted(&self) -> WantedInput {
        self.wanted
    }

    /// Forgets the held keys and what the overlays want.
    pub(super) fn clear(&mut self) {
        self.overlays.fill(WantedInput::default());
        self.wanted = WantedInput::default();
        self.held.clear();
        self.moved_axes.clear();
        self.settled_frame = None;
        self.input_system.clear();
    }

    /// Whether anything can be withheld from the game at the moment.
    pub(super) fn is_active(&self) -> bool {
        self.wanted != WantedInput::default()
            || self.held.any(false, |_| true)
            || !self.moved_axes.is_empty()
    }

    /// Takes in which keys are down in `frame`, once a frame, before what the
    /// overlays want changes: a key pressed in this frame is settled by what
    /// they wanted while the game could read it.
    pub(super) fn settle(
        &mut self,
        frame: Option<i32>,
        keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) {
        if frame.is_some() && self.settled_frame == frame {
            return;
        }
        self.settled_frame = frame;
        for key in keys {
            let captured = self.captures(key);
            self.held.update(key, is_down(key), captured);
        }
    }

    /// Whether a press of `key` now is the UI's. Modifier keys are left to the
    /// game, which may otherwise think one is held long after it isn't.
    fn captures(&self, key: KeyCode) -> bool {
        if is_mouse(key) {
            self.wanted.pointer
        } else {
            self.wanted.keyboard && !is_joystick(key) && !MODIFIERS.contains(&key.0)
        }
    }

    /// Whether the game may see that `key` is down, went down, or went up.
    pub(super) fn shows_key(&self, key: KeyCode) -> bool {
        self.held.seen(&key).unwrap_or_else(|| !self.captures(key))
    }

    /// Whether any of `keys` that is down is one the game may see.
    pub(super) fn shows_any_key(
        &self,
        mut keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) -> bool {
        keys.any(|key| self.shows_key(key) && is_down(key))
    }

    /// Whether any of `keys` went down in this frame where the game may see it.
    pub(super) fn shows_any_press(
        &self,
        mut keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) -> bool {
        keys.any(|key| self.held.seen(&key).is_none() && !self.captures(key) && is_down(key))
    }

    /// Whether a key or button that `counts` is down and the game isn't shown
    /// it.
    fn withholds_a_key(
        &self,
        counts: impl Fn(KeyCode) -> bool,
        mut keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) -> bool {
        self.held.any(false, |&key| counts(key))
            || keys.any(|key| counts(key) && !self.shows_key(key) && is_down(key))
    }

    /// Whether the game may see that the virtual button `name` is pressed. It
    /// can be bound to any key, so it is withheld while a key is, or a mouse
    /// button for one named after the mouse.
    pub(super) fn shows_named_button(
        &self,
        name: &str,
        keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) -> bool {
        match named_device(name) {
            NamedDevice::Joystick => true,
            NamedDevice::Mouse => !self.withholds_a_key(is_mouse, keys, is_down),
            NamedDevice::Unknown => !self.withholds_a_key(|_| true, keys, is_down),
        }
    }

    /// Whether the game may see that the mouse moved: not over the UI, except
    /// while it is dragging something of its own.
    pub(super) fn shows_mouse_movement(&self) -> bool {
        !self.wanted.pointer || self.held.any(true, |&key| is_mouse(key))
    }

    /// Whether the game may see `value` on the axis `name`, which `GetAxis`
    /// gives `smoothed` and `GetAxisRaw` doesn't.
    pub(super) fn shows_axis(
        &mut self,
        name: &str,
        smoothed: bool,
        value: f32,
        keys: impl Iterator<Item = KeyCode>,
        is_down: impl Fn(KeyCode) -> bool,
    ) -> bool {
        match named_device(name) {
            NamedDevice::Joystick => return true,
            NamedDevice::Mouse => return self.shows_mouse_axis(name),
            NamedDevice::Unknown => {}
        }
        let axis = (name.to_owned(), smoothed);
        if value == 0.0 {
            self.moved_axes.remove(&axis);
            return true;
        }
        if self.moved_axes.contains(&axis) {
            return false;
        }
        if self.withholds_a_key(|key| !is_mouse(key), keys, is_down) {
            self.moved_axes.insert(axis);
            return false;
        }
        true
    }

    fn shows_mouse_axis(&self, name: &str) -> bool {
        let is_wheel = name.to_ascii_lowercase().contains("wheel");
        if is_wheel {
            !self.wanted.pointer
        } else {
            self.shows_mouse_movement()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINTER: WantedInput = WantedInput {
        pointer: true,
        keyboard: false,
    };
    const KEYBOARD: WantedInput = WantedInput {
        pointer: false,
        keyboard: true,
    };
    const NOTHING: WantedInput = WantedInput {
        pointer: false,
        keyboard: false,
    };
    const LEFT_BUTTON: KeyCode = KeyCode(323);
    const KEYS: [KeyCode; 4] = [KeyCode::W, KeyCode::E, KeyCode::LEFT_SHIFT, LEFT_BUTTON];

    /// Ends a frame in which `down` were held, after which the UI wants `wanted`.
    fn end_frame(filter: &mut Filter, down: &[KeyCode], wanted: WantedInput) {
        filter.settle(None, KEYS.into_iter(), |key| down.contains(&key));
        filter.set_wanted(0, wanted);
    }

    fn filter(wanted: WantedInput) -> Filter {
        let mut filter = Filter::new();
        filter.add_overlay();
        end_frame(&mut filter, &[], wanted);
        filter
    }

    #[test]
    fn a_click_on_the_ui_is_withheld_until_after_its_release() {
        let mut filter = filter(POINTER);
        assert!(!filter.shows_key(LEFT_BUTTON), "the frame it is pressed in");
        // The click closed the window, so the UI no longer wants the pointer.
        end_frame(&mut filter, &[LEFT_BUTTON], NOTHING);
        assert!(
            !filter.shows_key(LEFT_BUTTON),
            "held, and as it is released"
        );
        assert!(filter.is_active());
        end_frame(&mut filter, &[], NOTHING);
        assert!(filter.shows_key(LEFT_BUTTON), "the next click");
        assert!(!filter.is_active());
    }

    #[test]
    fn a_key_the_game_saw_pressed_stays_visible_over_the_ui() {
        let mut filter = filter(NOTHING);
        end_frame(&mut filter, &[KeyCode::W, LEFT_BUTTON], POINTER);
        end_frame(&mut filter, &[KeyCode::W, LEFT_BUTTON], KEYBOARD);
        assert!(filter.shows_key(KeyCode::W) && filter.shows_key(LEFT_BUTTON));
        assert!(!filter.shows_key(KeyCode::E));
    }

    #[test]
    fn the_pointer_and_the_keyboard_are_captured_apart() {
        let pointer = filter(POINTER);
        assert!(pointer.shows_key(KeyCode::W) && !pointer.shows_key(LEFT_BUTTON));
        let keyboard = filter(KEYBOARD);
        assert!(!keyboard.shows_key(KeyCode::W) && keyboard.shows_key(LEFT_BUTTON));
        // Modifiers and joystick buttons are never the UI's.
        assert!(keyboard.shows_key(KeyCode::LEFT_SHIFT) && keyboard.shows_key(KeyCode(330)));
        assert!(!keyboard.shows_key(KeyCode(670)), "F16");
    }

    #[test]
    fn what_any_overlay_wants_is_withheld() {
        let mut filter = filter(POINTER);
        let second = filter.add_overlay();
        filter.set_wanted(second, KEYBOARD);
        assert!(!filter.shows_key(LEFT_BUTTON) && !filter.shows_key(KeyCode::W));
        filter.set_wanted(0, NOTHING);
        assert!(filter.shows_key(LEFT_BUTTON) && !filter.shows_key(KeyCode::W));
    }

    #[test]
    fn a_frame_is_settled_once() {
        let mut filter = filter(NOTHING);
        filter.settle(Some(1), KEYS.into_iter(), |_| false);
        filter.set_wanted(0, KEYBOARD);
        filter.settle(Some(1), KEYS.into_iter(), |_| true);
        assert_eq!(filter.held.seen(&KeyCode::W), None);
    }

    #[test]
    fn a_virtual_button_is_withheld_with_the_key_behind_it() {
        let mut filter = filter(POINTER);
        let shows = |name, down: &[KeyCode]| {
            filter.shows_named_button(name, KEYS.into_iter(), |key| down.contains(&key))
        };
        assert!(!shows("Fire1", &[LEFT_BUTTON]) && !shows("MouseButton0", &[LEFT_BUTTON]));
        // Pressed on a gamepad, or with a key the UI doesn't want.
        assert!(shows("Fire1", &[]) && shows("Jump", &[KeyCode::W]));
        assert!(shows("joystick button 0", &[LEFT_BUTTON]));
        // Clicking in the game while something is typed.
        end_frame(&mut filter, &[], KEYBOARD);
        let typing = |key: KeyCode| key == KeyCode::W;
        assert!(!filter.shows_named_button("Fire1", KEYS.into_iter(), typing));
        assert!(filter.shows_named_button("MouseButton0", KEYS.into_iter(), typing));
    }

    #[test]
    fn an_axis_is_withheld_until_it_is_back_at_zero() {
        let mut filter = filter(KEYBOARD);
        let typed = |key: KeyCode| key == KeyCode::W;
        assert!(!filter.shows_axis("Vertical", true, 0.1, KEYS.into_iter(), typed));
        assert!(!filter.shows_axis("Vertical", false, 1.0, KEYS.into_iter(), typed));
        end_frame(&mut filter, &[], NOTHING);
        assert!(filter.is_active());
        let released = |_: KeyCode| false;
        assert!(filter.shows_axis("Vertical", false, 0.0, KEYS.into_iter(), released));
        assert!(!filter.shows_axis("Vertical", true, 0.05, KEYS.into_iter(), released));
        assert!(filter.shows_axis("Vertical", true, 0.0, KEYS.into_iter(), released));
        assert!(!filter.is_active());
        assert!(filter.shows_axis("Vertical", true, 0.1, KEYS.into_iter(), typed));
    }

    #[test]
    fn holding_a_movement_key_while_clicking_the_ui_keeps_moving() {
        let mut filter = filter(NOTHING);
        end_frame(&mut filter, &[KeyCode::W], POINTER);
        let down = |key: KeyCode| key == KeyCode::W || key == LEFT_BUTTON;
        assert!(filter.shows_axis("Vertical", true, 1.0, KEYS.into_iter(), down));
        assert!(filter.shows_any_key(KEYS.into_iter(), down));
        assert!(!filter.shows_any_press(KEYS.into_iter(), down));
    }

    #[test]
    fn mouse_movement_over_the_ui_is_withheld_except_in_the_games_own_drag() {
        let mut filter = filter(POINTER);
        let shows = |filter: &mut Filter, axis| {
            filter.shows_axis(axis, true, 1.0, KEYS.into_iter(), |_| false)
        };
        assert!(!shows(&mut filter, "Mouse X") && !shows(&mut filter, "Mouse ScrollWheel"));
        assert!(shows(&mut filter, "Joy1Axis1"));
        end_frame(&mut filter, &[], NOTHING);
        end_frame(&mut filter, &[LEFT_BUTTON], POINTER);
        assert!(shows(&mut filter, "Mouse X") && !shows(&mut filter, "Mouse ScrollWheel"));
    }
}
