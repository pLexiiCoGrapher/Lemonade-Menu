//! A stand-in for the runner, to test the mod without the game.
//!
//! `host <lemonade.dll> [<game image>]` loads the mod as a runner does, maps the prepared game
//! image if there is one (it has no entry point: none of its code runs), and opens a window
//! of the game's class. It then presses the menu's keys, but only while that window is in
//! front, then those of a make-believe controller, and checks what the game would see and what the hooks do. `menu.bmp` is what the
//! screen shows of the window.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use std::sync::atomic::{AtomicU16, Ordering};

use lemonade::{pad, title};
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, keybd_event};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        // What the game would get.
        WM_KEYDOWN => println!("game got key {w:#x}"),
        WM_TIMER => std::process::exit(0),
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn load(path: &str) -> usize {
    let wide: Vec<u16> = Path::new(path).as_os_str().encode_wide().chain([0]).collect();
    let module = unsafe { LoadLibraryW(wide.as_ptr()) } as usize;
    assert_ne!(module, 0, "{path}: {}", std::io::Error::last_os_error());
    module
}

/// Buttons of the make-believe controller.
static BUTTONS: AtomicU16 = AtomicU16::new(0);

unsafe extern "system" fn fake_pad(slot: u32, state: *mut XINPUT_STATE) -> u32 {
    if slot != 0 {
        return 1167;
    }
    unsafe {
        *state = std::mem::zeroed();
        (*state).Gamepad.wButtons = BUTTONS.load(Ordering::Relaxed);
    }
    0
}

/// Presses buttons on the controller and says what the game would read meanwhile.
fn pad_press(buttons: u16) -> u16 {
    let read = || unsafe {
        let mut state = std::mem::zeroed();
        XInputGetState(0, &mut state);
        state.Gamepad.wButtons
    };
    BUTTONS.store(buttons, Ordering::Relaxed);
    read();
    let seen = read();
    BUTTONS.store(0, Ordering::Relaxed);
    read();
    seen
}

fn main() {
    let slot = pad::import_slot(c"XInputGetState").expect("this program imports it");
    unsafe { pad::set_slot(slot, fake_pad as *const () as usize) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    load(&args[0]);
    let base = args.get(1).map(|image| load(image));
    std::thread::sleep(std::time::Duration::from_millis(600));
    if let Some(base) = base {
        assert_eq!(jumps(base), 0, "the mod must wait for the game's window");
        runner_hook(base);
    }
    unsafe {
        let class: Vec<u16> = "sgaWindowClass\0".encode_utf16().collect();
        let instance = GetModuleHandleW(std::ptr::null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window), hInstance: instance, lpszClassName: class.as_ptr(),
            hbrBackground: CreateSolidBrush(0x0060_4830), ..std::mem::zeroed()
        });
        let hwnd = CreateWindowExW(
            0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 60, 1280, 800, std::ptr::null_mut(),
            std::ptr::null_mut(), instance, std::ptr::null(),
        );
        SetForegroundWindow(hwnd);
        SetTimer(hwnd, 1, 9000, None);
        let hwnd = hwnd as usize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            if let Some(base) = base {
                println!("hooked {} of 11", jumps(base));
                println!("tick through every hook: {}", tick(base, 41));
            }
            // F8, Enter on the first switch, W, down.
            let pressed = [0x77, 0x0D, 0x57, 0x28].iter().all(|&vk| press(hwnd, vk));
            println!("keys pressed: {pressed}");
            std::thread::sleep(std::time::Duration::from_millis(400));
            shot(hwnd, "menu.bmp");
            if let Some(base) = base {
                println!("tick with a cheat on and no player: {}", tick(base, 41));
            }
            let closed = press(hwnd, 0x77) && press(hwnd, 0x28);
            println!("closed, then down: {closed}");
            println!("controller, closed: game reads A as {:#x}", pad_press(pad::A));
            println!("LB + View opens: game reads {:#x}", pad_press(pad::LB | pad::VIEW));
            println!("RB, down, down: game reads {:#x} {:#x} {:#x}", pad_press(pad::RB), pad_press(pad::DOWN), pad_press(pad::DOWN));
            println!("Y with the menu open: game reads {:#x}", pad_press(0x8000));
            std::thread::sleep(std::time::Duration::from_millis(300));
            shot(hwnd, "pad.bmp");
            println!("B closes: game reads {:#x}, then A as {:#x}", pad_press(pad::B), pad_press(pad::A));
            std::thread::sleep(std::time::Duration::from_millis(200));
            std::process::exit(0);
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}

