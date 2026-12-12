// Floating pill overlay: proof that the mic is live before any text appears.
//
// Drawing is split in two: everything that never changes (shadow, body, border)
// is rendered once into a cached premultiplied bitmap, and each frame only the
// bars are composited on top of a copy of it. Re-rendering the whole pill 60
// times a second made the window strobe on a low-end laptop, and the window was
// also being re-shown at its position every frame.
//
// The bars follow the microphone level, so the user can see the app hearing
// them while they talk. Without that, a slow request looks like nothing is
// happening at all.

use std::sync::atomic::{AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const HIDDEN: i32 = 0;
pub const LISTENING: i32 = 1;
pub const PROCESSING: i32 = 2;
pub const ERROR: i32 = 3;

static STATE: AtomicI32 = AtomicI32::new(HIDDEN);
/// Microphone level, f32 bits: 0.0 silent .. 1.0 loud.
static LEVEL: AtomicUsize = AtomicUsize::new(0);
static HWND: AtomicUsize = AtomicUsize::new(0);
/// When the error pill should disappear by itself (ms since the renderer start).
static ERROR_UNTIL: AtomicI64 = AtomicI64::new(0);

const CLASS: &str = "MHexOverlayPill";
const TIMER_ID: usize = 1;
const FRAME_MS: u32 = 16;

pub fn start(enabled: bool) {
    if !enabled {
        return;
    }
    std::thread::Builder::new()
        .name("overlay".into())
        .spawn(|| unsafe { ui_thread() })
        .ok();
}

pub fn set_state(s: i32) {
    STATE.store(s, Ordering::Relaxed);
    if s == ERROR {
        ERROR_UNTIL.store(now_ms() + 1400, Ordering::Relaxed);
    }
    wake();
}

pub fn hide() {
    STATE.store(HIDDEN, Ordering::Relaxed);
    wake();
}

pub fn set_level(level: f32) {
    LEVEL.store(level.clamp(0.0, 1.0).to_bits() as usize, Ordering::Relaxed);
}

fn wake() {
    let h = HWND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_TIMER, TIMER_ID, 0) };
    }
}

fn now_ms() -> i64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe fn ui_thread() {
    let class = wide(CLASS);
    let instance = GetModuleHandleW(std::ptr::null());
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    if RegisterClassW(&wc) == 0 {
        crate::log::line("overlay: RegisterClass failed");
        return;
    }

    let (w, h) = pill_size();
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        class.as_ptr(),
        wide("MHex").as_ptr(),
        WS_POPUP,
        0,
        0,
        w,
        h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        instance,
        std::ptr::null_mut(),
    );
    if hwnd.is_null() {
        crate::log::line("overlay: CreateWindowEx failed");
        return;
    }
    HWND.store(hwnd as usize, Ordering::Relaxed);

    SetTimer(hwnd, TIMER_ID, FRAME_MS, None);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    HWND.store(0, Ordering::Relaxed);
}

/// DPI-scaled pill size.
unsafe fn pill_size() -> (i32, i32) {
    let scale = dpi_scale();
    ((196.0 * scale).round() as i32, (62.0 * scale).round() as i32)
}

unsafe fn dpi_scale() -> f32 {
    let hdc = GetDC(std::ptr::null_mut());
    if hdc.is_null() {
        return 1.0;
    }
    let dpi = GetDeviceCaps(hdc, LOGPIXELSX as i32);
    ReleaseDC(std::ptr::null_mut(), hdc);
    if dpi <= 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// Move the window to the bottom centre of the work area. Called once per
/// appearance, never per frame: re-showing a layered window at its own position
/// on every tick is what made it flicker.
unsafe fn place(hwnd: HWND, w: i32, h: i32) {
    let mut work: RECT = std::mem::zeroed();
    let got = SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut _, 0);
    let scale = dpi_scale();
    let x = work.left + ((work.right - work.left) - w) / 2;
    let y = work.bottom - h - (28.0 * scale) as i32;
    let ok = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    crate::log::line(&format!(
        "overlay: work {:?},{:?}..{:?},{:?} got {got} -> place {x},{y} {w}x{h} ok {ok}",
        work.left, work.top, work.right, work.bottom
    ));
}

