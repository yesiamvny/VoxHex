// Getting text into the focused application: clipboard + a layout-correct
// synthetic Ctrl+V, then a generation-guarded clipboard restore.
//
// Notes learned the hard way elsewhere:
//  * SendInput must carry the scan code for the *foreground app's* keyboard
//    layout, or Chromium/Electron/VS Code ignore the chord.
//  * Never synthesise Ctrl+V while Shift/Alt/Win are physically down.
//  * Restore only if the clipboard still holds what we put there; if the user
//    copied something else in the meantime, leave it alone.
//  * If the user's clipboard must survive, delay the restore: apps read the
//    clipboard asynchronously after Ctrl+V.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MapVirtualKeyExW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const CF_UNICODETEXT: u32 = 13;

fn wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn set_clipboard(text: &str) -> Option<u32> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * 2;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            CloseClipboard();
            return None;
        }
        let p = GlobalLock(h);
        if p.is_null() {
            CloseClipboard();
            return None;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, p as *mut u8, bytes);
        GlobalUnlock(h);
        SetClipboardData(CF_UNICODETEXT, h);

        // Keep dictations out of Win+V history and cloud clipboard.
        for fmt in [
            "CanIncludeInClipboardHistory",
            "ExcludeClipboardContentFromMonitorProcessing",
        ] {
            let name: Vec<u16> = wide_z(fmt);
            let id = RegisterClipboardFormatW(name.as_ptr());
            if id != 0 {
                let flag = GlobalAlloc(GMEM_MOVEABLE, 4);
                if !flag.is_null() {
                    let fp = GlobalLock(flag);
                    if !fp.is_null() {
                        std::ptr::write_bytes(fp as *mut u8, 0, 4);
                        GlobalUnlock(flag);
                        SetClipboardData(id, flag);
                    }
                }
            }
        }

        CloseClipboard();
        Some(GetClipboardSequenceNumber())
    }
}

fn get_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let mut out = None;
        if !h.is_null() {
            let p = GlobalLock(h);
            if !p.is_null() {
                let ptr = p as *const u16;
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 1_000_000 {
                    len += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

fn key_input(scan: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: scan,
                dwFlags: KEYEVENTF_SCANCODE | if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn any_down(vks: &[u16]) -> bool {
    vks.iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 })
}

/// Wait until none of the chords that would corrupt Ctrl+V are held.
fn wait_for_clean_modifiers() {
    let blocked = [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN];
    let start = std::time::Instant::now();
    while any_down(&blocked) && start.elapsed() < std::time::Duration::from_millis(2000) {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

fn send_ctrl_v() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(hwnd, &mut pid);
        let layout = GetKeyboardLayout(tid);
        let scan_ctrl = MapVirtualKeyExW(VK_CONTROL as u32, MAPVK_VK_TO_VSC, layout) as u16;
        let scan_v = MapVirtualKeyExW(VK_V as u32, MAPVK_VK_TO_VSC, layout) as u16;
        if scan_ctrl == 0 || scan_v == 0 {
            return false;
        }
        let events = [
            key_input(scan_ctrl, false),
            key_input(scan_v, false),
            key_input(scan_v, true),
            key_input(scan_ctrl, true),
        ];
        let sent = SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
        sent as usize == events.len()
    }
}

/// Put text on the clipboard and nothing else: no Ctrl+V. This is the window's
/// Copy button, which must not type into whatever happens to have focus.
pub fn copy(text: &str) -> bool {
    set_clipboard(text).is_some()
}

/// Returns true when the text reached the clipboard.
pub fn deliver(text: &str, paste: bool, restore: bool) -> bool {
    let before_seq = unsafe { GetClipboardSequenceNumber() };
    let previous = if restore { get_clipboard_text() } else { None };

    let our_seq = match set_clipboard(text) {
        Some(s) => s,
        None => {
            crate::log::line("clipboard: set failed");
            return false;
        }
    };

    if !paste {
        return true;
    }

    wait_for_clean_modifiers();
    // Let the shell settle so the target app still owns the foreground.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let ok = send_ctrl_v();
    if !ok {
        crate::log::line("paste: SendInput refused (elevated target?) - text stays on clipboard");
        return true;
    }

    if let Some(prev) = previous {
        if prev == text {
            return true;
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            unsafe {
                // Only restore if nothing else touched the clipboard since.
                let now = GetClipboardSequenceNumber();
                if now == our_seq && now.wrapping_sub(before_seq) > 0 {
                    let _ = set_clipboard(&prev);
                }
            }
        });
    }
    true
}

pub fn foreground_window() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

pub fn focus_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let h = hwnd as *mut core::ffi::c_void;
        let ok = windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h);
        if ok != 0 {
            return true;
        }
        // Win32 may refuse; a brief Alt tap usually satisfies it.
        std::thread::sleep(std::time::Duration::from_millis(120));
        windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == h
    }
}

#[allow(dead_code)]
pub fn foreground_title() -> String {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowTextLengthW, GetWindowTextW,
        };
        let h = GetForegroundWindow();
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}
