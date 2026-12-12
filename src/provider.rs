// Providers are OpenAI-compatible speech endpoints. The client is generic
// (`openai_compat`); this module is the registry: what the presets are, which
// one is active, what the last connection test found.
//
// The key itself is NOT here. It lives in the Windows Credential Manager under
// VoxHex/<id>, and only `keyRef` is written to VoxHex.json.

use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    pub model: String,
    #[serde(rename = "correctModel", default)]
    pub correct_model: String,
    #[serde(default)]
    pub connected: bool,
    #[serde(rename = "lastCheckedAt", default)]
    pub last_checked_at: String,
    #[serde(rename = "lastLatencyMs", default)]
    pub last_latency_ms: u32,
    /// Where the key is kept. Always "VoxHex/<id>"; written for the curious.
    #[serde(rename = "keyRef", default)]
    pub key_ref: String,
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub base: &'static str,
    pub model: &'static str,
    pub correct: &'static str,
    /// Shown on the chip, but still selectable (the user fills the URL).
    pub soon: bool,
}

pub const PRESETS: [Preset; 5] = [
    Preset {
        id: "freellmapi",
        name: "FreeLLMAPI",
        base: "",
        model: "auto",
        correct: "auto",
        soon: true,
    },
    Preset {
        id: "openai",
        name: "OpenAI",
        base: "https://api.openai.com/v1",
        model: "whisper-1",
        correct: "gpt-4o-mini",
        soon: false,
    },
    Preset {
        id: "groq",
        name: "Groq",
        base: "https://api.groq.com/openai/v1",
        model: "whisper-large-v3-turbo",
        correct: "openai/gpt-oss-20b",
        soon: false,
    },
    Preset {
        id: "openrouter",
        name: "OpenRouter",
        base: "https://openrouter.ai/api/v1",
        model: "openai/whisper-large-v3",
        correct: "openai/gpt-4o-mini",
        soon: false,
    },
    Preset {
        id: "custom",
        name: "Custom",
        base: "",
        model: "auto",
        correct: "auto",
        soon: false,
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id.trim().to_ascii_lowercase())
}

pub fn from_preset(p: &Preset) -> Provider {
    Provider {
        id: p.id.to_string(),
        name: p.name.to_string(),
        base_url: p.base.to_string(),
        model: p.model.to_string(),
        correct_model: p.correct.to_string(),
        connected: false,
        last_checked_at: String::new(),
        last_latency_ms: 0,
        key_ref: crate::cred::target(p.id),
    }
}

/// The model actually sent to the endpoint. "auto" means "pick the usual
/// speech model for this service", because GET /models lists chat models too.
pub fn resolve_model(p: &Provider) -> String {
    let m = p.model.trim();
    if !m.is_empty() && !m.eq_ignore_ascii_case("auto") {
        return m.to_string();
    }
    match p.id.to_ascii_lowercase().as_str() {
        "groq" => "whisper-large-v3-turbo".to_string(),
        "openai" => "whisper-1".to_string(),
        "openrouter" => "openai/whisper-large-v3".to_string(),
        _ => "whisper-1".to_string(),
    }
}

/// The correction pass is optional: an unknown model means skip it rather than
/// guess a chat model the provider may not serve.
pub fn resolve_correct_model(p: &Provider) -> String {
    let m = p.correct_model.trim();
    if m.is_empty() || m.eq_ignore_ascii_case("auto") {
        String::new()
    } else {
        m.to_string()
    }
}

