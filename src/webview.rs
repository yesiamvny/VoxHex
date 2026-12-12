// VoxHex UI host: a real window that renders the design in `ui/`.
//
// There is no C++ toolchain on this machine and none is wanted, so WebView2 is
// driven without its static import library:
//
//   * `WebView2Loader.dll` (shipped next to the exe) is loaded with
//     LoadLibraryW and `CreateCoreWebView2EnvironmentWithOptions` is resolved
//     with GetProcAddress. Nothing is linked at compile time, so a missing
//     runtime is a log line instead of a link error.
//   * Interfaces are called by vtable slot number. The numbers below are not
//     guesses: they were read out of `WebView2.h` (SDK 1.0.3537.50), where the
//     method order in the MIDL interface *is* the vtable order after the three
//     IUnknown slots.
//   * The three event handlers are our own COM objects with a 4-slot vtable.
//
// Everything here touches the UI thread only. The dictation path (keyboard
// hook, recorder, paste) stays untouched in its own threads, so a problem in
// this window can never break dictation: if WebView2 fails to start we say so
// and the app keeps running windowless, exactly as before.

use serde_json::{json, Value};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Posted by a second `open()` call to bring the existing window forward.
const WM_APP_SHOW: u32 = WM_APP + 12;

/// How often the window is offered the current state. Cheap: the JSON is only
/// posted when it actually changed, so an idle app sends nothing at all.
const SYNC_MS: u32 = 80;
const TIMER_SYNC: usize = 1;

const CLASS: &str = "VoxHexMainWindow";

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static CONTROLLER: AtomicIsize = AtomicIsize::new(0);
static ENVIRONMENT: AtomicIsize = AtomicIsize::new(0);
static WEBVIEW: AtomicIsize = AtomicIsize::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);

/// Last payload posted to the page, so unchanged states cost nothing.
static LAST_SYNC: Mutex<String> = Mutex::new(String::new());

/// The page URL and the WebView2 profile folder, filled in before the async
/// environment call and read back from the COM callbacks.
static UI_URL: OnceLock<String> = OnceLock::new();
static USER_DATA: OnceLock<PathBuf> = OnceLock::new();

// --- public surface --------------------------------------------------------

/// Show the window, creating it on first use. Safe to call from the tray
/// thread; never blocks.
pub fn open(dir: &Path) {
    let existing = HWND_MAIN.load(Ordering::Relaxed);
    if existing != 0 {
        let hwnd = existing as HWND;
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            PostMessageW(hwnd, WM_APP_SHOW, 0, 0);
        }
        return;
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        return; // another thread is already creating it
    }

    let dir = dir.to_path_buf();
    std::thread::Builder::new()
        .name("voxhex-ui".into())
        .spawn(move || unsafe { ui_thread(dir) })
        .ok();
}

