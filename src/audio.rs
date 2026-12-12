// Microphone capture with cpal (WASAPI) and conversion to the single format we
// send to Gemini: mono, 16 kHz, 16-bit PCM WAV.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const TARGET_RATE: u32 = 16_000;

struct Inner {
    shared: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    rate: u32,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.handle.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

#[derive(Clone)]
pub struct Recorder {
    inner: Arc<Inner>,
}

impl Recorder {
    pub fn start() -> Result<Recorder, String> {
        let shared = Arc::new(Mutex::new(Vec::<f32>::with_capacity(TARGET_RATE as usize * 30)));
        let stop = Arc::new(AtomicBool::new(false));
        let rate_slot = Arc::new(Mutex::new(0u32));

        let (shared2, stop2, rate2) = (shared.clone(), stop.clone(), rate_slot.clone());
        let handle = std::thread::Builder::new()
            .name("mic".into())
            .spawn(move || {
                if let Err(e) = run_capture(shared2, stop2, rate2) {
                    crate::log::line(&format!("mic error: {e}"));
                }
            })
            .map_err(|e| format!("cannot start mic thread: {e}"))?;

        // Wait briefly for the device to report its rate.
        for _ in 0..80 {
            if *rate_slot.lock().unwrap() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let rate = *rate_slot.lock().unwrap();
        if rate == 0 {
            stop.store(true, Ordering::Relaxed);
            let _ = handle.join();
            return Err("microphone did not start".into());
        }

        Ok(Recorder {
            inner: Arc::new(Inner {
                shared,
                stop,
                rate,
                handle: Mutex::new(Some(handle)),
            }),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.inner.rate
    }

    /// Copy out everything captured since the last drain.
    pub fn drain(&self) -> Vec<f32> {
        let mut g = self.inner.shared.lock().unwrap();
        std::mem::take(&mut *g)
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.inner.handle.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

fn run_capture(
    shared: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    rate_slot: Arc<Mutex<u32>>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "no input device".to_string())?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("default_input_config: {e}"))?;

    let device_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    *rate_slot.lock().unwrap() = device_rate;
    crate::log::line(&format!("mic: {device_rate} Hz, {channels} ch, {format:?}"));

    let err_fn = |e| crate::log::line(&format!("stream error: {e}"));

    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, &shared, channels, err_fn, |v| v),
        cpal::SampleFormat::I16 => {
            build::<i16>(&device, &config, &shared, channels, err_fn, |v| v as f32 / 32768.0)
        }
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, &shared, channels, err_fn, |v| {
            (v as f32 - 32768.0) / 32768.0
        }),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| format!("build_input_stream: {e}"))?;

    stream.play().map_err(|e| format!("play: {e}"))?;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(stream);
    Ok(())
}

fn build<T: cpal::SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: &Arc<Mutex<Vec<f32>>>,
    channels: usize,
    err_fn: fn(cpal::StreamError),
    to_f32: fn(T) -> f32,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let buf = shared.clone();
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mut g = match buf.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if channels <= 1 {
                for &s in data {
                    g.push(to_f32(s));
                }
            } else {
                for frame in data.chunks(channels) {
                    let mut sum = 0.0f32;
                    for &s in frame {
                        sum += to_f32(s);
                    }
                    g.push(sum / channels as f32);
                }
            }
            // Never let a runaway session eat memory.
            if g.len() > TARGET_RATE as usize * 120 {
                let cut = g.len() - TARGET_RATE as usize * 120;
                g.drain(..cut);
            }
        },
        err_fn,
        None,
    )
}

/// Name of the microphone the recorder will use, for the window's chip row.
/// Asked once at startup: cpal enumerates devices on the same WASAPI thread the
/// stream uses, so it is not something to call per frame.
pub fn input_device_name() -> String {
    let host = cpal::default_host();
    host.default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_else(|| "Default input".to_string())
}

/// Simple linear resampler. Good enough for speech at these ratios.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == 0 || to == 0 {
        return Vec::new();
    }
    if from == to {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input.get(idx).copied().unwrap_or(0.0);
        let b = input.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// 16-bit mono PCM WAV.
pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Rough RMS so we can skip silent chunks instead of paying for them.
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt()
}

/// Cheap local gate: is there speech in here, or just a steady room tone?
///
/// A laptop mic with automatic gain puts steady fan/room noise around -20 dBFS,
/// which is loud enough to pass any fixed threshold. What separates speech from
/// a room is dynamics: speech has loud windows far above the quiet floor.
/// Worst case a false positive just costs one normal request, while a false
/// negative would drop the user's words, so the test stays generous.
pub fn has_speech(samples: &[f32]) -> bool {
    if samples.len() < 480 * 3 {
        return rms(samples) > 0.02;
    }
    let (_, peak, _) = speech_stats(samples);

    // Reject only near-silence. An earlier version also demanded that a share
    // of windows sat above the room floor, and that rejected real speech from a
    // quiet speaker: a live attempt measured peak 0.065 with 19/85 loud windows
    // and was thrown away. A wasted request is much cheaper than a lost
    // sentence, so anything above a whisper gets through. Short junk that still
    // slips by is filtered on the result side (see session::dispatch).
    peak > 0.025
}

/// (20th-percentile window level, loudest window, all window levels) at 30 ms.
/// Exposed so `--test-mic` can print what the gate actually saw.
pub fn speech_stats(samples: &[f32]) -> (f32, f32, Vec<f32>) {
    const WIN: usize = 480; // 30 ms at 16 kHz
    let mut windows: Vec<f32> = Vec::new();
    let mut i = 0;
    while i + WIN <= samples.len() {
        windows.push(rms(&samples[i..i + WIN]));
        i += WIN;
    }
    if windows.is_empty() {
        return (0.0, 0.0, windows);
    }
    let mut sorted = windows.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let floor = sorted[sorted.len() / 5]; // 20th percentile ~ room tone
    let peak = *sorted.last().unwrap();
    (floor, peak, windows)
}

/// Cut point inside the first pause between `start + min_len` and
/// `start + max_len`, so a chunk never ends in the middle of a word.
///
/// Returns an absolute index (exclusive). `None` means "no pause yet": the
/// caller should keep buffering, or hard-cut at `start + max_len` if it has
/// already waited long enough.
pub fn pause_boundary(samples: &[f32], start: usize, min_len: usize, max_len: usize) -> Option<usize> {
    const WINDOW: usize = 800; // 50 ms: comfortably inside a word gap
    const HOP: usize = 480; // 30 ms
    const QUIET: f32 = 0.006;

    let lo = start.saturating_add(min_len);
    let hi = start.saturating_add(max_len).min(samples.len());
    if hi < lo + WINDOW {
        return None;
    }
    let mut i = lo;
    while i + WINDOW <= hi {
        if rms(&samples[i..i + WINDOW]) < QUIET {
            return Some(i + WINDOW);
        }
        i += HOP;
    }
    None
}
