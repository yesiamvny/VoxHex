// Tiny audio feedback: a short click when the key goes down, another on
// release. Generated in memory as WAV and played with PlaySound, because Beep()
// can only make long square-ish tones — a click needs a fast decay instead.
//
// SND_ASYNC returns immediately, so the session thread never waits for a sound.
// The first version was a 22 ms sine at 0.55 gain, which was inaudible on a
// laptop with the volume at the usual level; these are longer, brighter and
// start with a noise transient so they read as a "tick" rather than a hum.

use std::sync::OnceLock;
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const SND_PACING: u32 = SND_ASYNC | SND_MEMORY | SND_NODEFAULT;

/// Click: a short noise transient (the "tick") plus a fast-decaying tone.
fn click_wav(f0: f32, f1: f32, ms: u32, gain: f32, noise: f32) -> Vec<u8> {
    const RATE: u32 = 44_100;
    let n = (RATE as f32 * ms as f32 / 1000.0) as usize;
    let mut samples = Vec::with_capacity(n);
    let mut phase = 0f32;
    let mut seed: u32 = 0x9e37_79b9;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let f = f0 + (f1 - f0) * p;
        phase += 2.0 * std::f32::consts::PI * f / RATE as f32;

        // Deterministic white noise, only in the first 4 ms.
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let rnd = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let transient = if i < (RATE as f32 * 0.004) as usize {
            rnd * noise
        } else {
            0.0
        };

        let env = (-5.0 * p).exp() * (1.0 - p).powi(2);
        samples.push((phase.sin() + transient) * env * gain);
    }
    crate::audio::wav_bytes(&samples, RATE)
}

fn wav(which: &'static str) -> &'static [u8] {
    static PRESS: OnceLock<Vec<u8>> = OnceLock::new();
    static RELEASE: OnceLock<Vec<u8>> = OnceLock::new();
    static FAIL: OnceLock<Vec<u8>> = OnceLock::new();
    match which {
        // Bright, clearly audible: "I am recording".
        "press" => PRESS.get_or_init(|| click_wav(1_700.0, 1_050.0, 40, 0.95, 0.55)),
        // Softer and lower: "your text is in".
        "release" => RELEASE.get_or_init(|| click_wav(1_000.0, 640.0, 32, 0.60, 0.30)),
        // Low thud: nothing usable.
        _ => FAIL.get_or_init(|| click_wav(400.0, 180.0, 95, 0.65, 0.25)),
    }
}

fn play(which: &'static str) {
    let bytes = wav(which);
    let ptr = bytes.as_ptr() as *const u16;
    unsafe {
        // Cosmetic only: a muted device or a policy error must not matter, but
        // a failure has to be visible in the log or it looks like a bug.
        let ok = PlaySoundW(ptr, std::ptr::null_mut(), SND_PACING);
        if ok == 0 {
            crate::log::line(&format!("sound: PlaySound failed for {which}"));
        }
    }
}

/// The key went down: the app has the microphone.
pub fn listening() {
    play("press");
}

/// The text is in the document.
pub fn done() {
    play("release");
}

/// Nothing usable came back, or the mic failed.
pub fn failed() {
    play("fail");
}

/// Play every cue once, with a gap, so the sound side can be checked without
/// dictating. Used by `--test-sound`.
pub fn selftest() -> String {
    let mut out = String::new();
    for which in ["press", "release", "fail"] {
        let bytes = wav(which);
        let ptr = bytes.as_ptr() as *const u16;
        let ok = unsafe { PlaySoundW(ptr, std::ptr::null_mut(), SND_PACING) };
        out.push_str(&format!(
            "{which}: {} bytes, PlaySound -> {}\n",
            bytes.len(),
            if ok == 0 { "FAILED" } else { "ok" }
        ));
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    out
}
