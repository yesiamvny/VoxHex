// Settings live in config.json next to the exe. Everything stays on the same
// drive as the app; nothing is written to the user profile.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Settings file name. VoxHex was called MHex while it was being built; the old
/// `config.json` is renamed once on first start (see `migrate`).
pub const CONFIG_FILE: &str = "VoxHex.json";

/// Rename the MHex-era files to the VoxHex names. Renames, not copies, so there
/// is never a stale duplicate that the user edits by mistake.
pub fn migrate(dir: &Path) {
    for (from, to) in [
        ("config.json", CONFIG_FILE),
        ("dictate.log", "VoxHex.log"),
    ] {
        let old = dir.join(from);
        let new = dir.join(to);
        if old.exists() && !new.exists() {
            let _ = std::fs::rename(&old, &new);
        }
    }
}

fn d_model() -> String {
    "gemini-3.5-transcribe".to_string()
}
fn d_correct_model() -> String {
    "gemini-3.5-flash".to_string()
}
fn d_provider() -> String {
    "groq".to_string()
}
fn d_engine() -> String {
    "cloud".to_string()
}
fn d_hold_key() -> String {
    "left_alt".to_string()
}
fn d_true() -> bool {
    true
}
fn d_hold_ms() -> u32 {
    220
}
fn d_chunk_ms() -> u32 {
    // 0 = one request per dictation. Short slices make the model invent text.
    0
}
fn d_tail_ms() -> u32 {
    350
}
fn d_timeout_ms() -> u32 {
    15000
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    /// Which provider record does the speech work. `local` is not implemented.
    #[serde(default = "d_provider")]
    pub provider: String,
    /// cloud | off. `off` only turns the connection badge off; dictation keeps
    /// working with the key already in the vault.
    #[serde(default = "d_engine")]
    pub engine: String,
    /// Gemini API key. Read for migration only; never written back (Phase 2
    /// moved every key into the Windows Credential Manager).
    #[serde(default, skip_serializing)]
    pub api_key: String,
    /// Groq API key. Same rule: legacy input, never serialized.
    #[serde(default, skip_serializing)]
    pub groq_key: String,
    /// Providers the user has connected or tested. Keys are NOT here: each
    /// record only points at `VoxHex/<id>` in the OS vault.
    #[serde(default)]
    pub providers: Vec<crate::provider::Provider>,
    #[serde(default = "d_model")]
    pub model: String,
    /// Cheaper/faster model for the correction pass.
    #[serde(default = "d_correct_model")]
    pub correct_model: String,
    /// right_alt | left_alt | right_ctrl | caps_lock
    #[serde(default = "d_hold_key")]
    pub hold_key: String,
    /// Hold shorter than this is treated as a normal key tap, not dictation.
    #[serde(default = "d_hold_ms")]
    pub hold_threshold_ms: u32,
    /// Audio is sliced into chunks of this size while speaking.
    #[serde(default = "d_chunk_ms")]
    pub chunk_ms: u32,
    /// Extra audio kept after the key release so the last word is not clipped.
    #[serde(default = "d_tail_ms")]
    pub tail_ms: u32,
    #[serde(default = "d_timeout_ms")]
    pub request_timeout_ms: u32,
    /// hinglish | hindi | english
    #[serde(default = "default_language")]
    pub language: String,
    /// Force Roman (Latin) script even when the speaker used Hindi words.
    #[serde(default = "d_true")]
    pub roman_script: bool,
    /// Run a second pass to fix grammar/spelling before pasting.
    #[serde(default = "d_true")]
    pub correct: bool,
    /// Paste into the focused window. If false, only the clipboard is updated.
    #[serde(default = "d_true")]
    pub paste: bool,
    /// Put the user's previous clipboard text back after pasting.
    #[serde(default = "d_true")]
    pub restore_clipboard: bool,
    #[serde(default = "d_true")]
    pub history: bool,
    /// Show the small pill while recording (v2 feature flag, harmless now).
    #[serde(default = "d_true")]
    pub overlay: bool,
    /// Short system beeps so the user knows it heard the key press.
    #[serde(default = "d_true")]
    pub beep: bool,
}

fn default_language() -> String {
    "hinglish".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            provider: d_provider(),
            engine: d_engine(),
            api_key: String::new(),
            groq_key: String::new(),
            providers: Vec::new(),
            model: d_model(),
            correct_model: d_correct_model(),
            hold_key: d_hold_key(),
            hold_threshold_ms: d_hold_ms(),
            chunk_ms: d_chunk_ms(),
            tail_ms: d_tail_ms(),
            request_timeout_ms: d_timeout_ms(),
            language: default_language(),
            roman_script: true,
            correct: true,
            paste: true,
            restore_clipboard: true,
            history: true,
            overlay: true,
            beep: true,
        }
    }
}

impl Config {
    pub fn load(dir: &Path) -> Config {
        let path = dir.join(CONFIG_FILE);
        let cfg: Config = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();

        // Keys are no longer read here. `cred::migrate` moves api_key.txt /
        // groq_key.txt (and any inline key left in the json) into the OS vault
        // before the app starts, so this file can never be the key's home.
        if !path.exists() {
            let _ = cfg.save(dir);
        }
        cfg
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let path = dir.join(CONFIG_FILE);
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        std::fs::write(path, text)
    }

    pub fn vocabulary(&self, dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("vocabulary.txt"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    }
}

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

// --- the one live copy ------------------------------------------------------
//
// Settings can now be changed from the window while the app is running, so the
// dictation thread reads them when a recording starts instead of holding the
// copy it was spawned with. Without this, switching the output to Clipboard
// would silently do nothing until the next restart.

static LIVE: OnceLock<Mutex<Config>> = OnceLock::new();

pub fn install(cfg: Config) {
    let slot = LIVE.get_or_init(|| Mutex::new(cfg.clone()));
    if let Ok(mut g) = slot.lock() {
        *g = cfg;
    }
}

/// The current settings. Falls back to the file when nothing was installed
/// (only reachable from a test entry point).
pub fn current() -> Config {
    if let Some(slot) = LIVE.get() {
        if let Ok(g) = slot.lock() {
            return g.clone();
        }
    }
    Config::load(&app_dir())
}

/// Change settings, write them to disk, and publish the new copy. The window
/// sends a `set` command for each control it owns; validation lives with the
/// caller so a typo in the page cannot corrupt the file.
pub fn change(dir: &Path, f: impl FnOnce(&mut Config)) -> Config {
    let mut cfg = current();
    f(&mut cfg);
    if let Err(e) = cfg.save(dir) {
        crate::log::line(&format!("config: save failed: {e}"));
    }
    install(cfg.clone());
    cfg
}
