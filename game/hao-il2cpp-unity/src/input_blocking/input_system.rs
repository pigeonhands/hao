//! What the game may see of the Input System package.
//!
//! The engine hands the package a buffer of events, the state of a whole mouse
//! or keyboard each. Taking the UI's input out of those before the package
//! reads them keeps everything it works out from them (actions, presses in
//! this frame, its UI module) consistent.

use std::ffi::c_void;

use hao_il2cpp_runtime::{Original, Result};

use super::{held_keys::HeldKeys, WantedInput};
use crate::values::NativeInputUpdateType;

/// `UnityEngineInternal.Input.NativeInputEventBuffer`.
#[repr(C)]
struct NativeInputEventBuffer {
    events: *mut c_void,
    event_count: i32,
    size_in_bytes: i32,
    capacity_in_bytes: i32,
}

// An event: its type (a FourCC), size and device, a time and an id, then what
// the type adds.
const SIZE: usize = 4;
const DEVICE: usize = 6;
const HEADER_LEN: usize = 20;
const EVENT_ALIGNMENT: usize = 4;
// A state event adds the state's format (a FourCC) and the state.
const STATE: usize = HEADER_LEN + 4;

// The state of a mouse.
const MOUSE_DELTA: std::ops::Range<usize> = 8..16;
const MOUSE_SCROLL: std::ops::Range<usize> = 16..24;
const MOUSE_BUTTONS: std::ops::Range<usize> = 24..26;
const MOUSE_BUTTON_COUNT: u16 = 5;

// The state of a keyboard is one bit for each `Key`.
const FIRST_KEY: u16 = 1;
/// `Key.OEM5`; what follows it differs between versions of the package.
const LAST_KEY: u16 = 110;
/// `Key.LeftShift` to `Key.RightMeta`.
const MODIFIERS: std::ops::RangeInclusive<u16> = 51..=58;

/// `InputDevice.InvalidDeviceId`: the package skips events for it.
const NO_DEVICE: u16 = 0;

const fn four_cc(code: &[u8; 4]) -> [u8; 4] {
    u32::from_be_bytes(*code).to_ne_bytes()
}

/// A button or key of a device: the device's id and the bit in its state.
type DeviceKey = (u16, u16);

#[derive(Debug)]
pub(super) struct InputSystemFilter {
    mouse_buttons: HeldKeys<DeviceKey>,
    keys: HeldKeys<DeviceKey>,
}

