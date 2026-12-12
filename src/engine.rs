// One place that decides which cloud does the speech work, so the session code
// never branches on the provider.
//
// Every provider except the legacy Gemini client is OpenAI-compatible and goes
// through `openai_compat`; the provider record only supplies the base URL, the
// model names and the key.

use crate::config::Config;
use crate::gemini::Client as Gemini;
use crate::openai_compat::{romanize_devanagari, ApiError, Client as Cloud, Kind};

#[derive(Clone)]
pub enum Engine {
    Cloud(Cloud),
    /// Kept for configs that still say provider = gemini. Not offered in the UI.
    Gemini(Gemini),
}

impl Engine {
    pub fn from_cfg(cfg: &Config) -> Engine {
        let p = crate::provider::active(cfg);
        if p.id == "gemini" {
            return Engine::Gemini(Gemini {
                api_key: crate::cred::read("gemini").unwrap_or_default(),
                model: cfg.model.clone(),
                correct_model: cfg.correct_model.clone(),
                timeout_ms: cfg.request_timeout_ms,
                language: cfg.language.clone(),
                roman_script: cfg.roman_script,
            });
        }

        // The vault is the only source; the old in-config fields are read as a
        // fallback so an install that has not migrated yet still transcribes.
        let key = crate::provider::key(&p.id)
            .or_else(|| {
                if p.id == "groq" && !cfg.groq_key.trim().is_empty() {
                    Some(cfg.groq_key.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default();

        Engine::Cloud(Cloud {
            base_url: p.base_url.clone(),
            api_key: key,
            model: crate::provider::resolve_model(&p),
            correct_model: crate::provider::resolve_correct_model(&p),
            timeout_ms: cfg.request_timeout_ms,
            language: cfg.language.clone(),
        })
    }

    /// True when the configured provider has a key at all.
    pub fn ready(cfg: &Config) -> bool {
        let p = crate::provider::active(cfg);
        if p.id == "gemini" {
            return crate::cred::read("gemini").is_some();
        }
        crate::provider::has_key(&p.id)
            || (p.id == "groq" && !cfg.groq_key.trim().is_empty())
    }

    pub fn transcribe(
        &self,
        wav: &[u8],
        vocab: &[String],
        hint: Option<&str>,
    ) -> Result<String, ApiError> {
        match self {
            Engine::Cloud(c) => c.transcribe(wav, vocab, hint),
            Engine::Gemini(c) => c.transcribe(wav, vocab, hint).map_err(gemini_error),
        }
    }

    pub fn correct(&self, text: &str, roman: bool, vocab: &[String]) -> Result<String, ApiError> {
        let out = match self {
            Engine::Cloud(c) => c.correct(text, vocab)?,
            Engine::Gemini(c) => c.correct(text, vocab).map_err(gemini_error)?,
        };
        // Whatever the model did, never leave Devanagari in the user's document.
        if roman {
            Ok(romanize_devanagari(&out))
        } else {
            Ok(out)
        }
    }

    pub fn label(&self) -> String {
        match self {
            Engine::Cloud(c) => format!(
                "{}/{} + {}",
                crate::provider::active(&crate::config::current()).id,
                c.model,
                if c.correct_model.is_empty() {
                    c.model.clone()
                } else {
                    c.correct_model.clone()
                }
            ),
            Engine::Gemini(c) => format!("gemini/{} + {}", c.model, c.correct_model),
        }
    }
}

/// Gemini reports its status inside the message; translate it into the same
/// error kinds the OpenAI-compatible client uses, so the copy stays consistent.
fn gemini_error(e: String) -> ApiError {
    let kind = if e.contains("http 401") || e.contains("http 403") {
        Kind::Auth
    } else if e.contains("http 404") {
        Kind::NotFound
    } else if e.contains("http 429") || e.contains("daily quota") {
        Kind::Rate
    } else {
        Kind::Network
    };
    ApiError::new(kind, e)
}
