//! Detours: our code in place of a game function, which stays callable.
//!
//! ```text
//! function:  jmp relay              ; E9 rel32, over its first instructions
//! relay:     jmp [rip+0]; <hook>    ; FF 25 00000000, imm64
//! original:  <the instructions the jump displaced>
//!            jmp [rip+0]; <function + their length>
//! ```
//!
//! From VODKA's `larp-loader` (GPL-3.0-or-later), with two differences. The game is already
//! running, so the jumps are written while every other thread is stopped and none of them is
//! inside the bytes that change. And a function another mod or the runner has already hooked
//! starts with a jump: ours then replaces that jump, and "the original" is where it led.

use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Wdk::Foundation::NtClose;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, FlushInstructionCache, GetThreadContext};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetThreadId, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

use crate::title::Function;

/// `jmp [rip+0]`, followed by the address.
const JUMP: [u8; 6] = [0xFF, 0x25, 0, 0, 0, 0];
const JUMP_LEN: usize = JUMP.len() + 8;
/// A five-byte jump can end inside an instruction of up to fifteen.
const MAX_DISPLACED: usize = 19;
const SLOT: usize = (JUMP_LEN + MAX_DISPLACED + JUMP_LEN).next_multiple_of(16);
const PAGE: usize = 0x1000;
/// Most threads stopped at once.
const MAX_THREADS: usize = 4096;
/// `CONTEXT_CONTROL` of x64: the registers with the instruction pointer.
const CONTEXT_CONTROL: u32 = 0x0010_0001;

#[derive(Debug)]
pub enum DetourError {
    Length(&'static str, usize),
    OtherCode(&'static str, usize),
    NoRoom,
    Reach(&'static str),
    Protect(usize),
    /// Threads would not leave the code, or could not be stopped.
    Busy,
}

impl std::fmt::Display for DetourError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length(name, n) => write!(f, "{name}: a jump cannot displace {n} bytes"),
            Self::OtherCode(name, at) => write!(f, "{name} at {at:#x} is not the code the hook was written for"),
            Self::NoRoom => write!(f, "no free memory near the game"),
            Self::Reach(name) => write!(f, "{name} is out of reach of a jump"),
            Self::Protect(at) => write!(f, "the code at {at:#x} cannot be made writable"),
            Self::Busy => write!(f, "the game's threads could not be stopped outside the code to change"),
        }
    }
}

impl std::error::Error for DetourError {}

/// Name, function, our code, and where to keep what to call for the function as it was.
pub type Hook<'a> = (&'static str, Function, usize, &'a AtomicUsize);

/// One prepared write over a function's first bytes.
struct Write {
    at: usize,
    new: [u8; MAX_DISPLACED],
    len: usize,
    /// The protection to give back.
    old: u32,
}

/// Writable pages within reach of a 32-bit jump of `base`, leaked: the game runs code there.
fn near(base: usize, len: usize) -> Option<usize> {
    const GRANULE: usize = 0x1_0000;
    let below = base & !(GRANULE - 1);
    (1..1usize << 14).find_map(|k| {
        let at = below.checked_sub(len.next_multiple_of(GRANULE) + k * GRANULE)?;
        // SAFETY: a fresh allocation at a free address, or null.
        let p = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        (!p.is_null()).then_some(p as usize)
    })
}

