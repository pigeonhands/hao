//! Overlay input: mouse position/buttons and keyboard state. On Unix this comes
//! from raw Xlib calls loaded through dlsym; on Windows from `GetCursorPos` /
//! `GetAsyncKeyState`. Both produce the same pointer position, X11-style button
//! mask and 32-byte keymap that [`gather`] turns into egui events.

#[cfg(unix)]
use std::sync::OnceLock;

/// How many keyboard keys the overlay tracks; the size of the per-key
/// pressed-state arrays the backends keep between frames.
pub const KEY_COUNT: usize = KEYS.len();

pub(crate) fn gather(
    pw: f32,
    ph: f32,
    inv: f32,
    pointer_down: &mut [bool; 2],
    keys_down: &mut [bool; KEY_COUNT],
    last_pos: &mut Option<egui::Pos2>,
) -> egui::RawInput {
    let mut events = Vec::new();

    // Poll the OS for pointer position, button mask and a 32-byte keymap. The
    // mask/keymap use the X11 bit layout the shared logic below expects; the
    // Windows input backend (a later milestone) fills these in — until then it
    // reports no pointer/keys so the crate builds and the overlay is inert.
    #[cfg(unix)]
    let (mx, my, buttons, keymap) = {
        let xlib = Xlib::get();
        let (mx, my, buttons) = xlib.map(|x| x.query_pointer()).unwrap_or((0, 0, 0));
        let keymap = xlib.map(|x| x.query_keymap()).unwrap_or([0u8; 32]);
        (mx, my, buttons, keymap)
    };
    #[cfg(windows)]
    let (mx, my, buttons, keymap) = win_input::poll();
    #[cfg(all(not(unix), not(windows)))]
    let (mx, my, buttons, keymap): (i32, i32, u32, [u8; 32]) = (0, 0, 0, [0u8; 32]);
    // X11 coords are top-left origin in pixels. Scale to egui point space.
    let pos = egui::pos2(mx as f32 * inv, my as f32 * inv);
    // Only emit PointerMoved when the position actually changes. egui resets its
    // "last movement time" on EVERY PointerMoved event (even a same-position
    // one), so a constant per-frame stream keeps the pointer perpetually
    // "moving" and suppresses hover tooltips (which require the pointer to be
    // still for a delay).
    if *last_pos != Some(pos) {
        events.push(egui::Event::PointerMoved(pos));
        *last_pos = Some(pos);
    }

    let shift = keybit(&keymap, KEY_LSHIFT) || keybit(&keymap, KEY_RSHIFT);
    let ctrl = keybit(&keymap, KEY_LCTRL) || keybit(&keymap, KEY_RCTRL);
    let alt = keybit(&keymap, KEY_LALT) || keybit(&keymap, KEY_RALT);
    let modifiers = egui::Modifiers {
        alt,
        ctrl,
        shift,
        mac_cmd: false,
        command: ctrl,
    };

    // Mouse buttons: X11 button mask bit 8 = Button1, bit 9 = Button3
    for (i, (mask, egui_button)) in [
        (1 << 8, egui::PointerButton::Primary),
        (1 << 10, egui::PointerButton::Secondary),
    ]
    .into_iter()
    .enumerate()
    {
        let down = buttons & mask != 0;
        if down != pointer_down[i] {
            pointer_down[i] = down;
            events.push(egui::Event::PointerButton {
                pos,
                button: egui_button,
                pressed: down,
                modifiers,
            });
        }
    }

    // Scroll: Button4 (up) / Button5 (down)
    if buttons & (1 << 11) != 0 {
        events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers,
        });
    }
    if buttons & (1 << 12) != 0 {
        events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers,
        });
    }

    // Keyboard
    for (i, &(keycode, key)) in KEYS.iter().enumerate() {
        let down = keybit(&keymap, keycode);
        if down != keys_down[i] {
            keys_down[i] = down;
            events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: down,
                repeat: false,
                modifiers,
            });
            if down {
                if let Some(c) = key_to_char(key, shift) {
                    events.push(egui::Event::Text(c.to_string()));
                }
            }
        }
    }

    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(pw, ph),
        )),
        events,
        ..Default::default()
    }
}