/// Run only the window (used by `--ui`): no tray, no keyboard hook, no
/// single-instance lock, so the UI can be inspected while the real app runs.
pub fn run_standalone(dir: &Path) {
    open(dir);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

// --- window ----------------------------------------------------------------

unsafe fn ui_thread(dir: PathBuf) {
    // WebView2 wants the UI thread to be STA with a running message loop.
    CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);

    let class = wide(CLASS);
    let instance = GetModuleHandleW(std::ptr::null());
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    if RegisterClassW(&wc) == 0 {
        crate::log::line("ui: RegisterClass failed");
        STARTED.store(false, Ordering::Relaxed);
        return;
    }

    let (w, h) = default_size();
    let (x, y) = centred(w, h);
    // No WS_CAPTION: the design draws its own 42px titlebar. WS_THICKFRAME
    // keeps edge resizing, Aero snap and the maximize animation.
    let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN;
    let hwnd = CreateWindowExW(
        0,
        class.as_ptr(),
        wide("VoxHex").as_ptr(),
        style,
        x,
        y,
        w,
        h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null_mut(),
    );
    if hwnd.is_null() {
        crate::log::line("ui: CreateWindowEx failed");
        STARTED.store(false, Ordering::Relaxed);
        return;
    }
    HWND_MAIN.store(hwnd as isize, Ordering::Relaxed);

    let _ = UI_URL.set(page_url(&dir));
    let _ = USER_DATA.set(dir.join("webview"));
    crate::log::line(&format!(
        "ui: window {}x{} at {x},{y}, page {}",
        w,
        h,
        UI_URL.get().map(String::as_str).unwrap_or("?")
    ));

    if !init_webview() {
        HWND_MAIN.store(0, Ordering::Relaxed);
        DestroyWindow(hwnd);
        STARTED.store(false, Ordering::Relaxed);
        crate::msgbox(
            "VoxHex ka UI start nahi hua.\n\n\
             Wajah zyada tar yeh hoti hai:\n\
             - WebView2Loader.dll exe ke saath nahi hai\n\
             - WebView2 runtime install nahi hai (Edge ke saath aata hai)\n\n\
             Details: VoxHex.log\n\n\
             Dictation phir bhi chalta rahega (tray icon).",
        );
        return;
    }

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    HWND_MAIN.store(0, Ordering::Relaxed);
    crate::log::line("ui: window closed");
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            resize_webview(hwnd);
            0
        }
        // Closing the window must not stop dictation: hide it, keep the tray.
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(l as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: 980, y: 620 };
            0
        }
        WM_APP_SHOW => {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            // The page may have missed the latest payload while hidden.
            reset_sync();
            sync_state();
            0
        }
        WM_TIMER => {
            if w == TIMER_SYNC {
                crate::state::note_foreground(crate::paste::foreground_window());
                sync_state();
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_SYNC);
            // Hand the WebView2 objects back before the process can outlive the
            // window: WebView2 does not like having its host disappear.
            let web = WEBVIEW.swap(0, Ordering::Relaxed) as *mut c_void;
            if !web.is_null() {
                unsafe { release_obj(web) };
            }
            let ctrl = CONTROLLER.swap(0, Ordering::Relaxed) as *mut c_void;
            if !ctrl.is_null() {
                unsafe {
                    let hide: unsafe extern "system" fn(*mut c_void, i32) -> i32 = call(ctrl, 4);
                    hide(ctrl, 0);
                    // Close is slot 24; after it the controller owns nothing.
                    let close: unsafe extern "system" fn(*mut c_void) -> i32 = call(ctrl, 24);
                    close(ctrl);
                    release_obj(ctrl);
                }
            }
            let env = ENVIRONMENT.swap(0, Ordering::Relaxed) as *mut c_void;
            if !env.is_null() {
                unsafe { release_obj(env) };
            }
            PostQuitMessage(0);
            0
        }
        // The design paints its own background; without this the window would
        // flash white (or stay unpainted) for the first frames.
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// The area a window may occupy: the *work area*, not the screen, so the frame
/// never ends up under the taskbar on a 1366x768 laptop.
unsafe fn work_area() -> RECT {
    let mut r: RECT = std::mem::zeroed();
    let ok = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut r as *mut RECT as *mut c_void,
        0,
    );
    if ok == 0 {
        r.left = 0;
        r.top = 0;
        r.right = GetSystemMetrics(SM_CXSCREEN);
        r.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    r
}

/// 1280x800 as designed, clamped to the work area with a small margin.
unsafe fn default_size() -> (i32, i32) {
    let wa = work_area();
    let w = 1280.min(((wa.right - wa.left) - 16).max(980));
    let h = 800.min(((wa.bottom - wa.top) - 16).max(620));
    (w, h)
}

unsafe fn centred(w: i32, h: i32) -> (i32, i32) {
    let wa = work_area();
    let x = wa.left + ((wa.right - wa.left - w) / 2).max(0);
    let y = wa.top + ((wa.bottom - wa.top - h) / 2).max(0);
    (x, y)
}

fn page_url(dir: &Path) -> String {
    let p = dir.join("ui").join("index.html");
    // Navigate takes a URI: backslashes and spaces would make it fail silently.
    let mut s = p.to_string_lossy().replace('\\', "/");
    for (from, to) in [("%", "%25"), (" ", "%20"), ("#", "%23"), ("?", "%3F")] {
        s = s.replace(from, to);
    }
    format!("file:///{s}")
}

// --- WebView2 --------------------------------------------------------------