/// First start after Phase 2: make sure the configured provider has a real
/// record and that `cfg.model` names something the provider can transcribe.
pub fn bootstrap(cfg: &mut crate::config::Config) {
    let mut id = cfg.provider.trim().to_ascii_lowercase();
    if id.is_empty() || id == "cloud" || id == "local" {
        id = "groq".to_string();
        cfg.provider = id.clone();
    }
    // Gemini is not OpenAI-compatible and keeps its own legacy client/fields.
    if id == "gemini" {
        return;
    }
    let fallback = preset("custom").unwrap();
    let p = preset(&id).unwrap_or(fallback);
    let rec = match find(&cfg.providers, &id).cloned() {
        Some(mut r) => {
            if r.name.trim().is_empty() {
                r.name = p.name.to_string();
            }
            if r.base_url.trim().is_empty() && !p.base.is_empty() {
                r.base_url = p.base.to_string();
            }
            if r.model.trim().is_empty() {
                r.model = p.model.to_string();
            }
            if r.correct_model.trim().is_empty() {
                r.correct_model = p.correct.to_string();
            }
            r.id = id.clone();
            r.key_ref = crate::cred::target(&id);
            r
        }
        None => from_preset(p),
    };
    cfg.model = resolve_model(&rec);
    cfg.correct_model = resolve_correct_model(&rec);
    upsert(&mut cfg.providers, rec);
}

/// Write the fields the Models panel owns into a provider record. The key is
/// handled separately by `cred` and never passed here.
pub fn remember(cfg: &mut crate::config::Config, id: &str, base: &str, model: &str) {
    let id = id.trim().to_ascii_lowercase();
    let name = display_name(&id);
    let mut rec = match find(&cfg.providers, &id).cloned() {
        Some(r) => r,
        None => Provider {
            id: id.clone(),
            name: name.clone(),
            base_url: String::new(),
            model: String::new(),
            correct_model: String::new(),
            connected: false,
            last_checked_at: String::new(),
            last_latency_ms: 0,
            key_ref: crate::cred::target(&id),
        },
    };
    rec.id = id.clone();
    rec.name = name;
    rec.base_url = base.trim().to_string();
    rec.model = model.trim().to_string();
    rec.key_ref = crate::cred::target(&id);
    rec.connected = false;
    if rec.correct_model.trim().is_empty() {
        if let Some(p) = preset(&id) {
            rec.correct_model = p.correct.to_string();
        }
    }
    cfg.provider = id.clone();
    cfg.model = resolve_model(&rec);
    cfg.correct_model = resolve_correct_model(&rec);
    upsert(&mut cfg.providers, rec);
}

/// Unmark a provider as connected. The key stays in the vault, dictation can still
/// use it via `key()` and `Engine::ready()`.
pub fn disconnect(id: &str) {
    let id = id.trim().to_ascii_lowercase();
    crate::log::line(&format!("disconnect {} (key stays)", id));
    let dir = crate::config::app_dir();
    crate::config::change(&dir, |c| {
        if let Some(p) = c.providers.iter_mut().find(|p| p.id.eq_ignore_ascii_case(&id)) {
            p.connected = false;
            p.last_checked_at = String::new();
            p.last_latency_ms = 0;
        }
    });
}

/// Change only the transcription model, from the Record screen's model row.
pub fn set_model(cfg: &mut crate::config::Config, model: &str) {
    let id = cfg.provider.trim().to_ascii_lowercase();
    cfg.model = model.trim().to_string();
    if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == id) {
        p.model = cfg.model.clone();
    }
}

/// A provider is "connected" only when the user pressed Connect successfully
/// AND its key is still in the vault.
pub fn connected(cfg: &crate::config::Config) -> bool {
    let p = active(cfg);
    p.connected && has_key(&p.id)
}


/// Display name for an id: the preset's, else the id itself, capitalised.
pub fn display_name(id: &str) -> String {
    if let Some(p) = preset(id) {
        return p.name.to_string();
    }
    let mut s = id.trim().to_string();
    if let Some(first) = s.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    s
}

/// The saved record for an id, if the user has configured it before.
pub fn find<'a>(list: &'a [Provider], id: &str) -> Option<&'a Provider> {
    list.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

/// Write a provider back into the list, keeping one record per id.
pub fn upsert(list: &mut Vec<Provider>, p: Provider) {
    match list.iter().position(|x| x.id.eq_ignore_ascii_case(&p.id)) {
        Some(i) => list[i] = p,
        None => list.push(p),
    }
}