fn key_to_char(key: egui::Key, shift: bool) -> Option<char> {
    let c = match key {
        egui::Key::A => 'a',
        egui::Key::B => 'b',
        egui::Key::C => 'c',
        egui::Key::D => 'd',
        egui::Key::E => 'e',
        egui::Key::F => 'f',
        egui::Key::G => 'g',
        egui::Key::H => 'h',
        egui::Key::I => 'i',
        egui::Key::J => 'j',
        egui::Key::K => 'k',
        egui::Key::L => 'l',
        egui::Key::M => 'm',
        egui::Key::N => 'n',
        egui::Key::O => 'o',
        egui::Key::P => 'p',
        egui::Key::Q => 'q',
        egui::Key::R => 'r',
        egui::Key::S => 's',
        egui::Key::T => 't',
        egui::Key::U => 'u',
        egui::Key::V => 'v',
        egui::Key::W => 'w',
        egui::Key::X => 'x',
        egui::Key::Y => 'y',
        egui::Key::Z => 'z',
        egui::Key::Num0 => '0',
        egui::Key::Num1 => '1',
        egui::Key::Num2 => '2',
        egui::Key::Num3 => '3',
        egui::Key::Num4 => '4',
        egui::Key::Num5 => '5',
        egui::Key::Num6 => '6',
        egui::Key::Num7 => '7',
        egui::Key::Num8 => '8',
        egui::Key::Num9 => '9',
        egui::Key::Space => return Some(' '),
        egui::Key::Minus => return Some(if shift { '_' } else { '-' }),
        egui::Key::Period => return Some(if shift { '>' } else { '.' }),
        egui::Key::Comma => return Some(if shift { '<' } else { ',' }),
        _ => return None,
    };
    Some(if shift { c.to_ascii_uppercase() } else { c })
}

fn keybit(keymap: &[u8; 32], keycode: u8) -> bool {
    keymap[keycode as usize / 8] & (1 << (keycode % 8)) != 0
}

// X11 keycodes (evdev)
const KEY_LSHIFT: u8 = 50;
const KEY_RSHIFT: u8 = 62;
const KEY_LCTRL: u8 = 37;
const KEY_RCTRL: u8 = 105;
const KEY_LALT: u8 = 64;
const KEY_RALT: u8 = 108;

const KEYS: &[(u8, egui::Key)] = &[
    // Letters
    (38, egui::Key::A),
    (56, egui::Key::B),
    (54, egui::Key::C),
    (40, egui::Key::D),
    (26, egui::Key::E),
    (41, egui::Key::F),
    (42, egui::Key::G),
    (43, egui::Key::H),
    (31, egui::Key::I),
    (44, egui::Key::J),
    (45, egui::Key::K),
    (46, egui::Key::L),
    (58, egui::Key::M),
    (57, egui::Key::N),
    (32, egui::Key::O),
    (33, egui::Key::P),
    (24, egui::Key::Q),
    (27, egui::Key::R),
    (39, egui::Key::S),
    (28, egui::Key::T),
    (30, egui::Key::U),
    (55, egui::Key::V),
    (25, egui::Key::W),
    (53, egui::Key::X),
    (29, egui::Key::Y),
    (52, egui::Key::Z),
    // Numbers
    (19, egui::Key::Num0),
    (10, egui::Key::Num1),
    (11, egui::Key::Num2),
    (12, egui::Key::Num3),
    (13, egui::Key::Num4),
    (14, egui::Key::Num5),
    (15, egui::Key::Num6),
    (16, egui::Key::Num7),
    (17, egui::Key::Num8),
    (18, egui::Key::Num9),
    // Navigation
    (22, egui::Key::Backspace),
    (119, egui::Key::Delete),
    (36, egui::Key::Enter),
    (23, egui::Key::Tab),
    (9, egui::Key::Escape),
    (113, egui::Key::ArrowLeft),
    (114, egui::Key::ArrowRight),
    (111, egui::Key::ArrowUp),
    (116, egui::Key::ArrowDown),
    (110, egui::Key::Home),
    (115, egui::Key::End),
    (112, egui::Key::PageUp),
    (117, egui::Key::PageDown),
    (65, egui::Key::Space),
    // Punctuation
    (20, egui::Key::Minus),
    (60, egui::Key::Period),
    (59, egui::Key::Comma),
    // F-keys (for toggle hotkey)
    (67, egui::Key::F1),
    (68, egui::Key::F2),
    (69, egui::Key::F3),
    (70, egui::Key::F4),
    (71, egui::Key::F5),
];

