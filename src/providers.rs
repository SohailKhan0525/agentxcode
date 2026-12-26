//! Static routing table. The bundled snapshot contains IDs only. No endpoint,
//! credential name or routing rule is taken from a model listing.
use crate::{model, protocol};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{borrow::Cow, env, fmt::Write, sync::atomic::AtomicBool};

pub const SETUP: &str = "On this device
  Start Ollama with ollama serve and load a chat model, or start an OpenAI-compatible server in LM Studio or llama.cpp.
  /connect lets you select a local server.
  /models lets you choose a loaded model.
  Automatic discovery checks loopback ports 11434, 1234 and 8080.

Other providers
  /connect lets you select a provider and enter a key for this session.
  You can also set its environment variable before launch.
  /models lets you browse offline and choose a model.
  In a shell, try agentxcode models gemini --live for the server list.
  Prompts, context and explicitly attached files go to the chosen service. Charges may apply.
  Choose Local in /connect to return to this device. Never paste keys into chat.";

#[derive(Clone, Copy)]
pub struct Provider {
    pub name: &'static str,
    pub variable: &'static str,
    base: &'static str,
}

const fn service(name: &'static str, variable: &'static str, base: &'static str) -> Provider {
    Provider {
        name,
        variable,
        base,
    }
}
pub const LOCAL: Provider = service("local", "AGENTXCODE_API_KEY", "");
const CUSTOM: Provider = service("custom", "AGENTXCODE_REMOTE_KEY", "");

#[rustfmt::skip]
const SERVICES: &[Provider] = &[
    service("openai", "OPENAI_API_KEY", "https://api.openai.com/v1"),
    service("anthropic", "ANTHROPIC_API_KEY", "https://api.anthropic.com/v1"),
    service("gemini", "GEMINI_API_KEY", "https://generativelanguage.googleapis.com/v1beta/openai"),
    service("openrouter", "OPENROUTER_API_KEY", "https://openrouter.ai/api/v1"),
    service("deepseek", "DEEPSEEK_API_KEY", "https://api.deepseek.com"),
    service("mimo", "MIMO_API_KEY", "https://api.xiaomimimo.com/v1"),
    service("groq", "GROQ_API_KEY", "https://api.groq.com/openai/v1"),
    service("xai", "XAI_API_KEY", "https://api.x.ai/v1"),
    service("mistral", "MISTRAL_API_KEY", "https://api.mistral.ai/v1"),
    service("fireworks", "FIREWORKS_API_KEY", "https://api.fireworks.ai/inference/v1"),
    service("together", "TOGETHER_API_KEY", "https://api.together.ai/v1"),
    service("cerebras", "CEREBRAS_API_KEY", "https://api.cerebras.ai/v1"),
    service("deepinfra", "DEEPINFRA_API_KEY", "https://api.deepinfra.com/v1/openai"),
    service("huggingface", "HF_TOKEN", "https://router.huggingface.co/v1"),
    service("qwen", "DASHSCOPE_API_KEY", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
    service("zai", "ZAI_API_KEY", "https://api.z.ai/api/paas/v4"),
    service("moonshot", "MOONSHOT_API_KEY", "https://api.moonshot.ai/v1"),
    service("perplexity", "PERPLEXITY_API_KEY", "https://api.perplexity.ai"),
    service("nvidia", "NVIDIA_API_KEY", "https://integrate.api.nvidia.com/v1"),
    service("sambanova", "SAMBANOVA_API_KEY", "https://api.sambanova.ai/v1"),
    service("minimax", "MINIMAX_API_KEY", "https://api.minimax.io/v1"),
    service("ollama-cloud", "OLLAMA_API_KEY", "https://ollama.com/v1"),
    service("venice", "VENICE_API_KEY", "https://api.venice.ai/api/v1"),
    service("chutes", "CHUTES_API_KEY", "https://llm.chutes.ai/v1"),
    service("nebius", "NEBIUS_API_KEY", "https://api.tokenfactory.nebius.com/v1"),
    service("scaleway", "SCALEWAY_API_KEY", "https://api.scaleway.ai/v1"),
];

pub fn services() -> &'static [Provider] {
    SERVICES
}

/// Reject malformed headers before opening a connection. Diagnostics must
/// never interpolate a credential or the input that contained it.
pub fn validate_key(key: &str) -> Result<()> {
    ensure!(
        (1..=4096).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()),
        "Enter a valid API key without spaces or line breaks."
    );
    Ok(())
}