impl InputSystemFilter {
    pub(super) fn new() -> Self {
        Self {
            mouse_buttons: HeldKeys::new(),
            keys: HeldKeys::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.mouse_buttons.clear();
        self.keys.clear();
    }

    /// Takes the input the UI wants out of `event_count` events in `events`.
    pub(super) fn filter_events(
        &mut self,
        mut events: &mut [u8],
        event_count: usize,
        wanted: WantedInput,
    ) {
        for _ in 0..event_count {
            let Some(size) = read_u16(events, SIZE).map(usize::from) else {
                return;
            };
            if size < HEADER_LEN || size > events.len() {
                return;
            }
            self.filter_event(&mut events[..size], wanted);
            let next = size.next_multiple_of(EVENT_ALIGNMENT).min(events.len());
            events = &mut events[next..];
        }
    }

    fn filter_event(&mut self, event: &mut [u8], wanted: WantedInput) {
        let device = read_u16(event, DEVICE).unwrap_or(NO_DEVICE);
        if event.starts_with(&four_cc(b"TEXT")) {
            if wanted.keyboard {
                event[DEVICE..DEVICE + 2].copy_from_slice(&NO_DEVICE.to_ne_bytes());
            }
        } else if event.starts_with(&four_cc(b"STAT")) && event.len() > STATE {
            let (header, state) = event.split_at_mut(STATE);
            if header.ends_with(&four_cc(b"MOUS")) {
                self.filter_mouse(device, state, wanted.pointer);
            } else if header.ends_with(&four_cc(b"KEYS")) {
                self.filter_keyboard(device, state, wanted.keyboard);
            }
        }
    }

    fn filter_mouse(&mut self, device: u16, state: &mut [u8], captured: bool) {
        if state.len() < MOUSE_BUTTONS.end {
            return;
        }
        let buttons = &mut state[MOUSE_BUTTONS];
        withhold_keys(
            &mut self.mouse_buttons,
            device,
            buttons,
            0..MOUSE_BUTTON_COUNT,
            |_| captured,
        );
        if captured {
            state[MOUSE_SCROLL].fill(0);
            let game_drags = self.mouse_buttons.any(true, |&(owner, _)| owner == device);
            if !game_drags {
                state[MOUSE_DELTA].fill(0);
            }
        }
    }

    fn filter_keyboard(&mut self, device: u16, state: &mut [u8], captured: bool) {
        withhold_keys(
            &mut self.keys,
            device,
            state,
            FIRST_KEY..LAST_KEY + 1,
            |key| captured && !MODIFIERS.contains(&key),
        );
    }
}

/// Clears the bits of `state` for the keys in `keys` the game may not see.
fn withhold_keys(
    held: &mut HeldKeys<DeviceKey>,
    device: u16,
    state: &mut [u8],
    keys: std::ops::Range<u16>,
    captured: impl Fn(u16) -> bool,
) {
    for key in keys {
        let mask = 1 << (key % 8);
        let Some(byte) = state.get_mut(usize::from(key / 8)) else {
            return;
        };
        let down = *byte & mask != 0;
        if !held.update((device, key), down, captured(key)) {
            *byte &= !mask;
        }
    }
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..at + 2)?;
    Some(u16::from_ne_bytes([bytes[0], bytes[1]]))
}

