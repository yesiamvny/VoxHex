# VoxHex

Hold **Left Alt**, speak Hinglish (or English), let go — the text lands at your cursor.
Backed by the Groq API (Whisper + LLaMA-class correction). Single .exe, no install,
everything on this drive.

---

## Setup

1. Double-click **`VoxHex.exe`** (or `start.vbs` for a silent start).
2. A tray icon appears; tooltip says `ready - hold key to talk`.
3. Open the window (tray icon double-click) → **Settings → Models** → paste your
   API key → **Connect**. The key is stored in **Windows Credential Manager** as
   `VoxHex/<provider>` — never in `VoxHex.json`, the log, or the UI.

The app starts windowless: the tray icon is the product. Right-click it and pick
**Open VoxHex** for the full window (this is what `--ui` also opens). The window is
only a view — closing it hides it and dictation keeps running.

Gemini still works: set `"provider": "gemini"` and connect a key for it in the
Models panel (stored as `VoxHex/gemini`).

---

## Daily use

| Action | Key |
|---|---|
| Start / stop dictation | **hold Left Alt**, release |
| Cancel this dictation | **Esc** while speaking |
| Open settings | right-click tray → **Open config** |
| Quit | right-click tray → **Exit** |

A quick tap (< 220 ms) still works as a normal Alt press, and it is replayed inside a
fake chord so Windows does not grab the menu bar. Alt+Tab and friends cancel the
dictation and work normally.

---

## What it actually measures (real calls, 10 s Hinglish clip)

| Stage | Model | Time |
|---|---|---|
| Transcribe, 2.5 s chunks, in parallel | `whisper-large-v3-turbo` | 1.7 – 2.8 s per chunk, ~3 – 6 s wall clock |
| Fix misheard words | `openai/gpt-oss-20b` | ~1.1 s |
| **Release → text at cursor** | | **~4.5 – 7 s** |

Accuracy on the reference clip, after correction:

> Mujhe kal tak yeh project poora karna hai. Aur Vinay ko report bhejni hai.
> OpenCode CARLINK by CopyCardina.

The last fragment is the test clip itself (a text-to-speech voice spelling out
"OpenCode ka link by Cargo"); it is not a transcription error of real speech.

Chunk latency is dominated by the network, not the model: DNS + TCP to Groq measured
1.8 s + 3.6 s on this connection, which is why the HTTP client keeps one WinHTTP
session open for the whole process (connection reuse) instead of a new handshake per
request.

---

## Why chunking is on for Groq (`chunk_ms: 2500`)

Groq gets slower than linearly with clip length: a 3 s clip came back in ~1.0 s, the
same 10 s clip took 18–26 s. Cutting it into 2.5 s pieces dropped the whole thing to
3–6 s. Chunks are cut inside pauses, never mid-word, and run in parallel.

With Gemini the opposite was true: 3 s slices made the model invent whole sentences,
so there the default was one request per dictation. `chunk_ms` is per provider — set
it to `0` if you switch back to Gemini.

---

## Echo guard (why the prompt is what it is)

Whisper treats the `prompt` argument as text that came just before the audio, so on a
quiet clip it "continues" the prompt. Measured on this build:

| Situation | Raw output |
|---|---|
| room tone, prompt with sample sentence | `Example.` |
| room tone, longer prompt | `Vinay ko.` |
| chunk starting mid-sentence | `Example:"Befo 6 tomorrow evening, and copy the` |

Three defences, in order:

1. **Local speech gate** — a quarter of the 30 ms windows must sit clearly above the
   measured room-tone floor. Silent-room runs peaked at 0.17 (a click) yet only 10–16%
   of windows were loud, so they are rejected before any request is sent.
2. **Echo check** — a transcript of ≤ 4 words that is contained in the prompt is
   dropped. Longer fragments survive even if they match the sample sentence, because
   that is real speech.
