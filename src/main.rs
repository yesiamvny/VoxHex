#![windows_subsystem = "windows"]

mod audio;
mod config;
mod cred;
mod overlay;
mod engine;
mod feedback;
mod gemini;
mod history;
mod hotkey;
mod http;
mod log;
mod openai_compat;
mod paste;
mod provider;
mod selftest;
mod session;
mod state;
mod text;
mod tray;
mod webview;

use config::Config;

/// Load, migrate plaintext keys into the OS vault, and make sure the configured
/// provider has a record. Saving afterwards drops the legacy key fields from
/// VoxHex.json for good (they are `skip_serializing`).
fn settings(dir: &std::path::Path) -> Config {
    let mut cfg = Config::load(dir);
    cred::migrate(dir, &mut cfg);
    provider::bootstrap(&mut cfg);
    if let Err(e) = cfg.save(dir) {
        log::line(&format!("config: save failed: {e}"));
    }
    cfg
}

fn main() {
    let dir = config::app_dir();
    // MHex-era files are renamed before anything reads or writes them.
    config::migrate(&dir);
    log::init(&dir);

    // A windowless app that panics dies with no trace. Route every panic into
    // the log so "it just disappeared" can be diagnosed from the file.
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        let where_ = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        log::line(&format!("PANIC: {msg}{where_}"));
    }));

    log::line("---- VoxHex starting ----");

    let args: Vec<String> = std::env::args().collect();

    // UI-only mode: the window without the tray or the hook, so the shell can be
    // inspected (and driven by its own mic button) while the real app runs.
    if args.len() >= 2 && args[1] == "--ui" {
        let cfg = settings(&dir);
        config::install(cfg.clone());
        state::set_mic_name(audio::input_device_name());
        history::load(&dir);
        session::spawn(dir.clone());
        webview::run_standalone(&dir);
        return;
    }

    let cfg = settings(&dir);
    // No key is no longer fatal: the Models panel is where a key is entered.
    // Dictation reports "API key missing" in the pill and the status bar says
    // the same, so the app stays usable and honest instead of refusing to run.
    if !engine::Engine::ready(&cfg) {
        log::line("no API key yet - open the window and use Settings > Models");
    }

    let vocab = cfg.vocabulary(&dir);
    config::install(cfg.clone());
    state::set_mic_name(audio::input_device_name());
    history::load(&dir);

    // Self-test mode: transcribe a file, no microphone involved.
    if args.len() >= 3 && args[1] == "--test-audio" {
        selftest::run(&cfg, &dir, &args[2], &vocab);
        return;
    }

    // Diagnostics: record from the real microphone and print what comes back.
    if args.len() >= 3 && args[1] == "--test-mic" {
        let secs = args[2].parse::<f32>().unwrap_or(5.0).clamp(1.0f32, 60.0f32);
        let report = session::Active::mic_test(&cfg, &vocab, secs);
        let _ = std::fs::write(dir.join("test-out.txt"), &report);
        return;
    }

    // Diagnostics: show the pill through all three states without a mic.
    if args.len() >= 2 && args[1] == "--test-overlay" {
        let secs = args
            .get(2)
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(9.0)
            .clamp(2.0f32, 60.0f32);
        overlay::start(true);
        overlay::set_state(overlay::LISTENING);
        std::thread::sleep(std::time::Duration::from_millis(400));
        crate::feedback::listening();
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f32() < secs {
            let t = start.elapsed().as_secs_f32();
            if t < secs * 0.45 {
                // Pretend voice: a level that rises and falls like speech.
                let level = (t * 3.1).sin() * 0.5 + 0.5;
                overlay::set_level((level * 0.75) as f32);
                overlay::set_state(overlay::LISTENING);
            } else if t < secs * 0.85 {
                overlay::set_state(overlay::PROCESSING);
            } else {
                overlay::set_state(overlay::ERROR);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        overlay::hide();
        return;
    }

    // Diagnostics: play the three feedback cues so they can be heard and their
    // PlaySound result checked.
    if args.len() >= 2 && args[1] == "--test-sound" {
        let report = crate::feedback::selftest();
        let _ = std::fs::write(dir.join("test-out.txt"), &report);
        msgbox(&report);
        return;
    }

    // Only one copy may own the keyboard hook: a second instance would swallow
    // Alt twice and paste every dictation twice. A second launch is not an
    // error - it is the "open the window" request: signal the running app and
    // exit quietly.
    if already_running() {
        log::line("another instance is running - asking it to show the window");
        if tray::signal_open_ui() {
            log::line("signaled: running instance will open its window");
        } else {
            // The running app is an older build without the signal channel.
            log::line("running instance has no signal channel - fallback box");
            msgbox(
                "VoxHex already chal raha hai.\n\n\
                 Windows tray me icon dekho: taskbar ke corner me ^ arrow\n\
                 ke andar ho sakta hai.\n\n\
                 Use: Left Alt dabaye rakho, Hinglish bolo, Alt chhodo.\n\
                 Window kholne ke liye tray icon par double-click karo.",
            );
        }
        return;
    }
    log::line(&format!(
        "engine={} hold_key={} chunk={}ms tail={}ms vocab={}",
        engine::Engine::from_cfg(&cfg).label(),
        cfg.hold_key,
        cfg.chunk_ms,
        cfg.tail_ms,
        vocab.len()
    ));

    let tx = session::spawn(dir.clone());
    overlay::start(cfg.overlay);
    hotkey::install(&cfg.hold_key, cfg.hold_threshold_ms, tx);

    tray::set_status("ready - hold key to talk");

    // A plain launch shows the window; `--tray-only` (e.g. a startup folder
    // entry that wants the app background) skips it. Dictation works either
    // way - the window is just the face, the hook is the engine.
    let tray_only = args.iter().any(|a| a == "--tray-only");
    if !tray_only {
        webview::open(&dir);
    }

    tray::run();

    log::line("---- dictate stopped ----");
}

/// A named mutex that lives as long as the process. Windows releases it
/// automatically when the app dies, so there is no stale-lock cleanup.
fn already_running() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    static mut GUARD: isize = 0;
    let name: Vec<u16> = "Local\\VoxHex_single_instance\0"
        .encode_utf16()
        .collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return false; // cannot check: better to run than to refuse
    }
    let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if !taken {
        // Keep the handle alive; dropping it would release the name.
        unsafe { GUARD = handle as isize };
    }
    taken
}

pub(crate) fn msgbox(text: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let t: Vec<u16> = OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect();
    let c: Vec<u16> = OsStr::new("VoxHex").encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            c.as_ptr(),
            0x0000_0040,
        );
    }
}