/// Hooks the call that hands the package its events. A game without the
/// package has the call too, but the engine doesn't make it there.
pub(super) fn install() -> Result<()> {
    let update = crate::il2cpp()?
        .class(
            "UnityEngine.InputModule",
            "UnityEngineInternal.Input",
            "NativeInputSystem",
        )?
        .method("NotifyUpdate", 2)?;
    update.hook(
        |kind: NativeInputUpdateType, buffer: isize, original: Original<_, ()>| {
            // SAFETY: the engine passes a buffer that is its caller's to read
            // and write for the duration of the call.
            if let Some(buffer) = unsafe { (buffer as *const NativeInputEventBuffer).as_ref() } {
                if let (false, Ok(size), Ok(count)) = (
                    buffer.events.is_null(),
                    usize::try_from(buffer.size_in_bytes),
                    usize::try_from(buffer.event_count),
                ) {
                    // SAFETY: as above; `size` is how much of it holds events.
                    let events =
                        unsafe { std::slice::from_raw_parts_mut(buffer.events.cast::<u8>(), size) };
                    super::filter_input_system_events(events, count);
                }
            }
            original.call((kind, buffer));
        },
    )?;
    Ok(())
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
    const MOUSE_ID: u16 = 2;
    const KEYBOARD_ID: u16 = 1;

    fn event(kind: &[u8; 4], device: u16, body: &[u8]) -> Vec<u8> {
        let mut event = four_cc(kind).to_vec();
        event.extend(((HEADER_LEN + body.len()) as u16).to_ne_bytes());
        event.extend(device.to_ne_bytes());
        event.resize(HEADER_LEN, 0);
        event.extend(body);
        event
    }

    fn mouse(buttons: u16) -> Vec<u8> {
        let mut body = four_cc(b"MOUS").to_vec();
        for value in [100.0f32, 200.0, 3.0, 4.0, 0.0, 120.0] {
            body.extend(value.to_ne_bytes());
        }
        body.extend(buttons.to_ne_bytes());
        body.extend([0; 4]);
        event(b"STAT", MOUSE_ID, &body)
    }

    fn keyboard(keys: &[u16]) -> Vec<u8> {
        let mut body = four_cc(b"KEYS").to_vec();
        body.resize(4 + 16, 0);
        for key in keys {
            body[4 + usize::from(key / 8)] |= 1 << (key % 8);
        }
        event(b"STAT", KEYBOARD_ID, &body)
    }

    /// `event` as the game gets it.
    fn filtered(
        filter: &mut InputSystemFilter,
        mut event: Vec<u8>,
        wanted: WantedInput,
    ) -> Vec<u8> {
        filter.filter_events(&mut event, 1, wanted);
        event
    }

    /// The position, movement and wheel of a mouse event are at fixed places;
    /// this is one with some of them zeroed.
    fn without(mut event: Vec<u8>, parts: &[std::ops::Range<usize>]) -> Vec<u8> {
        for part in parts {
            event[STATE..][part.clone()].fill(0);
        }
        event
    }

    #[test]
    fn a_click_on_the_ui_is_taken_out_and_the_position_stays() {
        let mut filter = InputSystemFilter::new();
        let quiet = without(mouse(0), &[MOUSE_DELTA, MOUSE_SCROLL]);
        assert_eq!(filtered(&mut filter, mouse(0b1), POINTER), quiet);
        // Dragged off the UI, then released, then pressed again beside it.
        assert_eq!(filtered(&mut filter, mouse(0b1), NOTHING), mouse(0));
        assert_eq!(filtered(&mut filter, mouse(0), NOTHING), mouse(0));
        assert_eq!(filtered(&mut filter, mouse(0b1), NOTHING), mouse(0b1));
    }

    #[test]
    fn the_games_own_drag_goes_on_over_the_ui() {
        let mut filter = InputSystemFilter::new();
        filtered(&mut filter, mouse(0b1), NOTHING);
        assert_eq!(
            filtered(&mut filter, mouse(0b11), POINTER),
            without(mouse(0b1), &[MOUSE_SCROLL])
        );
    }

    #[test]
    fn typed_keys_are_taken_out_and_modifiers_stay() {
        let (a, w, left_shift) = (15, 37, 51);
        let mut filter = InputSystemFilter::new();
        filtered(&mut filter, keyboard(&[w]), NOTHING);
        assert_eq!(
            filtered(&mut filter, keyboard(&[a, w, left_shift]), KEYBOARD),
            keyboard(&[w, left_shift])
        );
        assert_eq!(
            filtered(&mut filter, keyboard(&[a]), POINTER),
            keyboard(&[]),
            "still held"
        );
    }

    #[test]
    fn typed_text_goes_to_no_device() {
        let mut filter = InputSystemFilter::new();
        let text = event(b"TEXT", KEYBOARD_ID, &u32::from('a').to_ne_bytes());
        assert_eq!(filtered(&mut filter, text.clone(), POINTER), text);
        assert_eq!(
            filtered(&mut filter, text, KEYBOARD),
            event(b"TEXT", NO_DEVICE, &u32::from('a').to_ne_bytes())
        );
    }

    #[test]
    fn every_event_of_a_buffer_is_filtered() {
        let mut filter = InputSystemFilter::new();
        // 54 bytes, so the next event starts after two of padding.
        let mut events = mouse(0b1);
        assert_eq!(events.len() % EVENT_ALIGNMENT, 2);
        events.extend([0; 2]);
        let second = events.len();
        events.extend(keyboard(&[15]));
        let both = WantedInput {
            pointer: true,
            keyboard: true,
        };
        filter.filter_events(&mut events, 2, both);
        assert_eq!(events[second..], keyboard(&[]));
    }

    #[test]
    fn a_buffer_cut_short_is_left_alone() {
        let mut filter = InputSystemFilter::new();
        for len in [0, 5, HEADER_LEN, 40] {
            let mut events = mouse(0b1);
            events.truncate(len);
            let before = events.clone();
            filter.filter_events(&mut events, 3, POINTER);
            assert_eq!(events, before, "{len} bytes");
        }
    }
}