3. **Prompt-head strip** — `Example:`, `Names and terms:`, and the instruction line are
   removed from the start of every chunk before joining.

The sample sentence is kept despite the echo risk: replacing it with an unrelated
Hinglish sentence turned "mujhe kal tak" into "Madshi Kaltak". Its sounds act as a
phonetic prior.

---

## Settings (`VoxHex.json`)

| Key | Default | Meaning |
|---|---|---|
| `provider` | `groq` | `groq` or `gemini` (keys live in Credential Manager) |
| `model` | `whisper-large-v3-turbo` | speech-to-text model |
| `correct_model` | `openai/gpt-oss-20b` | correction pass |
| `hold_key` | `left_alt` | `left_alt`, `right_alt`, `right_ctrl`, `caps_lock` |
| `hold_threshold_ms` | `220` | shorter hold = normal key tap |
| `chunk_ms` | `2500` | `0` = one request per dictation |
| `tail_ms` | `350` | extra audio after release so the last word is whole |
| `request_timeout_ms` | `15000` | per-request timeout |
| `language` | `hinglish` | `hinglish` (auto-detect), `hindi`, `english` |
| `roman_script` | `true` | force Latin script, never Devanagari |
| `correct` | `true` | second pass repairs misheard words |
| `paste` | `true` | type into the focused window (else clipboard only) |
| `restore_clipboard` | `true` | put your previous clipboard text back |
| `history` | `true` | append to `history/YYYY-MM-DD.md` |
| `overlay` | `true` | reserved for the on-screen pill |
| `beep` | `true` | short system beeps: listening, done, failed |

Settings are read on start; restart from the tray after editing.

---

## Build

Needs Rust (GNU target), MinGW-w64 (`gcc` + `windres` on `PATH`) and the
WebView2 runtime.

```
cargo build --release
copy target\release\dictate.exe dist\VoxHex.exe
copy ui\index.html ui\app.js ui\app.css ui\tokens.css ui\host.* dist\ui\
```

`dist\VoxHex.ico` (embedded into the exe and loaded by the tray) and
`WebView2Loader.dll` must sit next to `VoxHex.exe`. The UI is loaded from
`dist\ui\`, so copy it after every UI change.

---

## Testing without a microphone

```
VoxHex.exe --test-audio test\hinglish.wav
```

Writes `test-out.txt` next to the exe with per-chunk round trips, timings, and the
raw vs corrected text. Useful for comparing models or a new key without talking.

## Testing the real microphone

```
VoxHex.exe --test-mic 5
```

Records 5 seconds from the default input device, then runs the exact release path
(tail, transcribe, correct) and writes the result to `test-out.txt`, including the
gate's floor/peak numbers so a noisy room can be diagnosed.

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| Pill says `API key missing` | open the window → Settings → Models → Connect a key |
| Nothing pastes | open `VoxHex.log`; if `paste: SendInput refused`, the target is elevated |
| Tray icon missing | run again; `VoxHex.log` says `tray icon add failed` |
| `mic error` in tooltip | no input device, or it is in exclusive use |
| Works in Notepad, not in an app | elevated windows block synthetic input — run VoxHex as admin too |
| Tooltip says `API error - see log` | the log has the HTTP status (429 = out of quota) |
| Text is slow (10 s+) | network variance; check `VoxHex.log` for per-chunk times |
| Window opens blank/white | `ui\` and `WebView2Loader.dll` must sit next to `VoxHex.exe`; the log says `ui: page loaded` when the page is in |

Logs: **`VoxHex.log`**. History: **`history/`**.

---

## What it sends where

Audio chunks go to `api.groq.com/openai/v1/audio/transcriptions` and the text-only
correction pass to `/chat/completions`, with your own key. Nothing else leaves the
machine. No telemetry, no account.

Groq free tier: ~2 hours of audio per day and 20 requests per minute, which is far
more than dictation uses. A 429 in the log means that limit was hit.
