// Post-processing that does not need a model.

/// Devanagari block. If it shows up, the model ignored the Roman-script rule.
pub fn has_devanagari(s: &str) -> bool {
    s.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c))
}

/// Trim, strip wrapping quotes, collapse whitespace, fix spacing before punctuation.
pub fn postprocess(input: &str, roman: bool) -> String {
    let mut s = input.trim().to_string();

    // Some models wrap the answer in quotes or a code fence.
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        s = s[1..s.len() - 1].trim().to_string();
    }
    if s.starts_with("```") {
        s = s.trim_start_matches("```").trim().to_string();
        if let Some(i) = s.rfind("```") {
            s.truncate(i);
            s = s.trim().to_string();
        }
    }

    // Collapse runs of whitespace/newlines into single spaces.
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for ch in s.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' || ch == ' ' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let mut s = out.trim().to_string();
    s = strip_prompt_artifacts(&s);

    // Tidy punctuation spacing: "word ," -> "word,"
    for p in [",", ".", "?", "!", ":", ";", ")", "]", "}"] {
        while s.contains(&format!(" {p}")) {
            s = s.replace(&format!(" {p}"), p);
        }
    }
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }

    if roman && has_devanagari(&s) {
        crate::log::line("warning: transcript came back in Devanagari");
    }
    capitalize_first(s.trim())
}

/// Uppercase the first letter of every sentence, so a chunk boundary or a
/// lowercase Whisper answer does not leave ". aur Vinay" in the document.
fn capitalize_sentences(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut at_start = true;
    for ch in s.chars() {
        if at_start && ch.is_alphabetic() {
            out.extend(ch.to_uppercase());
            at_start = false;
            continue;
        }
        out.push(ch);
        if ch == '.' || ch == '?' || ch == '!' {
            at_start = true;
        } else if !ch.is_whitespace() && ch != '"' && ch != '\'' {
            at_start = false;
        }
    }
    out
}

/// Chunks are cut at pauses, so each one normally starts a sentence. Whisper
/// answers in lowercase Hinglish, which reads wrong once joined.
fn capitalize_first(s: &str) -> String {
    capitalize_sentences(s)
}

/// Whisper continues the `prompt` it was given, so a chunk that starts in the
/// middle of a sentence can begin with the prompt's own words:
/// `Example:"Befo 6 tomorrow evening...`. Those heads are never something the
/// user said, so they are removed before the text is joined.
pub fn strip_prompt_artifacts(s: &str) -> String {
    const HEADS: [&str; 6] = [
        "Example:",
        "Example -",
        "Example.",
        "Names and terms:",
        "Names and terms of the",
        "Hinglish dictation written in Roman letters.",
    ];
    let mut cur = s.trim_start_matches(|c: char| {
        c.is_whitespace() || c == '"' || c == '\'' || c == '“' || c == '”'
    })
    .to_string();
    let mut changed = true;
    while changed {
        changed = false;
        for h in HEADS {
            if let Some(rest) = cur.strip_prefix(h) {
                cur = rest
                    .trim_start_matches(|c: char| {
                        c.is_whitespace() || c == '"' || c == '\'' || c == '“' || c == '”'
                    })
                    .to_string();
                changed = true;
            }
        }
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_quotes_and_spaces() {
        assert_eq!(postprocess("\"  hello , world . \"", true), "Hello, world.");
    }

    #[test]
    fn drops_prompt_head() {
        assert_eq!(
            postprocess("Example:\"Befo 6 tomorrow evening, and copy the", true),
            "Befo 6 tomorrow evening, and copy the"
        );
    }

    #[test]
    fn capitalizes_each_sentence() {
        assert_eq!(
            postprocess("mujhe kal tak karna hai. aur Vinay ko report. phir ghar.", true),
            "Mujhe kal tak karna hai. Aur Vinay ko report. Phir ghar."
        );
    }

    #[test]
    fn detects_devanagari() {
        assert!(has_devanagari("मुझे काम करना है"));
        assert!(!has_devanagari("mujhe kaam karna hai"));
    }
}