struct Renderer {
    width: i32,
    height: i32,
    bits: *mut u8,
    memdc: HDC,
    // Must outlive the memory DC it is selected into; never deleted.
    _hbmp: HBITMAP,
    /// Premultiplied copy of the static pill (shadow + body + border).
    bg: Vec<u8>,
    level: f32,
    t0: Instant,
    shown: bool,
}

// The DIB and device context belong to the single overlay thread; the static
// mutex below is only ever locked from that thread's window procedure.
unsafe impl Send for Renderer {}

impl Renderer {
    unsafe fn new(hwnd: HWND, w: i32, h: i32) -> Option<Renderer> {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let memdc = CreateCompatibleDC(hdc);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(memdc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if hbmp.is_null() || bits.is_null() {
            crate::log::line("overlay: CreateDIBSection failed");
            return None;
        }
        SelectObject(memdc, hbmp);
        let _ = hwnd;

        let mut r = Renderer {
            width: w,
            height: h,
            bits: bits as *mut u8,
            memdc,
            _hbmp: hbmp,
            bg: vec![0u8; (w * h * 4) as usize],
            level: 0.0,
            t0: Instant::now(),
            shown: false,
        };
        r.render_background();
        Some(r)
    }

    /// Shadow, body and hairline border. Rendered once; the bars go on top each
    /// frame. Values are written premultiplied, which is what
    /// UpdateLayeredWindow expects.
    fn render_background(&mut self) {
        let w = self.width as f32;
        let h = self.height as f32;
        let scale = h / 62.0;
        for y in 0..self.height {
            for x in 0..self.width {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let mut acc = [0f32; 4];

                let sd_shadow = sd_round_rect(
                    px,
                    py,
                    w / 2.0,
                    h / 2.0 + 2.0 * scale,
                    w / 2.0,
                    h / 2.0,
                    h / 2.0,
                );
                over(&mut acc, [0.0, 0.0, 0.0, 0.32], coverage(sd_shadow + 3.0 * scale));

                let sd = sd_round_rect(px, py, w / 2.0, h / 2.0, w / 2.0, h / 2.0, h / 2.0);
                over(&mut acc, [0.075, 0.075, 0.086, 0.95], coverage(sd));

                let edge = sd.abs() - 0.75 * scale;
                over(&mut acc, [0.96, 0.95, 0.92, 0.55], coverage(edge));

                let a = acc[3];
                let idx = (y * self.width + x) as usize * 4;
                self.bg[idx] = to_u8(acc[2] * a); // B
                self.bg[idx + 1] = to_u8(acc[1] * a); // G
                self.bg[idx + 2] = to_u8(acc[0] * a); // R
                self.bg[idx + 3] = to_u8(a);
            }
        }
    }

    fn draw(&mut self) {
        let state = STATE.load(Ordering::Relaxed);
        let target = f32::from_bits(LEVEL.load(Ordering::Relaxed) as u32);
        // Fast attack, slow release: speech peaks stay visible for a moment.
        self.level += (target - self.level) * if target > self.level { 0.55 } else { 0.12 };

        // Start from the cached pill.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.bg.as_ptr(),
                self.bits,
                self.bg.len(),
            );
        }

        let w = self.width as f32;
        let h = self.height as f32;
        let scale = h / 62.0;
        let t = self.t0.elapsed().as_secs_f32();

        let bars = 9usize;
        let bar_w = 6.0 * scale;
        let gap = 8.0 * scale;
        let total = bars as f32 * bar_w + (bars as f32 - 1.0) * gap;
        let centre_y = h / 2.0;
        let max_h = 26.0 * scale;
        let min_h = 6.0 * scale;

        let error = state == ERROR;
        let processing = state == PROCESSING;