fn jumps(base: usize) -> usize {
    let c = title::CHEATS;
    [
        c.can_take_damage, c.apply_stat_bar_delta, c.set_stat_bar_value, c.is_infinite_stamina, c.update_stat_bar,
        c.set_wanted_level, c.mark_cheat_used, c.dent_vehicle_on_contact, c.dent_vehicle, c.break_vehicle_part, title::INGAME_TICK,
    ]
    .iter()
    .filter(|f| unsafe { *((base + f.rva) as *const u8) } == 0xE9)
    .count()
}

/// The runner's own hook of the game's frame, which leads to `frame` here.
fn runner_hook(base: usize) {
    unsafe {
        let at = base + title::INGAME_TICK.rva;
        let relay = (1..0x4000)
            .map(|k| VirtualAlloc((base - k * 0x1_0000) as *const _, 0x1000, 0x3000, PAGE_EXECUTE_READWRITE) as usize)
            .find(|&p| p != 0)
            .expect("room near the image");
        std::ptr::copy_nonoverlapping([0xFFu8, 0x25, 0, 0, 0, 0].as_ptr(), relay as *mut u8, 6);
        ((relay + 6) as *mut usize).write_unaligned(frame as *const () as usize);
        let mut old = 0;
        assert_ne!(VirtualProtect(at as *const _, 5, PAGE_EXECUTE_READWRITE, &mut old), 0);
        *(at as *mut u8) = 0xE9;
        ((at + 1) as *mut i32).write_unaligned((relay as i64 - (at + 5) as i64) as i32);
        VirtualProtect(at as *const _, 5, old, &mut old);
    }
}

extern "system" fn frame(state: usize) -> usize {
    state + 1
}

/// One frame, called where the game calls it.
fn tick(base: usize, state: usize) -> usize {
    let f: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + title::INGAME_TICK.rva) };
    f(state)
}

fn press(hwnd: usize, vk: u8) -> bool {
    unsafe {
        if GetForegroundWindow() as usize != hwnd {
            return false;
        }
        keybd_event(vk, 0, 0, 0);
        std::thread::sleep(std::time::Duration::from_millis(40));
        keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        std::thread::sleep(std::time::Duration::from_millis(80));
        true
    }
}

/// What the screen shows inside our window.
fn shot(hwnd: usize, file: &str) {
    unsafe {
        let hwnd = hwnd as HWND;
        let (mut r, mut at) = (std::mem::zeroed(), std::mem::zeroed());
        GetClientRect(hwnd, &mut r);
        ClientToScreen(hwnd, &mut at);
        let (screen, dc) = (GetDC(std::ptr::null_mut()), CreateCompatibleDC(std::ptr::null_mut()));
        let bitmap = CreateCompatibleBitmap(screen, r.right, r.bottom);
        SelectObject(dc, bitmap);
        BitBlt(dc, 0, 0, r.right, r.bottom, screen, at.x, at.y, SRCCOPY);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: r.right, biHeight: -r.bottom, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut pixels = vec![0u8; (r.right * r.bottom * 4) as usize];
        GetDIBits(dc, bitmap, 0, r.bottom as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        let mut out = b"BM".to_vec();
        out.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        for v in [54, 40, r.right as u32, (-r.bottom) as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&[1, 0, 32, 0]);
        out.extend_from_slice(&[0; 24]);
        out.extend_from_slice(&pixels);
        std::fs::write(file, out).unwrap();
    }
}