pub fn lookup(name: &str) -> Result<Provider> {
    let lower = name.to_ascii_lowercase();
    let name = match lower.as_str() {
        "local" | "ollama" | "lmstudio" | "llamacpp" => return Ok(LOCAL),
        "custom" => return Ok(CUSTOM),
        "google" => "gemini",
        "xiaomi" | "xiaomi-mimo" => "mimo",
        "claude" => "anthropic",
        "x.ai" => "xai",
        "z.ai" => "zai",
        "fireworks-ai" => "fireworks",
        "togetherai" => "together",
        "moonshotai" => "moonshot",
        "alibaba" => "qwen",
        other => other,
    };
    services()
        .iter()
        .find(|s| s.name == name)
        .copied()
        .context("Unknown provider. Use /connect to choose a provider.")
}

pub fn configured() -> Option<Provider> {
    match env::var("AGENTXCODE_PROVIDER") {
        Ok(name) => lookup(name.trim()).ok(),
        Err(env::VarError::NotPresent) => Some(LOCAL),
        Err(_) => None,
    }
}

// Shared across command-line model validation and live TUI redaction. A
// key can also be pasted in a provider-prefixed ID or a local URL path.
pub fn looks_like_key(id: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "aiza",
        "xai-",
        "gsk_",
        "hf_",
        "ghp_",
        "gho_",
        "github_pat_",
        "pplx-",
        "nvapi-",
        "r8_",
        "mimo-code-cli-key",
        "bearer",
    ];
    id.contains(['=', '?', '#'])
        || (id.contains("://") && id.contains('@'))
        || id.split(['/', ':']).any(|part| {
            (part.len() >= 28 && part.bytes().all(|b| b.is_ascii_alphanumeric()))
                || PREFIXES.iter().any(|prefix| {
                    part.get(..prefix.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                })
        })
}

