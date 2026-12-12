// Tiny append-only logger. The app runs with no console, so everything the
// user or a developer needs to know ends up in VoxHex.log next to the exe.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn init(dir: &std::path::Path) {
    let path = dir.join("VoxHex.log");
    if let Ok(mut slot) = LOG_PATH.lock() {
        *slot = Some(path);
    }
}

pub fn line(msg: &str) {
    let stamp = now_stamp();
    let text = format!("[{stamp}] {msg}\r\n");
    if let Ok(slot) = LOG_PATH.lock() {
        if let Some(path) = slot.as_ref() {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = f.write_all(text.as_bytes());
                let _ = f.flush();
            }
        }
    }
}

fn now_stamp() -> String {
    // Wall clock without extra crates: SystemTime -> seconds since epoch.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    format!("{h:02}:{m:02}:{s:02}")
}
