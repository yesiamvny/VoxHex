// Offline self-test: transcribe a WAV file and write the result next to the
// exe. Lets us verify the API key, the model and the prompt quality without
// touching the microphone.
//
//   dictate.exe --test-audio path\to\clip.wav

use crate::audio::{pause_boundary, resample, wav_bytes, TARGET_RATE};
use crate::config::Config;
use crate::engine::Engine;
use std::path::Path;

pub fn run(cfg: &Config, dir: &Path, file: &str, vocab: &[String]) {
    let mut report = String::new();
    report.push_str(&format!("file: {file}\nmodel: {}\n", cfg.model));

    let loaded = match load_wav(file) {
        Ok(v) => v,
        Err(e) => {
            report.push_str(&format!("ERROR reading wav: {e}\n"));
            write(dir, &report);
            return;
        }
    };
    report.push_str(&format!(
        "audio: {:.2}s at {} Hz -> 16 kHz\n",
        loaded.seconds, loaded.rate
    ));

    // chunk_ms = 0 mirrors the app's single-shot default: the whole clip goes
    // out as one request so the model always has the full sentence context.
    let single_shot = cfg.chunk_ms == 0;
    let chunk_ms = if single_shot { 0 } else { cfg.chunk_ms.max(1500) as usize };
    let chunk_len = if single_shot {
        loaded.samples.len().max(1)
    } else {
        (TARGET_RATE as usize * chunk_ms) / 1000
    };
    let mut test_cfg = cfg.clone();
    test_cfg.request_timeout_ms = cfg.request_timeout_ms + 20_000;
    let engine = Engine::from_cfg(&test_cfg);

    let started = std::time::Instant::now();
    let mut pieces: Vec<String> = Vec::new();
    let mut offset = 0usize;
    let mut seq = 0usize;
    let min_len = chunk_len;
    let max_len = if single_shot {
        chunk_len
    } else {
        (TARGET_RATE as usize * (chunk_ms + 1600)) / 1000
    };
    while offset < loaded.samples.len() {
        // Same rule the live app uses: cut on a pause, never mid-word.
        let end = match pause_boundary(&loaded.samples, offset, min_len, max_len) {
            Some(c) => c,
            None => (offset + max_len).min(loaded.samples.len()),
        };
        let chunk = &loaded.samples[offset..end];
        let wav = wav_bytes(chunk, TARGET_RATE);
        let hint = pieces.last().cloned();
        let t0 = std::time::Instant::now();
        match engine.transcribe(&wav, vocab, hint.as_deref()) {
            Ok(t) => {
                report.push_str(&format!(
                    "chunk {seq} ({} ms, {} ms round trip): {t}\n",
                    (end - offset) * 1000 / TARGET_RATE as usize,
                    t0.elapsed().as_millis()
                ));
                if !t.trim().is_empty() {
                    pieces.push(t);
                }
            }
            Err(e) => report.push_str(&format!("chunk {seq} FAILED: {}\n", e.message())),
        }
        offset = end;
        seq += 1;
    }

    let joined = pieces
        .iter()
        .map(|s| crate::text::strip_prompt_artifacts(s))
        .collect::<Vec<_>>()
        .join(" ");
    let joined = crate::text::postprocess(&joined, cfg.roman_script);
    report.push_str(&format!("\ntranscribe time: {} ms\n", started.elapsed().as_millis()));

    let mut final_text = joined.clone();
    if cfg.correct && !joined.is_empty() {
        let t0 = std::time::Instant::now();
        match engine.correct(&joined, cfg.roman_script, vocab) {
            Ok(t) if !t.trim().is_empty() => {
                final_text = crate::text::postprocess(&t, cfg.roman_script);
                report.push_str(&format!("correction time: {} ms\n", t0.elapsed().as_millis()));
            }
            Ok(_) => {}
            Err(e) => report.push_str(&format!("correction FAILED: {}\n", e.message())),
        }
    }

    report.push_str(&format!(
        "\nraw:\n{joined}\n\nfinal:\n{final_text}\n\ntotal: {} ms\n",
        started.elapsed().as_millis()
    ));
    write(dir, &report);
}

fn write(dir: &Path, report: &str) {
    let path = dir.join("test-out.txt");
    let _ = std::fs::write(&path, report);
    crate::log::line(&format!("self-test written to {}", path.display()));
}

struct Loaded {
    samples: Vec<f32>,
    rate: u32,
    seconds: f32,
}

fn load_wav(path: &str) -> Result<Loaded, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let rate = spec.sample_rate;
    let channels = spec.channels.max(1) as usize;

    let mut mono: Vec<f32> = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, s) in reader.samples::<f32>().enumerate() {
                let v = s.map_err(|e| e.to_string())?;
                if i % channels == 0 {
                    mono.push(v);
                }
            }
        }
        hound::SampleFormat::Int => {
            let max = match spec.bits_per_sample {
                8 => 128.0,
                16 => 32768.0,
                24 => 8_388_608.0,
                _ => 2_147_483_648.0,
            };
            for (i, s) in reader.samples::<i32>().enumerate() {
                let v = s.map_err(|e| e.to_string())? as f32 / max;
                if i % channels == 0 {
                    mono.push(v);
                }
            }
        }
    }

    let seconds = if rate > 0 {
        mono.len() as f32 / rate as f32
    } else {
        0.0
    };
    let samples = resample(&mono, rate, TARGET_RATE);
    Ok(Loaded { samples, rate, seconds })
}
