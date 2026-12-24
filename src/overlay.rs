//! The menu on the screen: windows of our own over the game's, and a keyboard hook.
//!
//! The windows are click-through and never take the focus, so the game stays in front and
//! keeps running. The hook sees keys before the game does: the menu's own key, and while the
//! menu is open the keys that move in it, go no further. All other keys reach the game.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, ClientToScreen};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::{self, Canvas};
use crate::config::Config;
use crate::menu::{Key, Menu};

/// The class of the game's own window, which it registers itself.
const GAME_CLASS: &str = "sgaWindowClass";
const MESSAGE_TIME: Duration = Duration::from_secs(6);
/// Between two looks at the game's window, the messages and the state shown.
const LOOK_MS: u32 = 50;

static MESSAGES: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

/// Shows a message over the game for a few seconds. From any thread.
pub fn show_message(title: String, body: String) {
    MESSAGES.lock().unwrap_or_else(|e| e.into_inner()).push_back((title, body));
}

/// The game's window in this process, once there is one.
pub fn game_window() -> Option<usize> {
    unsafe extern "system" fn look(hwnd: HWND, found: LPARAM) -> i32 {
        // SAFETY: a window being listed, buffers with their lengths, and `found` from below.
        unsafe {
            let mut process = 0;
            GetWindowThreadProcessId(hwnd, &mut process);
            let mut name = [0u16; 64];
            let n = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            if process != GetCurrentProcessId() || IsWindowVisible(hwnd) == 0 || String::from_utf16_lossy(&name[..n]) != GAME_CLASS {
                return 1;
            }
            *(found as *mut usize) = hwnd as usize;
            0
        }
    }
    let mut found = 0usize;
    // SAFETY: the callback writes to `found` during this call only.
    unsafe { EnumWindows(Some(look), &raw mut found as LPARAM) };
    (found != 0).then_some(found)
}

// For the hook, which Windows calls with nothing of ours.
static GAME: AtomicUsize = AtomicUsize::new(0);
static MENU_KEY: AtomicU32 = AtomicU32::new(0);
static KEYBOARD: Mutex<Keyboard> = Mutex::new(Keyboard { menu: None, taken: [0; 4] });
/// Our thread's message window for `WM_APP`: the menu changed.
static MENU_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Whether the game is the window in front.
pub fn in_front() -> bool {
    let game = GAME.load(Ordering::Acquire);
    // SAFETY: a plain query.
    game != 0 && unsafe { GetForegroundWindow() } as usize == game
}

pub fn is_open() -> bool {
    KEYBOARD.lock().unwrap_or_else(|e| e.into_inner()).menu.as_ref().is_some_and(|m| m.open)
}

/// A menu key from a controller, or none for the buttons that open and close the menu.
pub fn pad_input(key: Option<Key>, held: bool) {
    let mut keyboard = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner());
    let menu = keyboard.menu.get_or_insert_default();
    menu.pad = true;
    match key {
        Some(key) => menu.key(key, held),
        None => menu.toggle_open(),
    }
    drop(keyboard);
    // SAFETY: a message with nothing in it; without a window it goes to no one.
    unsafe { PostMessageW(MENU_WINDOW.load(Ordering::Acquire) as HWND, WM_APP, 0, 0) };
}

struct Keyboard {
    menu: Option<Menu>,
    /// Keys whose press the game did not get, by bit: it must not get their release either.
    taken: [u64; 4],
}

