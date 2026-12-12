// Transcript history: one markdown file per day, kept next to the exe.
//
// The same file list is also the Recent list in the window, so there is no
// second store to keep in sync. It is loaded once at startup and kept current
// in memory; Phase 3 will grow this into the Library.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub const HISTORY_DIR: &str = "history";

/// Kept short: the window shows one line each.
const RECENT_MAX: usize = 3;
const TEXT_MAX_CHARS: usize = 90;

#[derive(Clone, Debug)]
pub struct Recent {
    /// HH:MM
    pub time: String,
    pub text: String,
}

static RECENT: Mutex<Vec<Recent>> = Mutex::new(Vec::new());
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Read the newest entries from disk. Called once at startup.
pub fn load(dir: &Path) {
    let folder = dir.join(HISTORY_DIR);
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&folder) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "md").unwrap_or(false))
            .collect(),
        Err(_) => Vec::new(),
    };
    // File names are dates, so sorting them is sorting by day.
    files.sort();

    let mut items: Vec<Recent> = Vec::new();
    let mut total = 0usize;
    for path in files.iter().rev() {
        let body = match std::fs::read(path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => continue,
        };
        let lines: Vec<&str> = body.lines().filter(|l| l.starts_with("- **")).collect();
        total += lines.len();
        for line in lines.iter().rev() {
            if items.len() >= RECENT_MAX {
                break;
            }
            if let Some(r) = parse_entry(line) {
                items.push(r);
            }
        }
    }

    COUNT.store(total, Ordering::Relaxed);
    if let Ok(mut g) = RECENT.lock() {
        *g = items;
    }
}

fn parse_entry(line: &str) -> Option<Recent> {
    let rest = line.trim().strip_prefix("- **")?;
    let (time, after) = rest.split_once("**")?;
    // "06:44:06" -> "06:44"
    let short = time.get(0..5).unwrap_or(time).trim().to_string();
    let mut text: String = after
        .trim_start_matches(|c: char| c.is_whitespace() || c == '—' || c == '–' || c == '-')
        .trim()
        .chars()
        .take(TEXT_MAX_CHARS)
        .collect();
    // The app's rule is Hinglish in Roman letters. Older history files may
    // still hold Devanagari, so the display keeps that promise even for them.
    if text.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c)) {
        text = crate::openai_compat::romanize_devanagari(&text);
    }
    if text.is_empty() {
        return None;
    }
    Some(Recent { time: short, text })
}

pub fn recent() -> Vec<Recent> {
    RECENT.lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed)
}

/// Short timestamp for the provider record ("2026-12-10 14:33").
pub fn stamp() -> String {
    let (y, m, d, hh, mm, _) = now_parts();
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

pub fn append(dir: &Path, text: &str) {
    let folder = dir.join(HISTORY_DIR);
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let (y, m, d, hh, mm, ss) = now_parts();
    let path = folder.join(format!("{y:04}-{m:02}-{d:02}.md"));
    let fresh = !path.exists();
    let mut f = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut block = String::new();
    if fresh {
        block.push_str(&format!("# {y:04}-{m:02}-{d:02}\n\n"));
    }
    block.push_str(&format!("- **{hh:02}:{mm:02}:{ss:02}** — {}\n", text.trim()));
    let _ = f.write_all(block.as_bytes());
    let _ = f.flush();

    // Keep the in-memory list (and the counter) in step without re-reading.
    if let Some(r) = parse_entry(&format!("- **{hh:02}:{mm:02}:{ss:02}** — {}", text.trim())) {
        if let Ok(mut g) = RECENT.lock() {
            g.insert(0, r);
            g.truncate(RECENT_MAX);
        }
    }
    COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Write one transcript as a .txt next to the exe. Returns the path so the
/// window can show exactly where it went.
pub fn save(dir: &Path, text: &str) -> std::io::Result<PathBuf> {
    let folder = dir.join("transcripts");
    std::fs::create_dir_all(&folder)?;
    let (y, m, d, hh, mm, ss) = now_parts();
    let path = folder.join(format!(
        "voxhex-{y:04}-{m:02}-{d:02}-{hh:02}{mm:02}{ss:02}.txt"
    ));
    std::fs::write(&path, text)?;
    Ok(path)
}

fn now_parts() -> (i64, u32, u32, u32, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32)
}

/// Howard Hinnant's days-from-civil, inverted.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