/// Puts every hook in place, or none. The functions are checked first, then all jumps are
/// written in one go.
///
/// # Safety
/// Each function's `entry` is whole instructions that no branch targets, with no relative
/// branch among them, and each hook has the signature of its function.
pub unsafe fn place(base: usize, hooks: &[Hook]) -> Result<(), DetourError> {
    let page_len = (hooks.len() * SLOT).next_multiple_of(PAGE);
    let mut slots: Vec<u8> = vec![0xCC; page_len];
    let mut writes: Vec<Write> = Vec::with_capacity(hooks.len());
    let mut originals: Vec<usize> = Vec::with_capacity(hooks.len());

    // What is there now: the code we know, or someone's jump over it.
    for &(name, f, ..) in hooks {
        let len = f.entry.len();
        if !(5..=MAX_DISPLACED).contains(&len) || f.rip_relative.iter().any(|&at| at + 4 > len) {
            return Err(DetourError::Length(name, len));
        }
        // SAFETY: inside the mapped image, whose build was checked.
        let now = unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, len) };
        if now != f.entry && now[0] != 0xE9 {
            return Err(DetourError::OtherCode(name, base + f.rva));
        }
    }

    let page = near(base, page_len).ok_or(DetourError::NoRoom)?;
    for (i, &(name, f, hook, _)) in hooks.iter().enumerate() {
        let (target, len) = (base + f.rva, f.entry.len());
        let relay = page + i * SLOT;
        let copy = relay + JUMP_LEN;
        // SAFETY: as above.
        let now = unsafe { std::slice::from_raw_parts(target as *const u8, len) };

        let mut code = Vec::with_capacity(SLOT);
        code.extend_from_slice(&JUMP);
        code.extend_from_slice(&(hook as u64).to_le_bytes());
        let hooked = now[0] == 0xE9;
        if hooked {
            let rel = i32::from_le_bytes(now[1..5].try_into().expect("four bytes"));
            originals.push((target + 5).wrapping_add_signed(rel as isize));
            tracing::info!("{name} is already hooked: ours goes in front");
        } else {
            code.extend_from_slice(f.entry);
            for &at in f.rip_relative {
                // The operand is where it was; the instruction is not.
                let field = JUMP_LEN + at;
                let old = i32::from_le_bytes(code[field..field + 4].try_into().expect("four bytes"));
                let aimed = (target + at + 4).wrapping_add_signed(old as isize);
                let new = i32::try_from(aimed as i64 - (copy + at + 4) as i64).map_err(|_| DetourError::Reach(name))?;
                code[field..field + 4].copy_from_slice(&new.to_le_bytes());
            }
            code.extend_from_slice(&JUMP);
            code.extend_from_slice(&((target + len) as u64).to_le_bytes());
            originals.push(copy);
        }
        slots[i * SLOT..][..code.len()].copy_from_slice(&code);

        let jump = i32::try_from(relay as i64 - (target + 5) as i64).map_err(|_| DetourError::Reach(name))?;
        let mut new = [0xCC; MAX_DISPLACED];
        new[0] = 0xE9;
        new[1..5].copy_from_slice(&jump.to_le_bytes());
        // Over another's jump, only the jump changes.
        writes.push(Write { at: target, new, len: if hooked { 5 } else { len }, old: 0 });
    }

    // SAFETY: our own pages, not in use yet.
    unsafe {
        std::ptr::copy_nonoverlapping(slots.as_ptr(), page as *mut u8, slots.len());
        let mut old = 0;
        if VirtualProtect(page as *const _, page_len, PAGE_EXECUTE_READ, &mut old) == 0 {
            return Err(DetourError::Protect(page));
        }
        FlushInstructionCache(GetCurrentProcess(), page as *const _, page_len);
    }
    // Before any thread can reach a hook.
    for (&(.., original), &to) in hooks.iter().zip(&originals) {
        original.store(to, Ordering::Release);
    }

    let mut threads: Vec<HANDLE> = Vec::with_capacity(MAX_THREADS);
    for _ in 0..200 {
        // SAFETY: nothing allocates or takes a lock until the threads run again.
        match unsafe { with_threads_stopped(&mut threads, &mut writes) } {
            Attempt::Done(result) => return result,
            Attempt::Again => std::thread::sleep(std::time::Duration::from_millis(2)),
        }
    }
    Err(DetourError::Busy)
}

enum Attempt {
    Done(Result<(), DetourError>),
    Again,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtGetNextThread(process: HANDLE, thread: HANDLE, access: u32, attributes: u32, flags: u32, next: *mut HANDLE) -> i32;
}

/// Stops every other thread, writes, and lets them go on.
///
/// # Safety
/// While the threads are stopped one of them may hold any lock of the process, the heap's
/// too: nothing between the first stop and the last resume may allocate, free or log.
unsafe fn with_threads_stopped(threads: &mut Vec<HANDLE>, writes: &mut [Write]) -> Attempt {
    const ACCESS: u32 = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_LIMITED_INFORMATION;
    #[repr(align(16))]
    struct Aligned(CONTEXT);

    unsafe {
        let (process, me) = (GetCurrentProcess(), GetCurrentThreadId());
        let mut outside = true;
        let mut previous: HANDLE = std::ptr::null_mut();
        let mut mine: HANDLE = std::ptr::null_mut();
        // In order of creation: a thread made while we walk is found at the end.
        loop {
            let mut next: HANDLE = std::ptr::null_mut();
            if NtGetNextThread(process, previous, ACCESS, 0, 0, &mut next) < 0 {
                break;
            }
            previous = next;
            if GetThreadId(next) == me {
                mine = next;
                continue;
            }
            // One that has just ended cannot be stopped, and needs no stopping.
            if threads.len() == threads.capacity() {
                outside = false;
                NtClose(next);
                break;
            }
            let stopped = SuspendThread(next) != u32::MAX;
            threads.push(next);
            if !stopped {
                continue;
            }
            let mut context = Aligned(std::mem::zeroed());
            context.0.ContextFlags = CONTEXT_CONTROL;
            // Reading the registers also waits until the thread has really stopped.
            if GetThreadContext(next, &mut context.0) != 0 {
                let rip = context.0.Rip as usize;
                outside &= !writes.iter().any(|w| rip > w.at && rip < w.at + w.len);
            }
        }

        let result = if outside { write_all(writes) } else { Ok(()) };

        for &thread in threads.iter() {
            ResumeThread(thread);
        }
        // All running again: from here on the heap is safe to use.
        for thread in threads.drain(..) {
            NtClose(thread);
        }
        if !mine.is_null() {
            NtClose(mine);
        }
        if outside { Attempt::Done(result) } else { Attempt::Again }
    }
}

