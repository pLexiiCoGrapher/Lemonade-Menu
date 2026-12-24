//! Xbox controllers. The runner asks Windows for their state through one imported function;
//! ours takes its place there, reads the menu's buttons, and leaves them out of the answer.
//!
//! LB + View opens and closes the menu. While it is open LB and RB change the column, the
//! D-pad moves, A uses and B closes. Sticks, triggers and the other buttons stay the game's.

use std::ffi::{CStr, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::UI::Input::XboxController::XINPUT_STATE;

use crate::menu::Key;

pub const UP: u16 = 0x0001;
pub const DOWN: u16 = 0x0002;
pub const LEFT: u16 = 0x0004;
pub const RIGHT: u16 = 0x0008;
pub const VIEW: u16 = 0x0020;
pub const LB: u16 = 0x0100;
pub const RB: u16 = 0x0200;
pub const A: u16 = 0x1000;
pub const B: u16 = 0x2000;

const OPEN: u16 = LB | VIEW;
const KEYS: [(u16, Key); 8] = [
    (UP, Key::Up), (DOWN, Key::Down), (LEFT, Key::Left), (RIGHT, Key::Right),
    (LB, Key::Left), (RB, Key::Right), (A, Key::Use), (B, Key::Close),
];
const REPEAT_AFTER: Duration = Duration::from_millis(420);
const REPEAT_EVERY: Duration = Duration::from_millis(110);

/// What one look at a controller means for the menu.
#[derive(Debug, PartialEq, Eq)]
enum Event {
    None,
    Toggle,
    Press(Key, bool),
}

struct Pad {
    last: u16,
    /// Buttons whose press the game did not get: it does not get the rest of it either.
    taken: u16,
    repeat: Option<(u16, Key, Instant)>,
}

impl Pad {
    const fn new() -> Self {
        Self { last: 0, taken: 0, repeat: None }
    }

    /// `raw` are the buttons down now. What the game gets is `raw` without `taken`.
    fn step(&mut self, raw: u16, now: Instant, open: bool) -> Event {
        let pressed = raw & !std::mem::replace(&mut self.last, raw);
        self.taken &= raw;
        if raw & OPEN == OPEN && pressed & OPEN != 0 {
            self.taken |= OPEN;
            self.repeat = None;
            return Event::Toggle;
        }
        if !open {
            self.repeat = None;
            return Event::None;
        }
        for (button, key) in KEYS {
            if pressed & button != 0 {
                self.taken |= pressed & KEYS.iter().fold(0, |all, (b, _)| all | b);
                self.repeat = matches!(key, Key::Up | Key::Down).then(|| (button, key, now + REPEAT_AFTER));
                return Event::Press(key, false);
            }
        }
        match self.repeat {
            Some((button, ..)) if raw & button == 0 => self.repeat = None,
            Some((button, key, at)) if now >= at => {
                self.repeat = Some((button, key, now + REPEAT_EVERY));
                return Event::Press(key, true);
            }
            _ => {}
        }
        Event::None
    }

    /// The game is not in front: nothing is ours.
    fn rest(&mut self, raw: u16) {
        self.last = raw;
        self.taken &= raw;
        self.repeat = None;
    }
}

type GetState = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static PADS: Mutex<[Pad; 4]> = Mutex::new([const { Pad::new() }; 4]);

unsafe extern "system" fn get_state(slot: u32, state: *mut XINPUT_STATE) -> u32 {
    // SAFETY: the function that was there, with its caller's arguments; it filled `state`.
    unsafe {
        let original: GetState = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
        let result = original(slot, state);
        if result != 0 || state.is_null() || slot > 3 {
            return result;
        }
        let mut pads = PADS.lock().unwrap_or_else(|e| e.into_inner());
        let pad = &mut pads[slot as usize];
        let raw = (*state).Gamepad.wButtons;
        if crate::overlay::in_front() {
            match pad.step(raw, Instant::now(), crate::overlay::is_open()) {
                Event::None => {}
                Event::Toggle => crate::overlay::pad_input(None, false),
                Event::Press(key, held) => crate::overlay::pad_input(Some(key), held),
            }
        } else {
            pad.rest(raw);
        }
        (*state).Gamepad.wButtons = raw & !pad.taken;
        result
    }
}

/// Where the program keeps the address of a function it imports from XInput.
pub fn import_slot(wanted: &CStr) -> Option<*mut usize> {
    // SAFETY: the import table of the running program, laid out as Windows has just used it.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        let u32_at = |at: usize| (at as *const u32).read_unaligned() as usize;
        let nt = base + u32_at(base + 0x3C);
        // The second data directory of a 64-bit image.
        let table = u32_at(nt + 24 + 112 + 8);
        if table == 0 {
            return None;
        }
        let mut entry = base + table;
        loop {
            let (names, dll, slots) = (u32_at(entry), u32_at(entry + 12), u32_at(entry + 16));
            if dll == 0 {
                return None;
            }
            entry += 20;
            let dll = CStr::from_ptr((base + dll) as *const _).to_bytes().to_ascii_lowercase();
            if !dll.starts_with(b"xinput") || names == 0 {
                continue;
            }
            for i in 0.. {
                let name = ((base + names) as *const usize).add(i).read();
                if name == 0 {
                    break;
                }
                // The top bit says a number is there and no name.
                if name >> 63 == 0 && CStr::from_ptr((base + name + 2) as *const _) == wanted {
                    return Some(((base + slots) as *mut usize).add(i));
                }
            }
        }
    }
}

