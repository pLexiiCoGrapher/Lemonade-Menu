//! Lemonade: a cheat menu for offline single player, opened with F8.
//!
//! It is a DLL a runner loads from its mods folder. It asks nothing of the runner: it finds
//! the game's image in the process by its header, waits for the game's window, puts its
//! hooks in the running game, and shows its menu in a window of its own over the game's.

#![cfg(windows)]

pub mod canvas;
mod cheats;
mod config;
pub mod detour;
pub mod image;
pub mod menu;
mod outfits;
pub mod overlay;
pub mod pad;
pub mod state;
pub mod title;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

/// Jenkins one-at-a-time over the lowercase name, as the game hashes names.
pub const fn joaat(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut h: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        h = h.wrapping_add(bytes[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// How far the mod has come, for the menu's status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Waiting,
    Ready,
    OtherBuild,
    Failed,
}

static STATUS: AtomicU8 = AtomicU8::new(Status::Waiting as u8);

pub fn status() -> Status {
    match STATUS.load(Ordering::Acquire) {
        0 => Status::Waiting,
        // The cheats can also go off later, after an error of their own.
        1 if state::is_hooked() => Status::Ready,
        2 => Status::OtherBuild,
        _ => Status::Failed,
    }
}

static MODULE: AtomicUsize = AtomicUsize::new(0);

/// A file beside the mod: `lemonade.log`, `lemonade.ini`.
fn beside(extension: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    // SAFETY: our own module and a buffer with its length.
    let n = unsafe { GetModuleFileNameW(MODULE.load(Ordering::Acquire) as HMODULE, buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])).with_extension(extension))
}

fn start_log() {
    let Some(file) = beside("log").and_then(|p| std::fs::File::create(p).ok()) else { return };
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_target(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::sync::Mutex::new(file))
        .try_init();
}

/// Tries to put the hooks in place: `None` while the game is not in memory yet.
pub fn install() -> Option<Status> {
    let (base, build) = image::find()?;
    let status = if build != title::BUILD {
        tracing::warn!(?build, known = ?title::BUILD, "this is another version of the game: the cheats stay off");
        Status::OtherBuild
    } else {
        match cheats::install(base) {
            Ok(()) => {
                tracing::info!(base = format_args!("{base:#x}"), "cheats ready");
                Status::Ready
            }
            Err(e) => {
                tracing::error!("the cheats stay off: {e}");
                Status::Failed
            }
        }
    };
    STATUS.store(status as u8, Ordering::Release);
    Some(status)
}

fn run() {
    start_log();
    tracing::info!("Lemonade {}", env!("CARGO_PKG_VERSION"));
    let config = config::load(beside("ini"));
    // The runner prepares the game's code before it starts the game, and compares it as it
    // does. The game's own window is the sign that all of that is over.
    let window = loop {
        if let Some(window) = overlay::game_window() {
            break window;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    tracing::info!("found the game's window");
    if install().is_none() {
        tracing::error!("the game's image is not in this process: the cheats stay off");
        STATUS.store(Status::OtherBuild as u8, Ordering::Release);
    }
    pad::install();
    overlay::run(window, &config);
}

/// # Safety
/// Called by the Windows loader alone.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module as usize, Ordering::Release);
        // SAFETY: our own module. The thread runs once the loader is done with us.
        unsafe { DisableThreadLibraryCalls(module) };
        let _ = std::thread::Builder::new().name("lemonade".into()).spawn(run);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::joaat;

    #[test]
    fn joaat_is_the_games() {
        assert_eq!(joaat("currency_cash"), 0x7C40_7083);
        assert_eq!(joaat("CURRENCY_CASH"), 0x7C40_7083);
    }
}