// Provider-prefixed IDs are common on routers. Reject branded namespaces at
// any depth, preserving third-party IDs regardless of who else offers them.
pub fn valid_model(id: &str) -> bool {
    if !(1..=256).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/~+@".contains(&b))
    {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    !looks_like_key(id)
        && !lower.split(['/', ':']).any(|s| {
            matches!(
                s,
                "opencode"
                    | "opencode-zen"
                    | "opencode-go"
                    | "kilo"
                    | "kilocode"
                    | "kilo-auto"
                    | "big-pickle"
            )
        })
}

pub fn directory() -> String {
    let mut result = String::from(
        "local · on this device (default)\n\nProvider       IDs  Key environment variable\n",
    );
    for p in services() {
        let mark = if p.has_key() { " · set" } else { "" };
        let _ = writeln!(
            result,
            "{:<13} {:>4}  {}{}",
            p.name,
            p.catalog().count(),
            p.variable,
            mark
        );
    }
    result.push_str("custom · AGENTXCODE_REMOTE_URL + AGENTXCODE_REMOTE_KEY\n\nOpen /connect to choose a provider, then /models to select a model.");
    result
}

pub const BROWSE: &str = "Browse models offline with /models. Choose a provider with /connect.\nIn a shell, try agentxcode models openai or agentxcode models gemini.";

fn custom_url(url: String) -> Result<String> {
    let msg = "Set AGENTXCODE_REMOTE_URL to a trusted HTTPS API base without credentials or query parameters.";
    let parsed = reqwest::Url::parse(&url).ok().context(msg)?;
    let host = parsed.domain().context(msg)?.trim_end_matches('.');
    ensure!(
        url.starts_with("https://")
            && parsed.scheme() == "https"
            && !host.is_empty()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && !url.contains(['\\', '@'])
            && !url.chars().any(|c| c.is_control() || c.is_whitespace())
            && !looks_like_key(parsed.path())
            && ![
                "opencode.ai",
                "opencode.com",
                "kilo.ai",
                "kilocode.ai",
                "kilo.codes",
                "kilocode.com"
            ]
            .iter()
            .any(|domain| host == *domain || host.ends_with(&format!(".{domain}"))),
        "{msg}"
    );
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

impl Provider {
    pub fn local(self) -> bool {
        self.name == "local"
    }

    pub fn endpoint(self) -> Result<String> {
        match self.name {
            "local" => model::endpoint(),
            "custom" => custom_url(
                env::var("AGENTXCODE_REMOTE_URL").context("Set AGENTXCODE_REMOTE_URL first.")?,
            ),
            _ => Ok(self.base.to_owned()),
        }
    }

    pub fn catalog(self) -> impl Iterator<Item = &'static str> {
        include_str!("catalog.txt")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(name, _)| *name == self.name)
            .map(|(_, ids)| ids)
            .unwrap_or_default()
            .split_ascii_whitespace()
    }

    pub fn has_key(self) -> bool {
        env::var(self.variable).is_ok_and(|v| validate_key(&v).is_ok())
    }

    // A supplied session key is authoritative. Never silently substitute an
    // account from the environment when the supplied key is malformed.
    fn key(self, session: Option<&str>) -> Result<Cow<'_, str>> {
        let key = match session {
            Some(key) => Cow::Borrowed(key),
            None => Cow::Owned(env::var(self.variable).with_context(|| format!(
                "Use /connect to enter an API key or set {} before launching agentxcode. Never paste a key into chat.", self.variable
            ))?),
        };
        validate_key(&key)?;
        Ok(key)
    }

    pub fn guidance(self) -> String {
        if self.local() {
            return "Local mode · /models to discover loaded models".to_string();
        }
        let state = if self.has_key() {
            format!("{} is set", self.variable)
        } else {
            format!("Use /connect or set {} before launch", self.variable)
        };
        format!(
            "{} · {state}\nPrompts, history and attached files will go to this service. Charges may apply.",
            self.name
        )
    }

    pub fn live_ids(self, key: Option<&str>, cancel: &AtomicBool) -> Result<Vec<String>> {
        ensure!(!self.local(), "Use local discovery");
        // Public listing requests never receive keys even when the provider
        // has an active session credential or an environment variable.
        let mut ids = match self.name {
            "anthropic" => protocol::anthropic_models(&self.key(key)?, cancel)?,
            "openrouter" | "nvidia" | "huggingface" => model::remote_models(self.base, "", cancel)?,
            _ => model::remote_models(&self.endpoint()?, &self.key(key)?, cancel)?,
        };
        ids.retain(|id| valid_model(id) && id != "auto");
        ensure!(
            !ids.is_empty(),
            "No compatible model IDs. Use /models to choose another model."
        );
        Ok(ids)
    }

    pub fn list(
        self,
        filter: &str,
        live: bool,
        cancel: &AtomicBool,
        key: Option<&str>,
    ) -> Result<String> {
        ensure!(!self.local(), "Use local discovery");
        let needle = filter.to_ascii_lowercase();
        let matches = |id: &str| valid_model(id) && id.to_ascii_lowercase().contains(&needle);
        let result = if live {
            let ids = self.live_ids(key, cancel)?;
            ids.into_iter()
                .filter(|id| matches(id))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            ensure!(
                self.name != "custom",
                "Use /models to select a custom model or run agentxcode models custom --live."
            );
            self.catalog()
                .filter(|id| matches(id))
                .collect::<Vec<_>>()
                .join("\n")
        };
        ensure!(
            !result.is_empty(),
            "No matching model IDs. Try /models or run agentxcode models {} --live.",
            self.name
        );
        let label = if live {
            "Live listing"
        } else {
            "Offline catalog · availability varies by account"
        };
        let guidance = if key.is_some() {
            format!("{} · Session key supplied. Charges may apply.", self.name)
        } else {
            self.guidance()
        };
        Ok(format!(
            "{label}\n{result}\n\n{guidance}\nChoose a model with /models."
        ))
    }

    pub fn chat(
        self,
        base: Option<&str>,
        id: &str,
        messages: &[Value],
        out: impl FnMut(&str),
        cancel: &AtomicBool,
        key: Option<&str>,
    ) -> Result<String> {
        ensure!(
            valid_model(id) && id != "auto",
            "Select a valid model ID first."
        );
        match self.name {
            "local" => model::chat(base, id, messages, out, cancel),
            "anthropic" | "openai" => protocol::chat(
                self.name == "anthropic",
                &self.key(key)?,
                id,
                messages,
                out,
                cancel,
            ),
            _ => model::remote(
                &self.endpoint()?,
                &self.key(key)?,
                id,
                messages,
                out,
                cancel,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn session_credentials_are_bounded_borrowed_and_never_printed() -> Result<()> {
        let p = lookup("xiaomi")?;
        assert_eq!(p.name, "mimo");
        assert_eq!(p.variable, "MIMO_API_KEY");
        assert_eq!(p.endpoint()?, "https://api.xiaomimimo.com/v1");
        let key = "mimo-code-cli-key-example";
        assert!(matches!(p.key(Some(key))?, Cow::Borrowed(v) if v == key));
        assert!(looks_like_key(key));
        let list = p.list("flash", false, &AtomicBool::new(false), Some(key))?;
        assert!(list.contains("mimo-v2.6-flash"));
        assert!(!list.contains(key));
        assert!(validate_key(&"A".repeat(4096)).is_ok());
        for invalid in [
            "",
            " ",
            "secret\n",
            "secret\r\nX: header",
            "secret\tvalue",
            "secret🔒",
            &"x".repeat(4097),
        ] {
            let err = p.key(Some(invalid)).unwrap_err();
            assert!(!format!("{err:#}").contains("secret"));
        }
        Ok(())
    }

    #[test]
    fn listing_public_catalogs_ignores_credentials() -> Result<()> {
        let cancelled = AtomicBool::new(true);
        for provider in services() {
            let error = provider
                .live_ids(Some("broken\nkey"), &cancelled)
                .unwrap_err();
            let public = matches!(provider.name, "openrouter" | "huggingface" | "nvidia");
            assert_eq!(
                error.to_string() == "Cancelled",
                public,
                "{}",
                provider.name
            );
            assert!(!error.to_string().contains("broken"));
            let error = provider.live_ids(Some("test-key"), &cancelled).unwrap_err();
            assert_eq!(error.to_string(), "Cancelled");
        }
        assert!(LOCAL.live_ids(Some("test-key"), &cancelled).is_err());
        Ok(())
    }
    #[test]
    fn every_catalog_has_one_route_and_safe_ids() {
        assert_eq!(SERVICES.len(), include_str!("catalog.txt").lines().count());
        let mut keys = HashSet::new();
        for &p in SERVICES {
            assert!(keys.insert(p.variable));
            assert!(p.catalog().count() > 0, "{}", p.name);
            assert!(p.endpoint().unwrap().starts_with("https://"));
            assert_eq!(lookup(p.name).unwrap().name, p.name);
            for id in p.catalog() {
                assert!(valid_model(id), "{id}");
            }
        }
    }
    #[test]
    fn keys_are_not_model_names() {
        for value in [
            "SK-proj-example",
            "provider/sk-ant-example",
            "gsk_Example",
            "AIzaExample",
            "ghp_example",
            "hf_example",
            "aBCDEF0123456789abcdef0123456789",
            "http://127.0.0.1:11434/sk-test",
            "http://key@localhost",
            "http://localhost/?key=example",
        ] {
            assert!(looks_like_key(value));
            assert!(!valid_model(value));
        }
        for value in ["openai/gpt-4.1-mini", "http://[::1]:8080/v1", "qwen3:8b"] {
            assert!(!looks_like_key(value));
        }
    }
    #[test]
    fn only_excluded_routes_are_filtered() {
        for id in [
            "kilo-auto/free",
            "KILO/auto",
            "opencode-go/test",
            "opencode/gpt-5",
            "big-pickle",
            "kilocode/free",
            "sk-fake",
            "a\nb",
        ] {
            assert!(!valid_model(id));
        }
        for id in [
            "deepseek/deepseek-v4-pro",
            "openai/gpt-5",
            "qwen3:8b",
            "claude-sonnet-4-6",
            "~openai/gpt-latest",
            "local-owner/free",
        ] {
            assert!(valid_model(id));
        }
        for name in ["kilo", "opencode", "opencode-go", "kilocode", "bad"] {
            assert!(lookup(name).is_err());
        }
    }
    #[test]
    fn custom_urls_are_explicit_and_private() {
        for url in [
            "http://example.com/v1",
            "https://example.com/sk-secret",
            "https://example.com/v1\n",
            "https://a@b.example/v1",
            "https://example.org/?key=x",
            "https://api.kilo.ai/api/gateway",
            "https://opencode.ai./v1",
            "https://127.0.0.1/v1",
            "https://KILOCODE.AI/",
        ] {
            assert!(custom_url(url.into()).is_err());
        }
        assert!(custom_url("https://api.example.org/v1".into()).is_ok());
    }
}