unsafe fn init_webview() -> bool {
    let loader = LoadLibraryW(wide("WebView2Loader.dll").as_ptr());
    if loader.is_null() {
        crate::log::line("ui: WebView2Loader.dll not found next to the exe");
        return false;
    }
    let sym = GetProcAddress(loader, b"CreateCoreWebView2EnvironmentWithOptions\0".as_ptr());
    let Some(sym) = sym else {
        crate::log::line("ui: loader has no CreateCoreWebView2EnvironmentWithOptions");
        return false;
    };
    // SAFETY: the symbol is that exact export from the official loader.
    let create: unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> i32 =
        std::mem::transmute(sym);

    let user_data = USER_DATA.get().cloned().unwrap_or_default();
    if std::fs::create_dir_all(&user_data).is_err() {
        crate::log::line("ui: cannot create the WebView2 profile folder");
    }
    let ud = wide(&user_data.to_string_lossy());

    let handler = handler_new(KIND_ENV);
    let hr = create(std::ptr::null(), ud.as_ptr(), std::ptr::null_mut(), handler);
    if hr < 0 {
        crate::log::line(&format!(
            "ui: CreateCoreWebView2EnvironmentWithOptions failed 0x{:08x}",
            hr as u32
        ));
        return false;
    }
    true
}

unsafe fn resize_webview(hwnd: HWND) {
    let ctrl = CONTROLLER.load(Ordering::Relaxed) as *mut c_void;
    if ctrl.is_null() {
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetClientRect(hwnd, &mut r) == 0 {
        return;
    }
    let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 = call(ctrl, 6);
    let hr = put_bounds(
        ctrl,
        RECT {
            left: 0,
            top: 0,
            right: r.right,
            bottom: r.bottom,
        },
    );
    if hr < 0 {
        crate::log::line(&format!(
            "ui: put_Bounds({}x{}) 0x{:08x}",
            r.right, r.bottom, hr as u32
        ));
    }
}

// --- COM helpers -----------------------------------------------------------

#[repr(C)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid { d1, d2, d3, d4 }
}

const IID_IUNKNOWN: Guid = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ENV_HANDLER: Guid = guid(0x4e8a3389, 0xc9d8, 0x4bd2, [0xb6, 0xb5, 0x12, 0x4f, 0xee, 0x6c, 0xc1, 0x4d]);
const IID_CTRL_HANDLER: Guid = guid(0x6c4819f3, 0xc9b7, 0x4260, [0x81, 0x27, 0xc9, 0xf5, 0xbd, 0xe7, 0xf6, 0x8c]);
const IID_MSG_HANDLER: Guid = guid(0x57213f19, 0x00e6, 0x49fa, [0x8e, 0x07, 0x89, 0x8e, 0xa0, 0x1e, 0xcb, 0xd2]);
const IID_NAV_HANDLER: Guid = guid(0xd33a35bf, 0x1c49, 0x4f98, [0x93, 0xab, 0x00, 0x6e, 0x05, 0x33, 0xfe, 0x1c]);

const KIND_ENV: u8 = 0;
const KIND_CTRL: u8 = 1;
const KIND_MSG: u8 = 2;
const KIND_NAV: u8 = 3;

type FnQi = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
type FnRef = unsafe extern "system" fn(*mut c_void) -> u32;
type FnInvoke = unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32;

#[repr(C)]
struct Vtbl {
    query_interface: FnQi,
    add_ref: FnRef,
    release: FnRef,
    invoke: FnInvoke,
}

#[repr(C)]
struct Handler {
    vtbl: *const Vtbl,
    refs: AtomicI32,
    kind: u8,
}

static HANDLER_VTBL: Vtbl = Vtbl {
    query_interface: handler_qi,
    add_ref: handler_addref,
    release: handler_release,
    invoke: handler_invoke,
};

fn handler_new(kind: u8) -> *mut c_void {
    let boxed = Box::new(Handler {
        vtbl: &HANDLER_VTBL,
        refs: AtomicI32::new(1),
        kind,
    });
    Box::into_raw(boxed) as *mut c_void
}