// --- Xlib FFI loaded at runtime via dlsym (Unix only) ---

#[cfg(unix)]
type Display = libc::c_void;
#[cfg(unix)]
type Window = libc::c_ulong;

#[cfg(unix)]
type XOpenDisplayFn = unsafe extern "C" fn(*const libc::c_char) -> *mut Display;
#[cfg(unix)]
type XDefaultRootWindowFn = unsafe extern "C" fn(*mut Display) -> Window;
#[cfg(unix)]
type XQueryPointerFn = unsafe extern "C" fn(
    *mut Display,
    Window,
    *mut Window,
    *mut Window,
    *mut libc::c_int,
    *mut libc::c_int,
    *mut libc::c_int,
    *mut libc::c_int,
    *mut libc::c_uint,
) -> libc::c_int;
#[cfg(unix)]
type XQueryKeymapFn = unsafe extern "C" fn(*mut Display, *mut [libc::c_char; 32]) -> libc::c_int;

#[cfg(unix)]
struct Xlib {
    display: *mut Display,
    root: Window,
    query_pointer_fn: XQueryPointerFn,
    query_keymap_fn: XQueryKeymapFn,
}

#[cfg(unix)]
unsafe impl Send for Xlib {}
#[cfg(unix)]
unsafe impl Sync for Xlib {}

#[cfg(unix)]
static XLIB: OnceLock<Option<Xlib>> = OnceLock::new();

#[cfg(unix)]
impl Xlib {
    fn get() -> Option<&'static Xlib> {
        XLIB.get_or_init(|| unsafe {
            let lib = libc::dlopen(c"libX11.so.6".as_ptr() as _, libc::RTLD_LAZY);
            if lib.is_null() {
                let lib = libc::dlopen(c"libX11.so".as_ptr() as _, libc::RTLD_LAZY);
                if lib.is_null() {
                    tracing::warn!("hao-egui-overlay: failed to load libX11");
                    return None;
                }
                return Self::init_from(lib);
            }
            Self::init_from(lib)
        })
        .as_ref()
    }

    unsafe fn init_from(lib: *mut libc::c_void) -> Option<Xlib> {
        let open: XOpenDisplayFn =
            std::mem::transmute(libc::dlsym(lib, c"XOpenDisplay".as_ptr() as _));
        let root_fn: XDefaultRootWindowFn =
            std::mem::transmute(libc::dlsym(lib, c"XDefaultRootWindow".as_ptr() as _));
        let qp: XQueryPointerFn =
            std::mem::transmute(libc::dlsym(lib, c"XQueryPointer".as_ptr() as _));
        let qk: XQueryKeymapFn =
            std::mem::transmute(libc::dlsym(lib, c"XQueryKeymap".as_ptr() as _));

        let display = open(std::ptr::null());
        if display.is_null() {
            tracing::warn!("hao-egui-overlay: XOpenDisplay(NULL) failed");
            return None;
        }
        let root = root_fn(display);
        tracing::debug!("hao-egui-overlay: X11 input ready");
        Some(Xlib {
            display,
            root,
            query_pointer_fn: qp,
            query_keymap_fn: qk,
        })
    }

    fn query_pointer(&self) -> (i32, i32, u32) {
        unsafe {
            let (mut rx, mut ry, mut wx, mut wy) = (0, 0, 0, 0);
            let mut mask = 0u32;
            let mut child = 0;
            let mut root_ret = 0;
            (self.query_pointer_fn)(
                self.display,
                self.root,
                &mut root_ret,
                &mut child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            );
            (rx, ry, mask)
        }
    }

    fn query_keymap(&self) -> [u8; 32] {
        unsafe {
            let mut keys = [0i8; 32];
            (self.query_keymap_fn)(self.display, &mut keys);
            std::mem::transmute(keys)
        }
    }
}

