// One shared truth for the whole app: which phase the dictation is in, how long
// it has been running, what text has arrived and how loud the microphone is.
//
// The session thread writes it, the window reads it. That is deliberate: the
// window can be hidden, closed, or opened halfway through a dictation, and it
// still shows the current state the moment it appears, because nothing is sent
// "to the UI" and lost -- the UI always renders the state as it is now.
//
// The pill overlay is driven from here too, so there is exactly one state
// machine: if the window and the pill ever disagree, that is a bug in this file.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

pub const IDLE: u8 = 0;
pub const RECORDING: u8 = 1;
pub const TRANSCRIBING: u8 = 2;
pub const DONE: u8 = 3;
pub const ERROR: u8 = 4;

/// Who started the current session. A UI click must not stop a session that the
/// user is still holding the hotkey for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    None,
    Hotkey,
    Ui,
}

struct Inner {
    phase: u8,
    /// Start of the recording; `None` when nothing is running.
    since: Option<Instant>,
    /// Elapsed time frozen when the recording stopped.
    frozen_ms: u64,
    text: String,
    error: String,
    origin: Origin,
    /// Window that had focus when the recording began: where Insert At Cursor
    /// should send the text.
    target: isize,
}

impl Default for Inner {
    fn default() -> Inner {
        Inner {
            phase: IDLE,
            since: None,
            frozen_ms: 0,
            text: String::new(),
            error: String::new(),
            origin: Origin::None,
            target: 0,
        }
    }
}

static INNER: OnceLock<Mutex<Inner>> = OnceLock::new();
/// Microphone level as f32 bits: 0.0 silent .. 1.0 loud.
static LEVEL: AtomicU32 = AtomicU32::new(0);

/// The last window that had focus while it was not VoxHex. "Insert at cursor"
/// is clicked from the window, so the real target is whatever the user was
/// using a moment ago.
static LAST_OTHER: AtomicIsize = AtomicIsize::new(0);
/// Device name, asked once at startup: enumerating WASAPI per frame is not free.
static MIC: OnceLock<String> = OnceLock::new();

pub fn set_mic_name(name: String) {
    let _ = MIC.set(name);
}

pub fn mic_name() -> String {
    MIC.get().cloned().unwrap_or_else(|| "Default input".to_string())
}

fn lock() -> MutexGuard<'static, Inner> {
    INNER
        .get_or_init(|| Mutex::new(Inner::default()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn elapsed_of(g: &Inner) -> u64 {
    match g.since {
        Some(t) if g.phase == RECORDING => t.elapsed().as_millis() as u64,
        _ => g.frozen_ms,
    }
}

/// The pill is the smallest, fastest surface: keep it in step with the phase.
fn pill(phase: u8) {
    match phase {
        RECORDING => crate::overlay::set_state(crate::overlay::LISTENING),
        TRANSCRIBING => crate::overlay::set_state(crate::overlay::PROCESSING),
        ERROR => crate::overlay::set_state(crate::overlay::ERROR),
        _ => crate::overlay::hide(),
    }
}

pub fn begin(origin: Origin, target: isize) {
    let mut g = lock();
    g.phase = RECORDING;
    g.since = Some(Instant::now());
    g.frozen_ms = 0;
    g.text.clear();
    g.error.clear();
    g.origin = origin;
    g.target = target;
    drop(g);
    LEVEL.store(0, Ordering::Relaxed);
    crate::overlay::set_level(0.0);
    pill(RECORDING);
    crate::log::line(&format!("state: recording ({origin:?})"));
}

pub fn transcribing() {
    let mut g = lock();
    g.frozen_ms = elapsed_of(&g);
    g.phase = TRANSCRIBING;
    drop(g);
    pill(TRANSCRIBING);
}

/// Replace the visible transcript. Chunk results can finish out of order, so the
/// session always sends the whole joined text rather than an "append" delta.
pub fn set_text(text: &str) {
    let mut g = lock();
    if g.text != text {
        g.text.clear();
        g.text.push_str(text);
    }
}

pub fn done() {
    let mut g = lock();
    g.frozen_ms = elapsed_of(&g);
    g.phase = DONE;
    g.error.clear();
    g.since = None;
    drop(g);
    LEVEL.store(0, Ordering::Relaxed);
    crate::overlay::set_level(0.0);
    pill(DONE);
    crate::log::line("state: done");
}

pub fn failed(msg: &str) {
    let mut g = lock();
    g.frozen_ms = elapsed_of(&g);
    g.phase = ERROR;
    g.error.clear();
    g.error.push_str(msg);
    g.since = None;
    drop(g);
    LEVEL.store(0, Ordering::Relaxed);
    crate::overlay::set_level(0.0);
    pill(ERROR);
    crate::log::line(&format!("state: error: {msg}"));
}

pub fn clear() {
    let mut g = lock();
    g.phase = IDLE;
    g.since = None;
    g.frozen_ms = 0;
    g.text.clear();
    g.error.clear();
    g.origin = Origin::None;
    g.target = 0;
    drop(g);
    LEVEL.store(0, Ordering::Relaxed);
    crate::overlay::set_level(0.0);
    pill(IDLE);
}

pub fn set_level(level: f32) {
    let level = level.clamp(0.0, 1.0);
    LEVEL.store(level.to_bits(), Ordering::Relaxed);
    // The pill smooths its own bars from this value.
    crate::overlay::set_level(level);
}

pub fn text() -> String {
    lock().text.clone()
}

pub fn target() -> isize {
    lock().target
}

/// Where Insert At Cursor should paste. Updated at the end of a recording when
/// the user moved to another window while speaking.
pub fn set_target(t: isize) {
    lock().target = t;
}

/// Called from the window's sync tick: remembers the last window the user was
/// in before coming back to VoxHex.
pub fn note_foreground(hwnd: isize) {
    if hwnd == 0 || hwnd == crate::webview::hwnd() {
        return;
    }
    LAST_OTHER.store(hwnd, Ordering::Relaxed);
}

pub fn last_other() -> isize {
    LAST_OTHER.load(Ordering::Relaxed)
}

/// The latest provider connection test result, for the Models panel.
/// Returns None if no test has been run or if provider.rs contains no data.
pub fn provider_status() -> Option<crate::provider::Status> {
    // provider::status() returns a snapshot, not a reference.
    // If for some reason it panics or returns garbage, we treat it as not available.
    let result = crate::provider::status();
    if result.running && result.message.is_empty() && result.models.is_empty() {
        // A "running" test that hasn't set any fields yet is still valid data.
        return Some(result);
    }
    // Only return valid results (running=false means test has completed).
    if !result.running {
        return Some(result);
    }
    None
}

pub struct Snapshot {
    pub phase: u8,
    pub elapsed_ms: u64,
    pub text: String,
    pub error: String,
    pub level: f32,
}

pub fn snapshot() -> Snapshot {
    let g = lock();
    Snapshot {
        phase: g.phase,
        elapsed_ms: elapsed_of(&g),
        text: g.text.clone(),
        error: g.error.clone(),
        level: f32::from_bits(LEVEL.load(Ordering::Relaxed)),
    }
}