unsafe extern "system" fn handler_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    let h = this as *mut Handler;
    if iid.is_null() || out.is_null() {
        return 0x8000_4003u32 as i32; // E_INVALIDARG
    }
    let want = &*iid;
    let own = match (*h).kind {
        KIND_ENV => IID_ENV_HANDLER,
        KIND_CTRL => IID_CTRL_HANDLER,
        KIND_NAV => IID_NAV_HANDLER,
        _ => IID_MSG_HANDLER,
    };
    if same_guid(want, &IID_IUNKNOWN) || same_guid(want, &own) {
        handler_addref(this);
        *out = this;
        0
    } else {
        *out = std::ptr::null_mut();
        0x8000_4002u32 as i32 // E_NOINTERFACE
    }
}

fn same_guid(a: &Guid, b: &Guid) -> bool {
    a.d1 == b.d1 && a.d2 == b.d2 && a.d3 == b.d3 && a.d4 == b.d4
}

unsafe extern "system" fn handler_addref(this: *mut c_void) -> u32 {
    let h = &*(this as *mut Handler);
    h.refs.fetch_add(1, Ordering::SeqCst) as u32 + 1
}

unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let h = &*(this as *mut Handler);
    // WebView2 may release on either side of an await, so the count is atomic.
    let left = h.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if left <= 0 {
        drop(Box::from_raw(this as *mut Handler));
        0
    } else {
        left as u32
    }
}

unsafe extern "system" fn handler_invoke(this: *mut c_void, hr: i32, obj: *mut c_void) -> i32 {
    let kind = (*(this as *mut Handler)).kind;
    if hr < 0 || obj.is_null() {
        crate::log::line(&format!(
            "ui: async call failed 0x{:08x} (kind {kind})",
            hr as u32
        ));
        return 0;
    }
    match kind {
        KIND_ENV => {
            crate::log::line("ui: environment ready");
            // `result` is borrowed, so take our own reference before keeping it:
            // it stays ours until the window goes away.
            add_ref(obj);
            ENVIRONMENT.store(obj as isize, Ordering::Relaxed);
            let mut ver: *mut u16 = std::ptr::null_mut();
            // ICoreWebView2Environment::get_BrowserVersionString (slot 5)
            let get_ver: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 = call(obj, 5);
            if get_ver(obj, &mut ver) >= 0 && !ver.is_null() {
                crate::log::line(&format!("ui: webview2 {} (browser)", wide_str(ver)));
                CoTaskMemFree(ver as *const c_void);
            }
            let hwnd = HWND_MAIN.load(Ordering::Relaxed) as HWND;
            let next = handler_new(KIND_CTRL);
            // ICoreWebView2Environment::CreateCoreWebView2Controller (slot 3)
            let create: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 = call(obj, 3);
            let r = create(obj, hwnd, next);
            if r < 0 {
                crate::log::line(&format!("ui: CreateCoreWebView2Controller 0x{:08x}", r as u32));
            }
            // WebView2 AddRef'd the handler; drop our own reference so the
            // object is freed when the async call completes.
            release_obj(next);
        }
        KIND_CTRL => {
            crate::log::line("ui: controller ready");
            // Same borrowed-pointer rule as the environment above.
            add_ref(obj);
            CONTROLLER.store(obj as isize, Ordering::Relaxed);
            let hwnd = HWND_MAIN.load(Ordering::Relaxed) as HWND;
            // put_IsVisible(1), then bounds from the real client area.
            let visible: unsafe extern "system" fn(*mut c_void, i32) -> i32 = call(obj, 4);
            let r = visible(obj, 1);
            if r < 0 {
                crate::log::line(&format!("ui: put_IsVisible 0x{:08x}", r as u32));
            }
            resize_webview(hwnd);

            let mut web: *mut c_void = std::ptr::null_mut();
            // get_CoreWebView2 (slot 25)
            let get_core: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = call(obj, 25);
            let r = get_core(obj, &mut web);
            if r >= 0 && !web.is_null() {
                // Keep the owned reference: the nav-completed handler still
                // needs the webview after this callback returns.
                WEBVIEW.store(web as isize, Ordering::Relaxed);
                tune_settings(web);
                attach_messages(web);
                watch_navigation(web);
                navigate(web);
                // First paint is ready: show the window. Showing it earlier
                // would flash an empty black rectangle on slow machines.
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
                SetTimer(hwnd, TIMER_SYNC, SYNC_MS, None);
                crate::log::line("ui: shown");
            } else {
                crate::log::line(&format!("ui: get_CoreWebView2 0x{:08x}", r as u32));
            }
        }
        KIND_MSG => handle_message(obj),
        KIND_NAV => {
            // A bad URL looks exactly like a blank white window, so the result
            // of the first navigation is worth one log line.
            let mut ok: i32 = 0;
            let get_ok: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = call(obj, 3);
            get_ok(obj, &mut ok);
            if ok != 0 {
                crate::log::line("ui: page loaded");
            } else {
                let mut err: i32 = 0;
                let get_err: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = call(obj, 4);
                get_err(obj, &mut err);
                crate::log::line(&format!("ui: page failed to load 0x{:08x}", err as u32));
            }
        }
        _ => {}
    }
    0
}