        let left = (w - total) / 2.0;
        for i in 0..bars {
            let shape = {
                let p = i as f32 / (bars as f32 - 1.0);
                (0.35 + 0.65 * (std::f32::consts::PI * p).sin()).max(0.35)
            };
            let wobble = (t * 2.6 + i as f32 * 0.62).sin() * 0.5 + 0.5;
            let height = if error {
                min_h + (max_h - min_h) * 0.45
            } else if processing {
                let wave = ((t * 5.0) - i as f32 * 0.75).sin() * 0.5 + 0.5;
                min_h + (max_h - min_h) * (0.20 + 0.80 * wave)
            } else if state == LISTENING {
                let live = self.level.min(1.0);
                min_h
                    + (max_h - min_h)
                        * (0.10 + 0.85 * live * shape + 0.16 * wobble * (0.25 + live))
            } else {
                min_h
            };
            let height = height.clamp(min_h, max_h);

            let cx = left + i as f32 * (bar_w + gap) + bar_w / 2.0;
            let col = if error {
                [0.86f32, 0.27, 0.31]
            } else {
                [0.98, 0.97, 0.94]
            };
            self.bar(cx, centre_y, bar_w / 2.0, height / 2.0, col);
        }
    }

    /// Composite one opaque rounded bar into the premultiplied bitmap, touching
    /// only its bounding box.
    fn bar(&mut self, cx: f32, cy: f32, hw: f32, hh: f32, col: [f32; 3]) {
        let x0 = ((cx - hw - 1.0).floor().max(0.0)) as i32;
        let x1 = ((cx + hw + 1.0).ceil().min(self.width as f32)) as i32;
        let y0 = ((cy - hh - 1.0).floor().max(0.0)) as i32;
        let y1 = ((cy + hh + 1.0).ceil().min(self.height as f32)) as i32;

        for y in y0..y1 {
            for x in x0..x1 {
                let d = sd_round_rect(
                    x as f32 + 0.5,
                    y as f32 + 0.5,
                    cx,
                    cy,
                    hw,
                    hh,
                    hw.min(hh),
                );
                let cov = coverage(d);
                if cov <= 0.0 {
                    continue;
                }
                let idx = (y * self.width + x) as usize * 4;
                unsafe {
                    let p = self.bits.add(idx);
                    let inv = 1.0 - cov;
                    for c in 0..3 {
                        // colours are 0..1; background is 0..255 premultiplied
                        let src = col[c] * cov * 255.0;
                        *p.add(2 - c) = (*p.add(2 - c) as f32 * inv + src).min(255.0) as u8;
                    }
                    *p.add(3) = (*p.add(3) as f32 * inv + cov * 255.0).min(255.0) as u8;
                }
            }
        }
    }

    unsafe fn blit(&mut self, hwnd: HWND) {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return;
        }
        // pptDst is the window's new screen position: passing {0,0} here moved
        // the pill to the top-left corner on every frame, and the next repaint
        // moved it back — which is exactly the flicker that was reported.
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rect);
        let dst = POINT {
            x: rect.left,
            y: rect.top,
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            screen,
            &dst,
            &size,
            self.memdc,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

unsafe fn paint(hwnd: HWND) {
    static RENDERER: std::sync::Mutex<Option<Renderer>> = std::sync::Mutex::new(None);
    let state = STATE.load(Ordering::Relaxed);

    let mut guard = match RENDERER.lock() {
        Ok(g) => g,
        Err(_) => return,
    };

    if guard.is_none() {
        let (w, h) = pill_size();
        *guard = Renderer::new(hwnd, w, h);
    }
    let r = match guard.as_mut() {
        Some(r) => r,
        None => return,
    };

    let mut want_hidden = state == HIDDEN;
    if state == ERROR && now_ms() > ERROR_UNTIL.load(Ordering::Relaxed) {
        STATE.store(HIDDEN, Ordering::Relaxed);
        want_hidden = true;
    }

    if want_hidden {
        if r.shown {
            ShowWindow(hwnd, SW_HIDE);
            r.shown = false;
        }
        return;
    }

    if !r.shown {
        place(hwnd, r.width, r.height);
        r.shown = true;
    }
    r.draw();
    r.blit(hwnd);
}

// --- small drawing helpers -------------------------------------------------

fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

fn coverage(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Straight-alpha "source over" with an extra coverage factor on the source.
fn over(dst: &mut [f32; 4], src: [f32; 4], cov: f32) {
    let sa = (src[3] * cov).clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    let da = dst[3];
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return;
    }
    for i in 0..3 {
        dst[i] = (src[i] * sa + dst[i] * da * (1.0 - sa)) / oa;
    }
    dst[3] = oa;
}
