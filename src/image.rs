//! Finds the game's image in this process.

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::title::{BUILD, Build};

/// No other module comes near this: the game's image is about 185 MB.
const LARGE: u32 = 0x0600_0000;

/// Reads memory that may go away under us.
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    let mut n = 0;
    // SAFETY: the call checks the source; the buffer is ours.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const c_void, buf.as_mut_ptr().cast(), N, &mut n) };
    (ok != 0 && n == N).then_some(buf)
}

fn read_u32(at: usize) -> Option<u32> {
    read::<4>(at).map(u32::from_le_bytes)
}

/// The build of the image whose header is at `base`, if there is one.
fn build_at(base: usize) -> Option<Build> {
    if read::<2>(base)? != *b"MZ" {
        return None;
    }
    let nt = base + read_u32(base + 0x3C).filter(|&o| o < 0x1000)? as usize;
    if read::<4>(nt)? != *b"PE\0\0" {
        return None;
    }
    Some(Build { time_stamp: read_u32(nt + 8)?, size_of_image: read_u32(nt + 0x50)? })
}

/// Where the game is and which build: the one we know, else any image of its size.
pub fn find() -> Option<(usize, Build)> {
    let mut other = None;
    let mut at = 0usize;
    loop {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a query with a buffer of its size.
        if unsafe { VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) } == 0 {
            return other;
        }
        let base = info.BaseAddress as usize;
        if info.State == MEM_COMMIT && base == info.AllocationBase as usize && let Some(build) = build_at(base) {
            if build == BUILD {
                return Some((base, build));
            }
            if build.size_of_image >= LARGE {
                other = Some((base, build));
            }
        }
        at = base + info.RegionSize;
    }
}