unsafe fn tune_settings(web: *mut c_void) {
    let mut settings: *mut c_void = std::ptr::null_mut();
    // ICoreWebView2::get_Settings (slot 3)
    let get: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = call(web, 3);
    if get(web, &mut settings) < 0 || settings.is_null() {
        return;
    }
    let put: unsafe extern "system" fn(*mut c_void, i32) -> i32 = call(settings, 10);
    put(settings, 0); // IsStatusBarEnabled: no hovering URL preview
    let put: unsafe extern "system" fn(*mut c_void, i32) -> i32 = call(settings, 14);
    put(settings, 0); // default context menus: this is an app, not a browser
    let put: unsafe extern "system" fn(*mut c_void, i32) -> i32 = call(settings, 18);
    put(settings, 0); // ctrl+wheel zoom would break the layout
    release_obj(settings);
}

unsafe fn watch_navigation(web: *mut c_void) {
    let mut token: i64 = 0;
    // ICoreWebView2::add_NavigationCompleted (slot 15)
    let add: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 = call(web, 15);
    let handler = handler_new(KIND_NAV);
    let r = add(web, handler, &mut token);
    release_obj(handler);
    if r < 0 {
        crate::log::line(&format!("ui: add_NavigationCompleted 0x{:08x}", r as u32));
    }
}