/// Makes every place writable first, so that a refusal leaves the code untouched.
unsafe fn write_all(writes: &mut [Write]) -> Result<(), DetourError> {
    unsafe {
        let mut failed = None;
        let mut opened = 0;
        for w in writes.iter_mut() {
            if VirtualProtect(w.at as *const _, w.len, PAGE_EXECUTE_READWRITE, &mut w.old) == 0 {
                failed = Some(w.at);
                break;
            }
            opened += 1;
        }
        if failed.is_none() {
            for w in writes.iter() {
                std::ptr::copy_nonoverlapping(w.new.as_ptr(), w.at as *mut u8, w.len);
            }
        }
        // In reverse: two functions may share a page, whose own protection the first one saw.
        for w in writes[..opened].iter().rev() {
            let mut ignored = 0;
            VirtualProtect(w.at as *const _, w.len, w.old, &mut ignored);
            FlushInstructionCache(GetCurrentProcess(), w.at as *const _, w.len);
        }
        failed.map_or(Ok(()), |at| Err(DetourError::Protect(at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `mov eax, ecx; add eax, 1; nop...; ret`, five bytes at its entry.
    const CODE: [u8; 9] = [0x89, 0xC8, 0x83, 0xC0, 0x01, 0x90, 0x90, 0x90, 0xC3];
    const F: Function = Function { rva: 0x20, entry: &[0x89, 0xC8, 0x83, 0xC0, 0x01], rip_relative: &[] };

    fn code_page() -> usize {
        // SAFETY: a page of our own with a function in it.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(p, 0);
            std::ptr::copy_nonoverlapping(CODE.as_ptr(), (p + F.rva) as *mut u8, CODE.len());
            p
        }
    }

    static ORIG: AtomicUsize = AtomicUsize::new(0);
    static OUTER: AtomicUsize = AtomicUsize::new(0);

    fn call(at: usize, n: u32) -> u32 {
        // SAFETY: the function of `code_page`, or a hook of its signature.
        let f: extern "system" fn(u32) -> u32 = unsafe { std::mem::transmute(at) };
        f(n)
    }
    extern "system" fn tenfold(n: u32) -> u32 {
        call(ORIG.load(Ordering::Acquire), n) * 10
    }
    extern "system" fn plus_half_thousand(n: u32) -> u32 {
        call(OUTER.load(Ordering::Acquire), n) + 500
    }

    #[test]
    fn a_hook_goes_in_while_the_function_runs_and_another_goes_in_front() {
        let base = code_page();
        let at = base + F.rva;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Threads that are always in the function, and always in the heap.
        let busy: Vec<_> = (0..8)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut calls = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let got = std::hint::black_box(Box::new(call(at, 4)));
                        assert!([5, 50, 550].contains(&*got), "{got}");
                        calls += 1;
                    }
                    calls
                })
            })
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(50));

        // SAFETY: whole instructions of a function of ours, hooks of its signature.
        unsafe { place(base, &[("f", F, tenfold as *const () as usize, &ORIG)]) }.unwrap();
        assert_eq!(call(at, 4), 50);
        unsafe { place(base, &[("f", F, plus_half_thousand as *const () as usize, &OUTER)]) }.unwrap();
        assert_eq!(call(at, 4), 550, "ours in front, the first hook behind it, then the function");

        std::thread::sleep(std::time::Duration::from_millis(50));
        stop.store(true, Ordering::Relaxed);
        for thread in busy {
            assert!(thread.join().unwrap() > 0);
        }
    }

    #[test]
    fn unknown_code_is_left_alone_and_so_is_everything_with_it() {
        static A: AtomicUsize = AtomicUsize::new(0);
        static B: AtomicUsize = AtomicUsize::new(0);
        let base = code_page();
        let wrong = Function { rva: 0x20, entry: &[0x89, 0xC8, 0x83, 0xC0, 0x02], rip_relative: &[] };
        let hook = tenfold as *const () as usize;
        // SAFETY: refused before anything is written.
        let result = unsafe { place(base, &[("good", F, hook, &A), ("bad", wrong, hook, &B)]) };
        assert!(matches!(result, Err(DetourError::OtherCode("bad", _))));
        assert_eq!(call(base + F.rva, 4), 5);
    }
}