impl Keyboard {
    /// Whether the key is ours, and whether the menu changed with it.
    fn event(&mut self, vk: u32, down: bool, menu_key: u32) -> (bool, bool) {
        let (word, bit) = ((vk as usize / 64) % 4, 1u64 << (vk % 64));
        let held = self.taken[word] & bit != 0;
        if !down {
            self.taken[word] &= !bit;
            return (held, false);
        }
        let menu = self.menu.get_or_insert_default();
        if vk == menu_key {
            self.taken[word] |= bit;
            if !held {
                menu.pad = false;
                menu.toggle_open();
            }
            return (true, !held);
        }
        match Key::from_virtual(vk) {
            Some(key) if menu.open => {
                menu.pad = false;
                menu.key(key, held);
                self.taken[word] |= bit;
                (true, true)
            }
            // Closed with it still down: its repeats are not the game's either.
            _ => (held, false),
        }
    }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the arguments are those of a low-level keyboard hook.
    unsafe {
        let game = GAME.load(Ordering::Acquire) as HWND;
        if code == HC_ACTION as i32 {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            // A release counts wherever the focus is by now.
            if !down || GetForegroundWindow() == game {
                let mut keyboard = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner());
                let (ours, changed) = keyboard.event(info.vkCode, down, MENU_KEY.load(Ordering::Relaxed));
                drop(keyboard);
                if changed {
                    PostMessageW(MENU_WINDOW.load(Ordering::Acquire) as HWND, WM_APP, 0, 0);
                }
                if ours {
                    return 1;
                }
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }
}

/// A click-through window that shows a canvas.
struct Layer {
    hwnd: HWND,
    shown: bool,
}

impl Layer {
    fn new() -> Option<Self> {
        let class: Vec<u16> = "LemonadeOverlay\0".encode_utf16().collect();
        // SAFETY: a plain window class and window of this thread.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            // The second time it is registered already.
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: instance, lpszClassName: class.as_ptr(), ..std::mem::zeroed() });
            let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
            let hwnd = CreateWindowExW(
                style, class.as_ptr(), std::ptr::null(), WS_POPUP, 0, 0, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(), instance,
                std::ptr::null(),
            );
            (!hwnd.is_null()).then_some(Self { hwnd, shown: false })
        }
    }

    fn show(&mut self, canvas: &Canvas, x: i32, y: i32) {
        let (to, from) = (POINT { x, y }, POINT { x: 0, y: 0 });
        let size = SIZE { cx: canvas.width, cy: canvas.height };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        // SAFETY: our window and the canvas's own device context.
        let ok = unsafe { UpdateLayeredWindow(self.hwnd, std::ptr::null_mut(), &to, &size, canvas.dc, &from, 0, &blend, ULW_ALPHA) };
        if ok == 0 && !self.shown {
            tracing::warn!("the menu cannot be drawn: {}", std::io::Error::last_os_error());
        }
        self.raise();
        self.shown = true;
    }

    /// In front again: a full-screen game keeps putting itself on top.
    fn raise(&self) {
        // SAFETY: our window.
        unsafe { SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            // SAFETY: our window.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
    }
}

/// The game's picture on the screen, or none if the game is not in front.
fn game_area(game: HWND) -> Option<RECT> {
    // SAFETY: queries of a window that may be gone, which then fail.
    unsafe {
        if GetForegroundWindow() != game || IsIconic(game) != 0 {
            return None;
        }
        let mut r = RECT::default();
        let mut at = POINT { x: 0, y: 0 };
        if GetClientRect(game, &mut r) == 0 || ClientToScreen(game, &mut at) == 0 || r.right < 200 || r.bottom < 200 {
            return None;
        }
        Some(RECT { left: at.x, top: at.y, right: at.x + r.right, bottom: at.y + r.bottom })
    }
}

/// Everything the picture of the menu depends on.
#[derive(PartialEq)]
struct Shown {
    menu: Menu,
    status: crate::Status,
    /// Bits of the switches that are on.
    on: u32,
    area: [i32; 4],
}