/// Read a NUL-terminated UTF-16 string that WebView2 handed us.
unsafe fn wide_str(ptr: *const u16) -> String {
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

unsafe fn attach_messages(web: *mut c_void) {
    let mut token: i64 = 0;
    // ICoreWebView2::add_WebMessageReceived (slot 34)
    let add: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 = call(web, 34);
    let handler = handler_new(KIND_MSG);
    let r = add(web, handler, &mut token);
    release_obj(handler);
    if r < 0 {
        crate::log::line(&format!("ui: add_WebMessageReceived 0x{:08x}", r as u32));
    }
}

unsafe fn navigate(web: *mut c_void) {
    let url = UI_URL.get().cloned().unwrap_or_default();
    let w = wide(&url);
    // ICoreWebView2::Navigate (slot 5)
    let nav: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = call(web, 5);
    let r = nav(web, w.as_ptr());
    if r < 0 {
        crate::log::line(&format!("ui: Navigate 0x{:08x} for {url}", r as u32));
    }
}

/// Everything the page can ask the app to do. Commands arrive as JSON objects
/// (`{"cmd":"mic"}`); the plain strings from Phase 0 still work.
unsafe fn handle_message(args: *mut c_void) {
    let mut raw: *mut u16 = std::ptr::null_mut();
    // ICoreWebView2WebMessageReceivedEventArgs::get_WebMessageAsJson (slot 4)
    let get: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 = call(args, 4);
    if get(args, &mut raw) < 0 || raw.is_null() {
        return;
    }
    let mut len = 0usize;
    while *raw.add(len) != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
    CoTaskMemFree(raw as *const c_void);

    let value: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
    let cmd = value
        .get("cmd")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .unwrap_or("")
        .to_string();

    let hwnd = HWND_MAIN.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }
    match cmd.as_str() {
        "min" => {
            ShowWindow(hwnd, SW_MINIMIZE);
        }
        "max" => {
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
        "close" => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        "drag" => {
            // Native drag: the window follows the cursor and snaps like any
            // other window, which a CSS drag region could not do.
            ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
        }
        // The same start/stop as holding the key: one session, one recorder.
        "mic" => {
            if !crate::session::request(crate::hotkey::Event::Toggle) {
                toast("Dictation is not running in this window");
            }
        }
        "copy" => {
            let text = crate::state::text();
            if text.trim().is_empty() {
                toast("Nothing to copy yet");
            } else if crate::paste::copy(&text) {
                toast("Copied to clipboard");
            } else {
                toast("Could not open the clipboard");
            }
        }
        "insert" => insert_at_cursor(),
        "save" => save_transcript(),
        "clear" => crate::state::clear(),
        "set" => apply_setting(&value),
        // Provider actions in the Models panel
        "test_provider" => {
            let id = value.get("id").and_then(Value::as_str).unwrap_or("");
            let id_lower = id.to_ascii_lowercase();
            let cfg = crate::config::current();
            let provider = if let Some(p) = crate::provider::find(&cfg.providers, &id_lower) {
                p.clone()
            } else if let Some(preset) = crate::provider::preset(&id_lower) {
                crate::provider::from_preset(preset)
            } else {
                crate::provider::Provider {
                    id: id_lower.clone(),
                    name: id_lower.clone(),
                    base_url: "https://api.openai.com/v1".to_string(),
                    model: "gpt-4o-mini".to_string(),
                    correct_model: "gpt-4o-mini".to_string(),
                    connected: false,
                    last_checked_at: String::new(),
                    last_latency_ms: 0,
                    key_ref: crate::cred::target(&id_lower),
                }
            };
            let base_url = provider.base_url;
            if let Some(key) = crate::provider::key(&id) {
                crate::provider::probe(id.to_string(), base_url, Some(key), false);
            }
        }
        "connect_provider" => {
            let id = value.get("id").and_then(Value::as_str).unwrap_or("");
            let id_lower = id.to_ascii_lowercase();
            let cfg = crate::config::current();
            let base_url = if let Some(p) = crate::provider::find(&cfg.providers, &id_lower) {
                p.base_url.clone()
            } else if let Some(preset) = crate::provider::preset(&id_lower) {
                preset.base.to_string()
            } else {
                "https://api.openai.com/v1".to_string()
            };
            if let Some(key) = crate::provider::key(&id) {
                crate::provider::probe(id.to_string(), base_url, Some(key), true);
            }
        }
        "disconnect_provider" => {
            let id = value.get("id").and_then(Value::as_str).unwrap_or("");
            crate::provider::disconnect(&id);
        }
        // The page has just finished loading: forget what was posted before it
        // could listen and send the current state again.
        "hello" => {
            reset_sync();
            sync_state();
        }
        other => crate::log::line(&format!("ui: unknown message {other:?}")),
    }
}

/// Insert at the cursor of the app the user was dictating into. The window
/// itself is what has focus now, so the target is the window that had it when
/// the last recording started.
fn insert_at_cursor() {
    let text = crate::state::text();
    if text.trim().is_empty() {
        toast("Nothing to insert yet");
        return;
    }
    let mut target = crate::state::target();
    let me = HWND_MAIN.load(Ordering::Relaxed);
    if target == 0 || target == me {
        // The mic was clicked in this window, so the recording started with
        // VoxHex in front. Use the last window the user was actually in.
        target = crate::state::last_other();
    }
    if target == 0 || target == me {
        // No other window has been used: keep the text, do not type into self.
        crate::paste::copy(&text);
        toast("Copied — no other window to paste into");
        return;
    }
    let cfg = crate::config::current();
    if !crate::paste::focus_window(target) {
        crate::log::line("ui: could not focus the previous window");
    }
    let ok = crate::paste::deliver(&text, true, cfg.restore_clipboard);
    crate::log::line(&format!(
        "ui: inserted {} chars into window {target}",
        text.chars().count()
    ));
    toast(if ok {
        "Inserted at the cursor"
    } else {
        "Insert failed — text is on the clipboard"
    });
}

fn save_transcript() {
    let text = crate::state::text();
    if text.trim().is_empty() {
        toast("Nothing to save yet");
        return;
    }
    let dir = crate::config::app_dir();
    match crate::history::save(&dir, &text) {
        Ok(path) => {
            crate::log::line(&format!("ui: saved {}", path.display()));
            toast(&format!("Saved · {}", path.display()));
        }
        Err(e) => {
            crate::log::line(&format!("ui: save failed: {e}"));
            toast(&format!("Could not save: {e}"));
        }
    }
}

/// Settings the window owns. Values are validated here, not in the page, so a
/// stray message can never write a broken config.
fn apply_setting(v: &Value) {
    let key = v.get("key").and_then(Value::as_str).unwrap_or("");
    let val = v.get("value").cloned().unwrap_or(Value::Null);
    let dir = crate::config::app_dir();
    let ok = match key {
        "output" => match val.as_str() {
            Some("paste") => {
                crate::config::change(&dir, |c| c.paste = true);
                true
            }
            Some("clipboard") => {
                crate::config::change(&dir, |c| c.paste = false);
                true
            }
            _ => false,
        },
        "language" => match val.as_str() {
            Some(s @ ("hinglish" | "hindi" | "english")) => {
                let s = s.to_string();
                crate::config::change(&dir, |c| c.language = s);
                true
            }
            _ => false,
        },
        "model" => match val.as_str() {
            // The models the configured cloud actually serves.
            Some(s @ ("whisper-large-v3-turbo" | "whisper-large-v3")) => {
                let s = s.to_string();
                crate::config::change(&dir, |c| c.model = s);
                true
            }
            _ => false,
        },
        "roman" | "correct" | "history" => match val.as_bool() {
            Some(b) => {
                crate::config::change(&dir, |c| match key {
                    "roman" => c.roman_script = b,
                    "correct" => c.correct = b,
                    _ => c.history = b,
                });
                true
            }
            None => false,
        },
        "engine" => match val.as_str() {
            // Local engine is not implemented (Phase 2). Only "cloud" is valid.
            Some("cloud") => {
                let _cfg = crate::config::change(&dir, |c| c.engine = "cloud".to_string());
                crate::log::line(&format!("ui: engine = cloud"));
                true
            }
            Some("local") => {
                // Local engine is disabled in Phase 2
                toast("Local engine arrives in Phase 2");
                false
            }
            _ => false,
        },
        _ => false,
    };
    if ok {
        crate::log::line(&format!("ui: {key} = {val}"));
    } else {
        crate::log::line(&format!("ui: rejected setting {key} = {val}"));
    }
}

/// Drop the "already sent" memo so the next sync always goes out.
fn reset_sync() {
    let mut last = LAST_SYNC.lock().unwrap_or_else(|p| p.into_inner());
    last.clear();
}

/// The window handle, for code that must avoid typing into VoxHex itself.
pub fn hwnd() -> isize {
    HWND_MAIN.load(Ordering::Relaxed)
}

// --- state -> page ---------------------------------------------------------

/// Post the current truth to the page, but only when it differs from the last
/// one. An idle app posts nothing, a recording posts at most 12 times a second.
unsafe fn sync_state() {
    let web = WEBVIEW.load(Ordering::Relaxed) as *mut c_void;
    if web.is_null() {
        return;
    }
    let body = state_json();
    {
        let mut last = LAST_SYNC.lock().unwrap_or_else(|p| p.into_inner());
        if *last == body {
            return;
        }
        last.clear();
        last.push_str(&body);
    }
    post_json(web, &body);
}

fn phase_name(p: u8) -> &'static str {
    match p {
        crate::state::RECORDING => "recording",
        crate::state::TRANSCRIBING => "transcribing",
        crate::state::DONE => "done",
        crate::state::ERROR => "error",
        _ => "idle",
    }
}

