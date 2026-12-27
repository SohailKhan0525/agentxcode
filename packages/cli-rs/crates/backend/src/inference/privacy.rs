//! Exact matches against credentials available to this generation. Never log,
//! persist, or expose this set to tools or providers.
use super::{Endpoint, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

const MIN_BYTES: usize = 8;
const BLOCKED: &str = "Blocked locally because the message, attachment or tool data contains a provider credential. Remove it or start a clean session.";

#[derive(Clone, Default)]
pub(crate) struct Guard(Arc<BTreeSet<String>>);

impl Guard {
    pub(crate) fn add(&mut self, value: &str) {
        // Local endpoints often use short placeholders like "none" or "local".
        if value.len() >= MIN_BYTES && !self.0.contains(value) {
            Arc::make_mut(&mut self.0).insert(value.to_owned());
        }
    }

    pub(crate) fn add_header(&mut self, name: &str, value: &str) {
        let name = name.to_ascii_lowercase();
        if name == "x-auth"
            || name.starts_with("x-auth-")
            || name.starts_with("x-private")
            || ["authorization", "cookie", "key", "token", "secret", "password", "credential", "signature"]
                .iter()
                .any(|part| name.contains(part))
        {
            self.add(value);
            if name.contains("authorization")
                && let Some((_, token)) = value.split_once(' ')
            {
                self.add(token.trim());
            }
            if name.contains("cookie") {
                for cookie in value.split(';') {
                    if let Some((_, token)) = cookie.split_once('=') {
                        self.add(token.trim().trim_matches('"'));
                    }
                }
            }
        }
    }

    pub(crate) fn for_endpoint(endpoint: &Endpoint) -> Self {
        let mut guard = endpoint.guard.clone();
        if let Some(key) = &endpoint.api_key {
            guard.add(key);
        }
        for (name, value) in &endpoint.headers {
            guard.add_header(name, value);
        }
        guard
    }

    pub(super) fn contains(&self, text: &str) -> bool {
        text.len() >= MIN_BYTES && self.0.iter().any(|key| text.contains(key))
    }

    fn check_attachment(&self, encoded: &str) -> Result<()> {
        // Check the decoded file, including plaintext metadata in binary images.
        // Admission already limits file sizes, and send() bounds the whole body.
        // Credentials are UTF-8. Skip invalid bytes without a lossy copy or
        // a full byte-by-byte search for each key in compressed image data.
        if let Ok(bytes) = STANDARD.decode(encoded)
            && bytes.utf8_chunks().any(|chunk| self.contains(chunk.valid()))
        {
            return Err(BLOCKED.into());
        }
        Ok(())
    }

    pub(super) fn check_text(&self, text: &str) -> Result<()> {
        if self.contains(text) {
            return Err(BLOCKED.into());
        }
        if let Some((_, encoded)) = text.strip_prefix("data:image/").and_then(|s| s.split_once(";base64,")) {
            self.check_attachment(encoded)?;
        }
        Ok(())
    }

    // Check decoded strings and field names instead of searching serialized JSON:
    // escaping a quote or backslash must not hide part of a credential.
    pub(crate) fn check(&self, value: &Value) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        match value {
            Value::String(text) => self.check_text(text)?,
            Value::Array(items) => {
                for item in items {
                    self.check(item)?;
                }
            }
            Value::Object(fields) => {
                if let Some(data) = value["data"].as_str()
                    && ["mime", "media_type", "mimeType"].iter().any(|key| value[*key].is_string())
                {
                    self.check_attachment(data)?;
                }
                for (key, item) in fields {
                    self.check_text(key)?;
                    self.check(item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// Providers can echo a credential in a successful response, even across
// multiple chunks. Hold only a suffix that could still complete a secret.
// Filtering must precede both the live UI event and tool-history assembly.
#[derive(Default)]
pub(super) struct Masker {
    guard: Guard,
    pending: String,
    reasoning: bool,
}

impl Masker {
    pub(super) fn new(guard: Guard) -> Self {
        Self { guard, ..Default::default() }
    }

    pub(super) fn pending_text(&self) -> bool {
        !self.reasoning && !self.pending.is_empty()
    }

    pub(super) fn push(&mut self, reasoning: bool, mut text: String) -> impl Iterator<Item = (bool, String)> + use<> {
        let previous = if reasoning == self.reasoning { None } else { self.finish() };
        self.reasoning = reasoning;
        if !self.pending.is_empty() {
            self.pending.push_str(&text);
            text = std::mem::take(&mut self.pending);
        }
        if !self.guard.0.is_empty() {
            let mut output = String::new();
            let mut from = 0;
            'scan: for (at, _) in text.char_indices() {
                if at < from {
                    continue;
                }
                let rest = &text[at..];
                let mut matched = 0;
                for key in self.guard.0.iter() {
                    if rest.as_bytes()[0] != key.as_bytes()[0] {
                        continue;
                    }
                    if key.len() > rest.len() && key.starts_with(rest) {
                        self.pending.push_str(rest);
                        break 'scan;
                    }
                    if rest.starts_with(key) {
                        matched = matched.max(key.len());
                    }
                }
                if matched > 0 {
                    output.push_str(&text[from..at]);
                    output.push_str("[redacted]");
                    from = at + matched;
                }
            }
            let end = text.len() - self.pending.len();
            if from == 0 {
                text.truncate(end);
            } else {
                output.push_str(&text[from..end]);
                text = output;
            }
        }
        previous.into_iter().chain((!text.is_empty()).then_some((reasoning, text)))
    }

    pub(super) fn finish(&mut self) -> Option<(bool, String)> {
        if self.pending.is_empty() {
            return None;
        }
        let mut text = std::mem::take(&mut self.pending);
        // A shorter credential may itself be a prefix of a longer one.
        if self.guard.contains(&text) {
            text = "[redacted]".into();
        }
        Some((self.reasoning, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_only_characters_that_cannot_complete_a_secret() {
        let mut guard = Guard::default();
        guard.add("opaque-key");
        guard.add("opaque-key-long");
        guard.add("🔐-fixture");
        let mut mask = Masker::new(guard);
        let mut displayed = String::new();
        for c in "Hello opaque-key-long and opaque-key and 🔐-fixture! ok".chars() {
            for (reasoning, chunk) in mask.push(false, c.to_string()) {
                assert!(!reasoning);
                displayed.push_str(&chunk);
                assert!(!displayed.contains("opaque"));
                assert!(!displayed.contains('🔐'));
            }
        }
        assert_eq!(displayed, "Hello [redacted] and [redacted] and [redacted]! ok");
        assert!(mask.finish().is_none());
        assert!(mask.push(false, "opaque-key".into()).next().is_none());
        assert!(mask.pending_text());
        assert_eq!(mask.finish(), Some((false, "[redacted]".into())));
    }

    #[test]
    fn preserves_ordinary_text_and_reasoning_channel_order() {
        let mut guard = Guard::default();
        guard.add("orange-mock-secret");
        let mut mask = Masker::new(guard);
        let mut messages = mask.push(true, "reason o".into()).collect::<Vec<_>>();
        assert!(!mask.pending_text());
        messages.extend(mask.push(false, "orange-mock-".into()));
        assert!(mask.pending_text());
        messages.extend(mask.push(false, "secret no".into()));
        messages.extend(mask.finish());
        assert_eq!(
            messages,
            [(true, "reason ".into()), (true, "o".into()), (false, "[redacted] n".into()), (false, "o".into())]
        );
    }
}