// --- Windows input via GetCursorPos / GetAsyncKeyState ---

#[cfg(windows)]
mod win_input {
    use super::{KEYS, KEY_LALT, KEY_LCTRL, KEY_LSHIFT};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetForegroundWindow() -> *mut core::ffi::c_void;
        fn ScreenToClient(hwnd: *mut core::ffi::c_void, point: *mut Point) -> i32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }

    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const VK_SHIFT: i32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;

    fn down(vkey: i32) -> bool {
        (unsafe { GetAsyncKeyState(vkey) } as u16) & 0x8000 != 0
    }

    fn set_bit(keymap: &mut [u8; 32], keycode: u8) {
        keymap[keycode as usize / 8] |= 1 << (keycode % 8);
    }

    /// Poll the pointer (mapped to the foreground window's client area), mouse
    /// buttons and tracked keys, returning them in the same `(x, y, button mask,
    /// keymap)` layout the shared logic expects — the button mask uses the X11
    /// bit positions and the keymap is indexed by the X11 keycodes in [`KEYS`].
    pub(super) fn poll() -> (i32, i32, u32, [u8; 32]) {
        let mut pt = Point { x: 0, y: 0 };
        unsafe {
            if GetCursorPos(&mut pt) != 0 {
                let hwnd = GetForegroundWindow();
                if !hwnd.is_null() {
                    ScreenToClient(hwnd, &mut pt);
                }
            }
        }

        let mut buttons = 0u32;
        if down(VK_LBUTTON) {
            buttons |= 1 << 8;
        }
        if down(VK_RBUTTON) {
            buttons |= 1 << 10;
        }

        let mut keymap = [0u8; 32];
        if down(VK_SHIFT) {
            set_bit(&mut keymap, KEY_LSHIFT);
        }
        if down(VK_CONTROL) {
            set_bit(&mut keymap, KEY_LCTRL);
        }
        if down(VK_MENU) {
            set_bit(&mut keymap, KEY_LALT);
        }
        for &(keycode, key) in KEYS {
            if let Some(vk) = key_to_vk(key) {
                if down(vk) {
                    set_bit(&mut keymap, keycode);
                }
            }
        }

        (pt.x, pt.y, buttons, keymap)
    }

    fn key_to_vk(key: egui::Key) -> Option<i32> {
        use egui::Key::*;
        Some(match key {
            A => 0x41,
            B => 0x42,
            C => 0x43,
            D => 0x44,
            E => 0x45,
            F => 0x46,
            G => 0x47,
            H => 0x48,
            I => 0x49,
            J => 0x4A,
            K => 0x4B,
            L => 0x4C,
            M => 0x4D,
            N => 0x4E,
            O => 0x4F,
            P => 0x50,
            Q => 0x51,
            R => 0x52,
            S => 0x53,
            T => 0x54,
            U => 0x55,
            V => 0x56,
            W => 0x57,
            X => 0x58,
            Y => 0x59,
            Z => 0x5A,
            Num0 => 0x30,
            Num1 => 0x31,
            Num2 => 0x32,
            Num3 => 0x33,
            Num4 => 0x34,
            Num5 => 0x35,
            Num6 => 0x36,
            Num7 => 0x37,
            Num8 => 0x38,
            Num9 => 0x39,
            Backspace => 0x08,
            Delete => 0x2E,
            Enter => 0x0D,
            Tab => 0x09,
            Escape => 0x1B,
            ArrowLeft => 0x25,
            ArrowUp => 0x26,
            ArrowRight => 0x27,
            ArrowDown => 0x28,
            Home => 0x24,
            End => 0x23,
            PageUp => 0x21,
            PageDown => 0x22,
            Space => 0x20,
            Minus => 0xBD,
            Period => 0xBE,
            Comma => 0xBC,
            F1 => 0x70,
            F2 => 0x71,
            F3 => 0x72,
            F4 => 0x73,
            F5 => 0x74,
            _ => return None,
        })
    }
}