fn state_json() -> String {
    let s = crate::state::snapshot();
    let cfg = crate::config::current();
    let recent: Vec<Value> = crate::history::recent()
        .into_iter()
        .map(|r| json!({ "time": r.time, "text": r.text }))
        .collect();

    let provider_status = if let Some(s) = crate::state::provider_status() {
        json!({
            "running": s.running,
            "ok": s.ok,
            "message": s.message,
            "models": s.models,
            "latencyMs": s.latency_ms,
            "provider": s.provider,
        })
    } else {
        json!({ "running": false, "ok": false, "message": "Ready", "models": [], "latencyMs": 0, "provider": "" })
    };

    // Providers list for the Models panel (keys are in Credential Manager, not here)
    let providers = &cfg.providers;

    let provider = cfg.provider.trim().to_ascii_lowercase();
    let cloud = provider != "local";
    let ready = crate::engine::Engine::ready(&cfg);
    let provider_label = match provider.as_str() {
        "groq" => "Groq".to_string(),
        "gemini" => "Gemini".to_string(),
        "local" => "Local".to_string(),
        "" | "cloud" => "Cloud".to_string(),
        other => {
            let mut s = other.to_string();
            if let Some(first) = s.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            s
        }
    };
    let engine_label = match provider.as_str() {
        "groq" => format!("Groq · {}", short_model(&cfg.model)),
        "gemini" => format!("Gemini · {}", short_model(&cfg.model)),
        "local" => "Local · offline".to_string(),
        "" | "cloud" => format!("Cloud · {}", short_model(&cfg.model)),
        other => format!("{other} · {}", short_model(&cfg.model)),
    };

    json!({
        "t": "state",
        "phase": phase_name(s.phase),
        "elapsed": s.elapsed_ms,
        "text": s.text,
        "error": s.error,
        "level": (s.level as f64 * 1000.0).round() / 1000.0,
        "count": crate::history::count(),
        "recent": recent,
        "providers": providers,
        "providerStatus": provider_status,
        "cfg": {
            "engine": if cloud { "cloud" } else { "local" },
            "engineLabel": engine_label,
            "provider": provider,
            "providerLabel": provider_label,
            "ready": ready,
            "language": cfg.language,
            "model": cfg.model,
            "output": if cfg.paste { "paste" } else { "clipboard" },
            "roman": cfg.roman_script,
            "correct": cfg.correct,
            "history": cfg.history,
            "version": env!("CARGO_PKG_VERSION"),
            "mic": crate::state::mic_name(),
        }
    })
    .to_string()
}