/// Runs the menu until the process ends.
pub fn run(mut game: usize, config: &Config) {
    GAME.store(game, Ordering::Release);
    MENU_KEY.store(config.key, Ordering::Release);
    // SAFETY: this thread's own setting, then plain windows and a hook of this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let (Some(mut menu_layer), Some(mut message_layer)) = (Layer::new(), Layer::new()) else {
        tracing::error!("no window for the menu: {}", std::io::Error::last_os_error());
        return;
    };
    MENU_WINDOW.store(menu_layer.hwnd as isize, Ordering::Release);
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), GetModuleHandleW(std::ptr::null()), 0) };
    if hook.is_null() {
        tracing::error!("no keyboard hook, so no menu: {}", std::io::Error::last_os_error());
        return;
    }
    let key = format!("F{}", config.key - 0x6F);
    tracing::info!("menu ready: {key} opens it");
    unsafe { SetTimer(menu_layer.hwnd, 1, LOOK_MS, None) };

    let mut last: Option<Shown> = None;
    let mut message_until: Option<Instant> = None;
    let mut looks = 0u32;
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        if msg.message != WM_TIMER && msg.message != WM_APP {
            unsafe { DispatchMessageW(&msg) };
            continue;
        }
        looks = looks.wrapping_add(1);
        // The game may make its window anew.
        if looks.is_multiple_of(10) && unsafe { IsWindow(game as HWND) } == 0 && let Some(new) = game_window() {
            game = new;
            GAME.store(game, Ordering::Release);
        }
        let Some(area) = game_area(game as HWND) else {
            // Behind another window: out of its way, and as it was when the game is back.
            menu_layer.hide();
            message_layer.hide();
            last = None;
            continue;
        };
        let scale = ((area.bottom - area.top) as f32 / 1080.0).clamp(0.6, 3.0) * config.size;
        let margin = (32.0 * scale) as i32;

        let menu = KEYBOARD.lock().unwrap_or_else(|e| e.into_inner()).menu.clone().unwrap_or_default();
        if menu.open {
            let now = Shown {
                menu,
                status: crate::status(),
                on: crate::state::switches(),
                area: [area.left, area.top, area.right, area.bottom],
            };
            if last.as_ref() != Some(&now) {
                let picture = canvas::draw_menu(&now.menu, now.status, &key, scale);
                menu_layer.show(&picture, area.left + margin, area.top + margin);
                last = Some(now);
            } else if looks.is_multiple_of(10) {
                menu_layer.raise();
            }
        } else {
            menu_layer.hide();
            last = None;
        }

        if message_until.is_none_or(|until| Instant::now() >= until) {
            let next = MESSAGES.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            if let Some((title, body)) = next {
                let picture = canvas::draw_message(&title, &body, scale);
                message_layer.show(&picture, (area.left + area.right - picture.width) / 2, area.top + margin);
                message_until = Some(Instant::now() + MESSAGE_TIME);
            } else if message_until.take().is_some() {
                message_layer.hide();
            }
        }
    }
    unsafe { UnhookWindowsHookEx(hook) };
}

#[cfg(test)]
mod tests {
    use super::*;

    const F8: u32 = 0x77;
    const DOWN: u32 = 0x28;
    const W: u32 = 0x57;

    fn keyboard() -> Keyboard {
        Keyboard { menu: None, taken: [0; 4] }
    }

    #[test]
    fn the_menu_key_opens_once_however_long_it_is_held() {
        let mut k = keyboard();
        assert_eq!(k.event(F8, true, F8), (true, true));
        assert_eq!(k.event(F8, true, F8), (true, false));
        assert!(k.menu.as_ref().unwrap().open);
        assert_eq!(k.event(F8, false, F8), (true, false));
        assert_eq!(k.event(F8, true, F8), (true, true));
        assert!(!k.menu.as_ref().unwrap().open);
    }

    #[test]
    fn the_game_gets_whole_key_presses_or_nothing() {
        let mut k = keyboard();
        assert_eq!(k.event(DOWN, true, F8), (false, false), "closed: the game's");
        k.event(F8, true, F8);
        assert_eq!(k.event(DOWN, false, F8), (false, false), "its release too, though the menu is open now");
        assert_eq!(k.event(W, true, F8), (false, false), "walking goes on");
        assert_eq!(k.event(DOWN, true, F8), (true, true));
        k.event(F8, false, F8);
        k.event(F8, true, F8);
        assert_eq!(k.event(DOWN, true, F8), (true, false), "still held as the menu closed");
        assert_eq!(k.event(DOWN, false, F8), (true, false));
        assert_eq!(k.event(DOWN, true, F8), (false, false));
    }
}