/// The provider that does the work right now. Falls back to the Groq preset so
/// an old config without a `providers` array keeps transcribing.
pub fn active(cfg: &crate::config::Config) -> Provider {
    let id = cfg.provider.trim().to_ascii_lowercase();
    if id == "gemini" {
        // Gemini is not OpenAI-compatible; `engine` still has its own client.
        return Provider {
            id: "gemini".into(),
            name: "Gemini".into(),
            base_url: String::new(),
            model: cfg.model.clone(),
            correct_model: cfg.correct_model.clone(),
            connected: !cfg.api_key.trim().is_empty(),
            last_checked_at: String::new(),
            last_latency_ms: 0,
            key_ref: crate::cred::target("gemini"),
        };
    }
    if let Some(p) = find(&cfg.providers, &id) {
        let mut p = p.clone();
        p.key_ref = crate::cred::target(&p.id);
        return p;
    }
    let base = match preset(if id.is_empty() { "groq" } else { &id }) {
        Some(p) => from_preset(p),
        None => from_preset(preset("custom").unwrap()),
    };
    base
}

pub fn key(id: &str) -> Option<String> {
    crate::cred::read(id)
}

pub fn has_key(id: &str) -> bool {
    crate::cred::read(id).is_some()
}

// --- connection test -------------------------------------------------------

#[derive(Clone, Default)]
pub struct Status {
    pub running: bool,
    pub ok: bool,
    /// One line for the settings panel: "200 OK · 12 models · 340 ms".
    pub message: String,
    pub models: Vec<String>,
    pub latency_ms: u32,
    pub provider: String,
}

fn status_slot() -> &'static Mutex<Status> {
    static SLOT: OnceLock<Mutex<Status>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(Status::default()))
}

pub fn status() -> Status {
    status_slot()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

fn set_status(s: Status) {
    if let Ok(mut g) = status_slot().lock() {
        *g = s;
    }
}

/// Ask the endpoint for its model list. `persist` is the difference between
/// "Test connection" (just tell me) and "Connect" (remember it).
pub fn probe(id: String, base: String, key: Option<String>, persist: bool) {
    {
        let mut s = status();
        s.running = true;
        s.message = "Testing…".into();
        s.provider = id.clone();
        set_status(s);
    }

    std::thread::Builder::new()
        .name("probe".into())
        .spawn(move || {
            let Some(key) = key.filter(|k| !k.trim().is_empty()) else {
                set_status(Status {
                    running: false,
                    ok: false,
                    message: "API key missing — Settings → Models me key daalo.".into(),
                    models: Vec::new(),
                    latency_ms: 0,
                    provider: id,
                });
                return;
            };

            let result = crate::openai_compat::list_models(&base, &key, 8000);
            let mut st = Status {
                running: false,
                ok: false,
                message: String::new(),
                models: Vec::new(),
                latency_ms: 0,
                provider: id.clone(),
            };
            match result {
                Ok(list) => {
                    st.ok = true;
                    st.latency_ms = list.latency_ms;
                    st.models = list.ids.clone();
                    st.message = format!(
                        "200 OK · {} models · {} ms",
                        list.ids.len(),
                        list.latency_ms
                    );
                }
                Err(e) => {
                    // One clean line. The number is there so "401" is
                    // recognisable, but no body, URL or JSON dump.
                    let code = match e.kind {
                        crate::openai_compat::Kind::Auth => "401 · ",
                        crate::openai_compat::Kind::NotFound | crate::openai_compat::Kind::BadUrl => {
                            "404 · "
                        }
                        crate::openai_compat::Kind::Rate => "429 · ",
                        _ => "",
                    };
                    st.message = format!("{code}{}", e.message());
                }
            }
            if st.ok && persist {
                let dir = crate::config::app_dir();
                let stamp = crate::history::stamp();
                let latency = st.latency_ms;
                let pid = id.clone();
                crate::config::change(&dir, |c| {
                    if let Some(p) = c.providers.iter_mut().find(|p| p.id == pid) {
                        p.connected = true;
                        p.last_checked_at = stamp;
                        p.last_latency_ms = latency;
                        p.key_ref = crate::cred::target(&pid);
                    }
                });
            }
            crate::log::line(&format!(
                "provider {id}: {}",
                if st.ok { st.message.clone() } else { format!("failed - {}", st.message) }
            ));
            set_status(st);
        })
        .ok();
}