/// "whisper-large-v3-turbo" -> "v3 turbo"; the status bar is 10.5px.
fn short_model(model: &str) -> String {
    let m = model.trim();
    match m {
        "whisper-large-v3-turbo" => "v3 turbo".to_string(),
        "whisper-large-v3" => "v3".to_string(),
        "" => "no model".to_string(),
        other => other.to_string(),
    }
}

unsafe fn post_json(web: *mut c_void, body: &str) {
    let w = wide(body);
    // ICoreWebView2::PostWebMessageAsJson (slot 32)
    let post: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = call(web, 32);
    let hr = post(web, w.as_ptr());
    if hr < 0 {
        crate::log::line(&format!("ui: PostWebMessageAsJson 0x{:08x}", hr as u32));
    }
}

fn toast(msg: &str) {
    let web = WEBVIEW.load(Ordering::Relaxed) as *mut c_void;
    if web.is_null() {
        return;
    }
    let body = json!({ "t": "toast", "text": msg }).to_string();
    unsafe { post_json(web, &body) };
}

// --- raw vtable calls ------------------------------------------------------

/// Read slot `index` of an interface pointer and turn it into a typed fn.
unsafe fn call<F: Copy>(obj: *mut c_void, index: usize) -> F {
    let vtbl = *(obj as *mut *const usize);
    let addr = *vtbl.add(index);
    std::mem::transmute_copy::<usize, F>(&addr)
}

unsafe fn release_obj(obj: *mut c_void) {
    let release: FnRef = call(obj, 2);
    release(obj);
}

/// AddRef an interface pointer (slot 1).
///
/// The completion callbacks hand out *borrowed* pointers -- `WebView2.h` marks
/// `result` as `/* [in] */`, so the loader releases it as soon as `Invoke`
/// returns. Anything kept past that point needs its own reference, otherwise
/// the object is destroyed and WebView2 shuts the browser process down.
unsafe fn add_ref(obj: *mut c_void) -> u32 {
    let add: FnRef = call(obj, 1);
    add(obj)
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
