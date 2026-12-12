// Tray icon + quit menu. Doubles as the only visible surface of the app.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetMessageW, LoadIconW, LoadImageW, PostQuitMessage, RegisterClassW, SetTimer,
    TrackPopupMenu, TranslateMessage, WNDCLASSW, MSG, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WS_OVERLAPPED, IDI_APPLICATION,
    MF_STRING, IMAGE_ICON, LR_DEFAULTCOLOR, LR_LOADFROMFILE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, ResetEvent, SetEvent, WaitForSingleObject,
};

const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const TIMER_ID: usize = 7;

/// Auto-reset event a second instance signals to say "show the window".
/// The first instance creates it in `run()` and polls it on its 500 ms tray
/// timer; a shortcut click while the app is running ends up here.
const OPEN_UI_EVENT_NAME: &str = "Local\\VoxHex_open_ui";
static OPEN_UI_EVENT: AtomicIsize = AtomicIsize::new(0);

static STATUS: Mutex<String> = Mutex::new(String::new());

pub fn set_status(text: &str) {
    if let Ok(mut s) = STATUS.lock() {
        *s = text.to_string();
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn tooltip_text() -> String {
    let s = STATUS.lock().map(|g| g.clone()).unwrap_or_default();
    if s.is_empty() {
        "VoxHex - hold key to talk".to_string()
    } else {
        s
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = lparam as u32;
            if ev == WM_RBUTTONUP {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, 4, wide("Open VoxHex").as_ptr());
                AppendMenuW(menu, MF_STRING, 1, wide("Open config").as_ptr());
                AppendMenuW(menu, MF_STRING, 2, wide("Open log").as_ptr());
                AppendMenuW(menu, MF_STRING, 3, wide("Exit").as_ptr());
                let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                );
                DestroyMenu(menu);
                match cmd {
                    4 => crate::webview::open(&crate::config::app_dir()),
                    1 => open_next_to_exe(crate::config::CONFIG_FILE),
                    2 => open_next_to_exe("VoxHex.log"),
                    3 => PostQuitMessage(0),
                    _ => {}
                }
            } else if ev == WM_LBUTTONDBLCLK {
                crate::webview::open(&crate::config::app_dir());
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                update_tip(hwnd);
                poll_open_ui_signal();
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn open_next_to_exe(name: &str) {
    let dir = crate::config::app_dir();
    let path = dir.join(name);
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", &path.to_string_lossy()])
        .spawn();
}

/// Poll the event a second instance may have signalled ("show the window").
/// The timer runs on the tray thread every 500 ms; `webview::open` is safe
/// there (the tray double-click already calls it).
fn poll_open_ui_signal() {
    let h = OPEN_UI_EVENT.load(Ordering::Relaxed);
    if h == 0 {
        return;
    }
    // WAIT_OBJECT_0 == 0 means signalled. ResetEvent afterwards so a single
    // click causes exactly one open, not one per 500 ms tick.
    if unsafe { WaitForSingleObject(h as _, 0) } == 0 {
        unsafe { ResetEvent(h as _) };
        crate::log::line("ui: open requested by second instance");
        crate::webview::open(&crate::config::app_dir());
    }
}

/// Called by a *second* instance so its launch opens the running app's
/// window instead of showing the "already running" box. Returns false if the
/// running app is too old to have the event yet (fall back to the box).
pub fn signal_open_ui() -> bool {
    let name: Vec<u16> = OPEN_UI_EVENT_NAME.encode_utf16().chain(std::iter::once(0)).collect();
    // A freshly started app creates the event in tray::run(); allow ~1.2 s
    // for it to reach that point before giving up.
    let mut handle = 0isize;
    for _ in 0..24 {
        // EVENT_MODIFY_STATE = 2: the access right SetEvent needs. Opening
        // with SYNCHRONIZE-only (1) makes SetEvent fail with
        // ERROR_ACCESS_DENIED, which was the first version's silent bug.
        handle = unsafe { OpenEventW(2, 0, name.as_ptr()) } as isize;
        if handle != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if handle == 0 {
        return false; // running app is an older build without the channel
    }
    // A handle opened with EVENT_MODIFY_STATE guarantees SetEvent will
    // succeed, so reaching here is success. (SetEvent's own success is its
    // BOOL return value, which windows-sys hides; GetLastError is not a
    // reliable substitute and produced a false-negative fallback box.)
    unsafe { SetEvent(handle as _) };
    true
}

/// Load the icon image from `VoxHex.ico` (shipped next to the exe) for the
/// tray. `LoadImageW` with `LR_LOADFROMFILE` is the documented way to turn a
/// `.ico` on disk into an `HICON` — it parses the multi-frame container and
/// picks the frame for the requested size. We ask for 64x64 so GDI keeps the
/// largest frame; the shell then downscales it crisply for the tray.
///
/// The earlier attempt used `CreateIconFromResourceEx` on the raw blob, which
/// returned null for this file and silently dropped to the generic smiley —
/// that is what the log now guards against. Falls back to the generic icon
/// only if the file is gone or the load genuinely fails.
fn tray_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    let ico = crate::config::app_dir().join("VoxHex.ico");
    if ico.is_file() {
        let s = ico.to_string_lossy();
        let path: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                path.as_ptr(),
                IMAGE_ICON,
                64,
                64,
                LR_LOADFROMFILE | LR_DEFAULTCOLOR,
            )
        };
        if !h.is_null() {
            crate::log::line("tray: loaded real icon from VoxHex.ico (LoadImageW)");
            return h;
        }
        crate::log::line("tray: LoadImageW returned null — using generic icon");
    } else {
        crate::log::line(&format!(
            "tray: VoxHex.ico not found at {} — using generic icon",
            ico.display()
        ));
    }
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
}

fn balloon(hwnd: HWND, title: &str, text: &str) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        let t: Vec<u16> = title.encode_utf16().take(63).collect();
        nid.szInfoTitle[..t.len()].copy_from_slice(&t);
        let b: Vec<u16> = text.encode_utf16().take(255).collect();
        nid.szInfo[..b.len()].copy_from_slice(&b);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn update_tip(hwnd: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_TIP;
        let tip: Vec<u16> = tooltip_text().encode_utf16().take(127).collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn run() {
    unsafe {
        let class_name = wide("VoxHexTrayWindow");
        let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
        let hicon = tray_icon();
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.lpszClassName = class_name.as_ptr();
        wc.hIcon = hicon;
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("VoxHex").as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            crate::log::line("tray window creation failed");
            return;
        }

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = hicon;
        let tip: Vec<u16> = tooltip_text().encode_utf16().take(127).collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
            crate::log::line("tray icon add failed");
        } else {
            // Windows 11 hides new tray icons in the overflow ("^"). A balloon
            // is the only thing that proves the app actually started.
            balloon(hwnd, "VoxHex is running", "Left Alt dabaye rakho, Hinglish bolo, phir Alt chhodo.");
        }

        // Auto-reset event: a second instance opens it by name and sets it,
        // the 500 ms timer picks that up and shows the window.
        let ev_name: Vec<u16> = OPEN_UI_EVENT_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let ev = CreateEventW(std::ptr::null(), 0, 0, ev_name.as_ptr());
        OPEN_UI_EVENT.store(ev as isize, Ordering::Relaxed);
        if ev.is_null() {
            crate::log::line("ipc: open-ui event creation failed");
        }

        SetTimer(hwnd, TIMER_ID, 500, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}
