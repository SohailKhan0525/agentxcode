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
