// The dictation session: hold -> record + stream chunks -> release -> join ->
// correct -> paste.
//
// There is exactly one recording implementation. The keyboard hook and the
// mic button in the window both end up as events on this channel, so a click
// can never start a second microphone alongside a held key.

use crate::audio::{self, Recorder, TARGET_RATE};
use crate::config::Config;
use crate::engine::Engine;
use crate::hotkey::Event;
use crate::state::Origin;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Set once at startup so the window can talk to the running session.
static CONTROL: Mutex<Option<Sender<Event>>> = Mutex::new(None);

pub fn spawn(dir: PathBuf) -> Sender<Event> {
    let (tx, rx) = channel();
    if let Ok(mut g) = CONTROL.lock() {
        *g = Some(tx.clone());
    }
    std::thread::Builder::new()
        .name("session".into())
        .spawn(move || run(dir, rx))
        .ok();
    tx
}

/// Send an event to the session (the window's mic button).
pub fn request(ev: Event) -> bool {
    match CONTROL.lock() {
        Ok(g) => match g.as_ref() {
            Some(tx) => tx.send(ev).is_ok(),
            None => false,
        },
        Err(_) => false,
    }
}

fn run(dir: PathBuf, rx: Receiver<Event>) {
    let mut active: Option<Active> = None;

    loop {
        match rx.recv_timeout(Duration::from_millis(60)) {
            Ok(Event::HoldStart) => {
                if active.is_none() {
                    active = begin(Origin::Hotkey, &dir);
                }
            }
            // The window's mic button: start when idle, stop when the window
            // started it. While the hotkey owns the session a click is ignored:
            // the user's finger is still on the key and letting go is what ends
            // that recording. Two microphones must never run at once.
            Ok(Event::Toggle) => match active.as_ref().map(|a| a.origin) {
                None => active = begin(Origin::Ui, &dir),
                Some(Origin::Ui) => {
                    if let Some(a) = active.take() {
                        finish(a, &dir);
                    }
                }
                Some(_) => crate::log::line("ui: mic click ignored - hotkey session is live"),
            },
            Ok(Event::HoldEnd) => {
                if let Some(a) = active.take() {
                    finish(a, &dir);
                }
            }
            Ok(Event::Cancel) => {
                if let Some(mut a) = active.take() {
                    a.abort();
                    crate::state::clear();
                    crate::tray::set_status("ready - hold key to talk");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if let Some(a) = active.as_mut() {
            a.pump();
        }
    }
}

/// Start the one microphone. Settings are read here, not at launch, so a
/// change in the window applies to the next dictation.
fn begin(origin: Origin, dir: &Path) -> Option<Active> {
    let cfg = crate::config::current();
    let vocab = cfg.vocabulary(dir);
    crate::tray::set_status("listening...");
    crate::state::begin(origin, crate::paste::foreground_window());
    if cfg.beep {
        crate::feedback::listening();
    }
    let beep = cfg.beep;
    match Active::start(cfg, origin, &vocab) {
        Ok(a) => {
            crate::log::line(&format!("session: recording ({origin:?})"));
            Some(a)
        }
        Err(e) => {
            crate::log::line(&format!("start failed: {e}"));
            crate::tray::set_status("mic error - see log");
            crate::state::failed("Microphone unavailable — check Windows privacy settings");
            if beep {
                crate::feedback::failed();
            }
            None
        }
    }
}

fn finish(mut a: Active, dir: &Path) {
    // Where should Insert At Cursor go? The window that has focus when the
    // recording ends is usually the one the user was dictating into. If it is
    // VoxHex itself (mic clicked from the window, user never left it) keep the
    // window captured at the start.
    let fg = crate::paste::foreground_window();
    let me = crate::webview::hwnd();
    if fg != 0 && fg != me && fg != a.target {
        a.target = fg;
        crate::state::set_target(fg);
    }
    crate::tray::set_status("transcribing...");
    crate::state::transcribing();
    let started = Instant::now();
    let (text, err_msg) = a.finish();
    let ms = started.elapsed().as_millis();

    if text.is_empty() {
        let why = if a.failed {
            if !err_msg.is_empty() {
                err_msg.clone()
            } else {
                "Transcription failed — see VoxHex.log".to_string()
            }
        } else {
            "No speech detected".to_string()
        };
        crate::log::line(&format!("empty result: {why}"));
        crate::tray::set_status(if a.failed {
            "API error - see log"
        } else {
            "no speech"
        });
        crate::state::failed(&why);
        if a.cfg.beep {
            crate::feedback::failed();
        }
        return;
    }

    let preview: String = text.chars().take(120).collect();
    crate::log::line(&format!(
        "result ({} chars, {ms}ms): {preview}",
        text.chars().count()
    ));
    let mut ok = true;
    if a.origin != Origin::Ui {
        // Only the hotkey path auto-pastes: the user is in another app and
        // expects the words there. A mic click started in the window keeps the
        // text in the window, where Copy / Insert At Cursor are explicit.
        if a.target != 0 && crate::paste::foreground_window() != a.target {
            if !crate::paste::focus_window(a.target) {
                crate::log::line("could not restore focus; pasting anyway");
            }
        }
        ok = crate::paste::deliver(&text, a.cfg.paste, a.cfg.restore_clipboard);
    }
    if a.cfg.history {
        crate::history::append(dir, &text);
    }
    // Show what was actually delivered: the live view is per-chunk and not yet
    // corrected or capitalised.
    crate::state::set_text(&text);
    crate::tray::set_status(if ok {
        "ready - hold key to talk"
    } else {
        "ready (clipboard failed)"
    });
    crate::state::done();
    if a.cfg.beep {
        crate::feedback::done();
    }
}

pub struct Active {
    rec: Recorder,
    rate: u32,
    pending: Vec<f32>,
    target: isize,
    engine: Engine,
    vocab: Vec<String>,
    results: Arc<Mutex<BTreeMap<u32, String>>>,
    errors: Arc<std::sync::atomic::AtomicBool>,
    /// One mapped line (Hinglish) from the last failed request, so an empty
    /// result can say *why* it is empty instead of guessing.
    last_error: Arc<Mutex<String>>,
    /// True when the last finish() lost at least one request to an API error,
    /// so "nothing came back" can be reported as a failure rather than silence.
    pub failed: bool,
    sent: u32,
    chunk_samples: usize,
    max_samples: usize,
    hint: String,
    /// Settings for this recording, read when it started.
    cfg: Config,
    /// Where Insert At Cursor sends text when the request comes from the window.
    origin: Origin,
}

impl Active {
    fn start(cfg: Config, origin: Origin, vocab: &[String]) -> Result<Active, String> {
        let rec = Recorder::start()?;
        let rate = rec.sample_rate();
        let chunk_samples = ((cfg.chunk_ms as u64 * TARGET_RATE as u64) / 1000) as usize;
        let max_samples = (((cfg.chunk_ms + 1600) as u64 * TARGET_RATE as u64) / 1000) as usize;
        Ok(Active {
            rec,
            rate,
            pending: Vec::new(),
            target: crate::paste::foreground_window(),
            engine: Engine::from_cfg(&cfg),
            vocab: vocab.to_vec(),
            results: Arc::new(Mutex::new(BTreeMap::new())),
            errors: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_error: Arc::new(Mutex::new(String::new())),
            failed: false,
            sent: 0,
            chunk_samples,
            max_samples,
            hint: String::new(),
            cfg,
            origin,
        })
    }

    fn pump(&mut self) {
        let raw = self.rec.drain();
        if !raw.is_empty() {
            let mono = audio::resample(&raw, self.rate, TARGET_RATE);
            // Newest 60 ms drive the bars, so they move with the voice while the
            // user is still talking. One value feeds both the window and the
            // pill; each smooths it for its own frame rate.
            let tail = mono.len().saturating_sub(TARGET_RATE as usize * 6 / 100);
            let level = audio::rms(&mono[tail..]);
            // A laptop mic with AGC rarely clears ~0.25; scale so ordinary
            // speech fills most of the bar height.
            crate::state::set_level((level * 5.0).min(1.0));
            self.pending.extend(mono);
        }
        self.slice();
        self.refresh_hint();
    }

    /// Cut the recording into chunks, but prefer to cut inside a pause instead
    /// of at a fixed offset: a slice that ends mid-word loses that word, and a
    /// slice that starts mid-sentence makes the model invent a new sentence.
    fn slice(&mut self) {
        // chunk_ms = 0 means single-shot: keep everything and send one request
        // when the key is released. Parcel-based transcription is fast but
        // Gemini invents sentences on short slices, so that is opt-in only.
        if self.chunk_samples == 0 {
            return;
        }
        loop {
            if self.pending.len() < self.chunk_samples {
                return;
            }
            let cut = match audio::pause_boundary(&self.pending, 0, self.chunk_samples, self.max_samples) {
                Some(c) => c,
                None if self.pending.len() >= self.max_samples => self.max_samples,
                None => return, // keep buffering, silence is still coming
            };
            let chunk: Vec<f32> = self.pending.drain(..cut).collect();
            self.dispatch(chunk);
        }
    }

    fn refresh_hint(&mut self) {
        if let Ok(map) = self.results.lock() {
            if let Some((_, last)) = map.iter().next_back() {
                if !last.is_empty() {
                    self.hint = last.clone();
                }
            }
        }
        self.publish();
    }

    /// Publish everything that is finished *and ordered*: chunk 3 may come back
    /// before chunk 2, and showing it early would put the sentence out of order.
    fn publish(&mut self) {
        let mut out = String::new();
        if let Ok(map) = self.results.lock() {
            for i in 0..self.sent {
                let Some(text) = map.get(&i) else { break };
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&crate::text::strip_prompt_artifacts(text));
            }
        }
        if !out.is_empty() {
            crate::state::set_text(&out);
        }
    }

    fn dispatch(&mut self, chunk: Vec<f32>) {
        let seq = self.sent;
        self.sent += 1;
        let results = self.results.clone();

        if !audio::has_speech(&chunk) {
            // Numbers in the log mean a "no speech" complaint can be told apart
            // from a quiet voice without another test run.
            let (floor, peak, wins) = audio::speech_stats(&chunk);
            let bar = (floor * 1.6).max(0.012);
            let above = wins.iter().filter(|&&r| r > bar).count();
            crate::log::line(&format!(
                "chunk {seq} skipped: no speech (floor {floor:.4} peak {peak:.4} above {above}/{})",
                wins.len()
            ));
            if let Ok(mut m) = results.lock() {
                m.insert(seq, String::new());
            }
            return;
        }

        let wav = audio::wav_bytes(&chunk, TARGET_RATE);
        let peak = audio::speech_stats(&chunk).1;
        let engine = self.engine.clone();
        let vocab = self.vocab.clone();
        let hint = self.hint.clone();
        let errors = self.errors.clone();
        let last_error = self.last_error.clone();
        std::thread::Builder::new()
            .name(format!("stt-{seq}"))
            .spawn(move || {
                let text = match engine.transcribe(&wav, &vocab, Some(&hint)) {
                    Ok(t) => t,
                    Err(e) => {
                        crate::log::line(&format!("chunk {seq} failed: {}", e.message()));
                        errors.store(true, std::sync::atomic::Ordering::Relaxed);
                        if let Ok(mut err) = last_error.lock() {
                            *err = e.message();
                        }
                        String::new()
                    }
                };
                // Whisper answers a faint clip with a stray word ("Hrshh!",
                // "Terima kasih"). Speech that quiet cannot carry a real
                // sentence, so one or two words at low level are treated as
                // noise instead of being pasted into the document.
                let words = text.split_whitespace().count();
                let text = if peak < 0.05 && words <= 2 {
                    if !text.is_empty() {
                        crate::log::line(&format!(
                            "chunk {seq} dropped: weak audio (peak {peak:.4}), short result {text:?}"
                        ));
                    }
                    String::new()
                } else {
                    text
                };
                if let Ok(mut m) = results.lock() {
                    m.insert(seq, text);
                }
            })
            .ok();
    }

    fn finish(&mut self) -> (String, String) {
        // Keep listening a moment past the key release so the last word is whole.
        std::thread::sleep(Duration::from_millis(self.cfg.tail_ms as u64));
        self.pump();
        self.rec.stop();
        let raw = self.rec.drain();
        if !raw.is_empty() {
            self.pending
                .extend(audio::resample(&raw, self.rate, TARGET_RATE));
        }
        // Flush what is left, but only when it holds real speech. A few hundred
        // milliseconds of room noise is enough to make the model invent a
        // whole sentence, and that would land in the user's document.
        if self.pending.len() >= (TARGET_RATE as usize / 2) && audio::has_speech(&self.pending) {
            let chunk = std::mem::take(&mut self.pending);
            self.dispatch(chunk);
        }

        let deadline = Instant::now() + Duration::from_millis(self.cfg.request_timeout_ms as u64 + 4000);
        loop {
            let done = self.results.lock().map(|m| m.len()).unwrap_or(0) as u32;
            if done >= self.sent || Instant::now() > deadline {
                break;
            }
            // Show each chunk as it lands, even while waiting for the rest.
            self.publish();
            std::thread::sleep(Duration::from_millis(20));
        }

        let map = self
            .results
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        let joined = (0..self.sent)
            .filter_map(|i| map.get(&i).cloned())
            .filter(|s| !s.trim().is_empty())
            // Each chunk can start with the words Whisper was primed with
            // ("Example:\"Befo 6 tomorrow..."), so clean them one by one before
            // joining; a whole-text prefix check would miss the middle ones.
            .map(|s| crate::text::strip_prompt_artifacts(&s))
            .collect::<Vec<_>>()
            .join(" ");

        let joined = crate::text::postprocess(&joined, self.cfg.roman_script);
        self.failed = self.errors.load(std::sync::atomic::Ordering::Relaxed);
        
        // Retrieve the last error message
        let err_msg = self.last_error.lock().map(|m| m.clone()).unwrap_or_default();
        
        if joined.is_empty() {
            return (String::new(), err_msg);
        }

        if self.cfg.correct {
            match self.engine.correct(&joined, self.cfg.roman_script, &self.vocab) {
                Ok(t) if !t.trim().is_empty() => (crate::text::postprocess(&t, self.cfg.roman_script), String::new()),
                _ => (joined, String::new()),
            }
        } else {
            (joined, String::new())
        }
    }

    fn abort(&mut self) {
        self.rec.stop();
        let _ = self.rec.drain();
        self.pending.clear();
    }

    /// Diagnostics for `--test-mic`: record from the real device for `secs`,
    /// then run the exact release path (tail, transcribe, correct).
    pub fn mic_test(cfg: &Config, vocab: &[String], secs: f32) -> String {
        let started = Instant::now();
        let mut a = match Active::start(cfg.clone(), Origin::None, vocab) {
            Ok(a) => a,
            Err(e) => return format!("mic start failed: {e}\n"),
        };
        let mut out = format!(
            "mic: {} Hz, {} ch target {} Hz\nrecording {:.1}s - speak now\n",
            a.rate,
            "mono-downmix",
            TARGET_RATE,
            secs
        );
        let until = Instant::now() + Duration::from_millis((secs * 1000.0) as u64);
        while Instant::now() < until {
            a.pump();
            std::thread::sleep(Duration::from_millis(50));
        }
        let seconds = a.pending.len() as f32 / TARGET_RATE as f32;
        let (floor, peak, wins) = audio::speech_stats(&a.pending);
        let bar = (floor * 1.6).max(0.012);
        let above = wins.iter().filter(|&&r| r > bar).count();
        out.push_str(&format!(
            "buffered {:.2}s, rms {:.4}, floor {:.4}, peak {:.4}, above {}/{} (bar {:.4}), speech {}\n",
            seconds,
            audio::rms(&a.pending),
            floor,
            peak,
            above,
            wins.len(),
            bar,
            if audio::has_speech(&a.pending) { "detected" } else { "not detected" }
        ));
        let (text, err_msg) = a.finish();
        out.push_str(&format!("release -> text in {} ms\n", started.elapsed().as_millis()));
        out.push_str(&format!("text: {text}\n"));
        if !err_msg.is_empty() {
            out.push_str(&format!("error: {err_msg}\n"));
        }
        out
    }
}
