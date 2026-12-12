// Global hold-to-talk via a low-level keyboard hook.
//
// The trigger key is swallowed while it is held so it does not leak into the
// application (no menu flicker while you talk). Two escape hatches keep it
// civil:
//   * a short tap (< hold_threshold_ms) is replayed, so the key still works
//     as a normal key press;
//   * if any other key is pressed while held (Alt+Tab and friends), the
//     suppressed key is replayed down, the dictation is cancelled, and the app
//     sees a normal key combination.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VK_CAPITAL, VK_ESCAPE, VK_LMENU,
    VK_RCONTROL, VK_RMENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, SetWindowsHookExW,
    TranslateMessage, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Clone, Copy, Debug)]
pub enum Event {
    HoldStart,
    HoldEnd,
    Cancel,
    /// The window's mic button. The session decides what it means: start when
    /// idle, stop when the UI started the session, ignore while the hotkey owns
    /// it (releasing the key is what ends that one).
    Toggle,
}

static TX: Mutex<Option<Sender<Event>>> = Mutex::new(None);
static HELD: AtomicBool = AtomicBool::new(false);
static LEAKED: AtomicBool = AtomicBool::new(false);
static TARGET_VK: AtomicU64 = AtomicU64::new(VK_RMENU as u64);
static THRESHOLD_MS: AtomicU64 = AtomicU64::new(220);
static EXTENDED: AtomicBool = AtomicBool::new(true);
static START: OnceLock<Instant> = OnceLock::new();
static DOWN_AT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    let s = START.get_or_init(Instant::now);
    s.elapsed().as_millis() as u64
}

fn emit(ev: Event) {
    if let Ok(g) = TX.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(ev);
        }
    }
}

fn inject(vk: u16, up: bool) {
    let mut flags = 0u32;
    if EXTENDED.load(Ordering::Relaxed) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    unsafe { keybd_event(vk as u8, 0, flags, 0) };
}

/// Replay a suppressed short tap. The key goes down and up inside a fake chord
/// with an unassigned virtual key, so Windows does not read the bare Alt as
/// "activate the menu bar" (the usual Alt-tap annoyance).
fn tap_replay(vk: u16) {
    const CHORD_BREAKER: u8 = 0xE8; // unassigned VK
    let mut extended = 0u32;
    if EXTENDED.load(Ordering::Relaxed) {
        extended = KEYEVENTF_EXTENDEDKEY;
    }
    unsafe {
        keybd_event(vk as u8, 0, extended, 0);
        keybd_event(CHORD_BREAKER, 0, 0, 0);
        keybd_event(CHORD_BREAKER, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(vk as u8, 0, extended | KEYEVENTF_KEYUP, 0);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code < 0 {
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }
    let msg = wparam as u32;
    let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
    let vk = kb.vkCode as u64;
    let target = TARGET_VK.load(Ordering::Relaxed);

    // Never react to our own synthesised key events.
    const LLKHF_INJECTED: u32 = 0x10;
    if kb.flags & LLKHF_INJECTED != 0 {
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }

    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

    // Esc while recording cancels, and still goes to the app.
    if vk == VK_ESCAPE as u64 && HELD.load(Ordering::Relaxed) {
        HELD.store(false, Ordering::Relaxed);
        if LEAKED.swap(false, Ordering::Relaxed) {
            inject(target as u16, true);
        }
        emit(Event::Cancel);
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }

    if vk == target {
        if is_down {
            if HELD.swap(true, Ordering::Relaxed) {
                return 1; // key repeat while held
            }
            DOWN_AT.store(now_ms(), Ordering::Relaxed);
            LEAKED.store(false, Ordering::Relaxed);
            emit(Event::HoldStart);
            return 1;
        }
        if is_up {
            if !HELD.load(Ordering::Relaxed) {
                return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
            }
            HELD.store(false, Ordering::Relaxed);
            let held = now_ms().saturating_sub(DOWN_AT.load(Ordering::Relaxed));
            let leaked = LEAKED.swap(false, Ordering::Relaxed);
            if leaked {
                // Combination already replayed the key down; finish it.
                inject(target as u16, true);
                emit(Event::Cancel);
                return 1;
            }
            if held < THRESHOLD_MS.load(Ordering::Relaxed) {
                // A normal tap: replay it so the key keeps its usual meaning.
                tap_replay(target as u16);
                emit(Event::Cancel);
            } else {
                emit(Event::HoldEnd);
            }
            return 1;
        }
    }

    if is_down && HELD.load(Ordering::Relaxed) && vk != target {
        // Some other key joined: this is a shortcut, not dictation.
        LEAKED.store(true, Ordering::Relaxed);
        inject(target as u16, false);
        emit(Event::Cancel);
        return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
    }

    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

fn vk_for(name: &str) -> Option<(u16, bool)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "right_alt" | "altgr" => Some((VK_RMENU, true)),
        "left_alt" => Some((VK_LMENU, false)),
        "right_ctrl" => Some((VK_RCONTROL, true)),
        "caps_lock" => Some((VK_CAPITAL, false)),
        _ => None,
    }
}

pub fn install(hold_key: &str, threshold_ms: u32, tx: Sender<Event>) {
    let (vk, extended) = vk_for(hold_key).unwrap_or((VK_RMENU, true));
    TARGET_VK.store(vk as u64, Ordering::Relaxed);
    EXTENDED.store(extended, Ordering::Relaxed);
    THRESHOLD_MS.store(threshold_ms as u64, Ordering::Relaxed);
    if let Ok(mut g) = TX.lock() {
        *g = Some(tx);
    }

    std::thread::Builder::new()
        .name("keyhook".into())
        .spawn(|| unsafe {
            let hook = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(hook_proc),
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()),
                0,
            );
            if hook.is_null() {
                crate::log::line("keyboard hook install failed");
                return;
            }
            crate::log::line("keyboard hook ready");
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .ok();
}