/// Puts `to` in an import slot; what was there comes back.
///
/// # Safety
/// `slot` is one of [`import_slot`], and `to` has the signature of its function.
pub unsafe fn set_slot(slot: *mut usize, to: usize) -> Option<usize> {
    unsafe {
        let mut old = 0;
        if VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old) == 0 {
            return None;
        }
        let was = slot.read();
        ORIGINAL.compare_exchange(0, was, Ordering::AcqRel, Ordering::Acquire).ok();
        // An aligned pointer: other threads see the one or the other.
        (*(slot as *const AtomicUsize)).store(to, Ordering::Release);
        VirtualProtect(slot as *const c_void, 8, old, &mut old);
        Some(was)
    }
}

/// Starts reading controllers, if the program asks XInput for them.
pub fn install() {
    // SAFETY: the slot of that function, and one of its signature.
    let done = import_slot(c"XInputGetState").and_then(|slot| unsafe { set_slot(slot, get_state as *const () as usize) });
    match done {
        Some(_) => tracing::info!("controller ready: LB + View opens the menu"),
        None => tracing::warn!("the runner does not read Xbox controllers in a way we know: keyboard only"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lb_and_view_toggle_once_and_the_game_never_sees_the_rest() {
        let (mut p, now) = (Pad::new(), Instant::now());
        assert_eq!(p.step(LB, now, false), Event::None);
        assert_eq!(p.taken, 0, "LB alone is the game's");
        assert_eq!(p.step(LB | VIEW, now, false), Event::Toggle);
        assert_eq!(p.step(LB | VIEW, now, true), Event::None);
        assert_eq!(p.taken, LB | VIEW);
        assert_eq!(p.step(LB, now, true), Event::None, "no column change on letting go");
        assert_eq!(p.step(0, now, true), Event::None);
        assert_eq!(p.taken, 0);
    }

    #[test]
    fn shoulders_change_the_column_and_b_is_not_the_games_until_let_go() {
        let (mut p, now) = (Pad::new(), Instant::now());
        assert_eq!(p.step(RB, now, true), Event::Press(Key::Right, false));
        assert_eq!(p.step(RB, now + REPEAT_AFTER * 3, true), Event::None, "columns do not run on");
        assert_eq!(p.step(LB, now, true), Event::Press(Key::Left, false));
        assert_eq!(p.step(B, now, true), Event::Press(Key::Close, false));
        assert_eq!(p.step(B, now, false), Event::None);
        assert_eq!(p.taken, B, "closed, but still held");
        p.step(0, now, false);
        assert_eq!(p.step(B, now, false), Event::None);
        assert_eq!(p.taken, 0, "the next press is the game's");
    }

    #[test]
    fn a_held_direction_repeats_and_other_buttons_stay_the_games() {
        const Y: u16 = 0x8000;
        let (mut p, now) = (Pad::new(), Instant::now());
        assert_eq!(p.step(DOWN | Y, now, true), Event::Press(Key::Down, false));
        assert_eq!(p.taken, DOWN);
        assert_eq!(p.step(DOWN, now + REPEAT_AFTER / 2, true), Event::None);
        assert_eq!(p.step(DOWN, now + REPEAT_AFTER, true), Event::Press(Key::Down, true));
        assert_eq!(p.step(DOWN, now + REPEAT_AFTER, true), Event::None);
        assert_eq!(p.step(DOWN, now + REPEAT_AFTER + REPEAT_EVERY, true), Event::Press(Key::Down, true));
        assert_eq!(p.step(0, now + REPEAT_AFTER * 5, true), Event::None);
    }
}
