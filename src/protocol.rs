//! Native HTTPS protocols for explicitly selected providers. These entry points
//! never discover endpoints, read credentials, or fall back to another service.
use crate::model::cancellable;
use anyhow::{Result, anyhow, bail, ensure};
use reqwest::{Client, RequestBuilder, header::HeaderValue, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{sync::atomic::AtomicBool, time::Duration};

const MESSAGES: &str = "https://api.anthropic.com/v1/messages";
const MODELS: &str = "https://api.anthropic.com/v1/models?limit=1000";
const RESPONSES: &str = "https://api.openai.com/v1/responses";
const MAX_DOCUMENT: usize = 2 * 1024 * 1024;
const MAX_ANSWER: usize = 256 * 1024;
const INCOMPLETE: &str = "Provider did not finish the answer. Try a smaller request.";

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| anyhow!("Unable to initialize the HTTPS client."))
}

fn authorize(request: RequestBuilder, anthropic: bool, key: &str) -> Result<RequestBuilder> {
    ensure!(
        !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
        "Check the provider API key."
    );
    if anthropic {
        let mut value =
            HeaderValue::from_str(key).map_err(|_| anyhow!("Check the provider API key."))?;
        value.set_sensitive(true);
        Ok(request
            .header("x-api-key", value)
            .header("anthropic-version", "2023-06-01"))
    } else {
        Ok(request.bearer_auth(key))
    }
}

async fn receive<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    let mut response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            anyhow!("Provider request timed out.")
        } else {
            anyhow!("Could not reach the provider. Check your connection and settings.")
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        let advice = match status.as_u16() {
            401 | 403 => "Check the provider API key and account access.",
            404 => "Check the selected model.",
            429 => "Check the rate limit or quota and retry later.",
            _ => "Check the provider settings and retry.",
        };
        bail!("Provider returned HTTP {status}. {advice}");
    }
    // Never include error bodies, headers or JSON fragments in diagnostics.
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| anyhow!(INCOMPLETE))? {
        ensure!(
            bytes.len() + chunk.len() <= MAX_DOCUMENT,
            "Provider response too large."
        );
        bytes.extend_from_slice(&chunk);
    }
    parse(&bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| anyhow!("Invalid or unsupported provider response."))
}

#[derive(Serialize)]
#[serde(untagged)]
enum Request<'a> {
    Messages {
        model: &'a str,
        max_tokens: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        system: Option<&'a str>,
        messages: &'a [Value],
    },
    Responses {
        model: &'a str,
        max_output_tokens: u32,
        store: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<&'a str>,
        input: &'a [Value],
    },
}

fn chat_request(
    anthropic: bool,
    key: &str,
    model: &str,
    messages: &[Value],
) -> Result<RequestBuilder> {
    let (system, turns) = match messages {
        [first, rest @ ..] if first["role"] == "system" => (
            Some(
                first["content"]
                    .as_str()
                    .ok_or_else(|| anyhow!("Invalid system message."))?,
            ),
            rest,
        ),
        _ => (None, messages),
    };
    ensure!(
        !turns.is_empty()
            && turns.iter().all(|turn| {
                matches!(turn["role"].as_str(), Some("user" | "assistant"))
                    && turn["content"].is_string()
            }),
        "Invalid conversation."
    );
    let (url, body) = if anthropic {
        (
            MESSAGES,
            Request::Messages {
                model,
                max_tokens: 8192,
                system,
                messages: turns,
            },
        )
    } else {
        (
            RESPONSES,
            Request::Responses {
                model,
                max_output_tokens: 16384,
                store: false,
                instructions: system,
                input: turns,
            },
        )
    };
    let payload = serde_json::to_vec(&body)?;
    ensure!(payload.len() <= MAX_DOCUMENT, "Provider request too large.");
    let request = client()?
        .post(url)
        .header("content-type", "application/json")
        .body(payload);
    authorize(request, anthropic, key)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text { text: String },
    OutputText { text: String },
    Thinking,
    RedactedThinking,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Output {
    Reasoning,
    Message {
        role: String,
        status: Option<String>,
        content: Vec<Block>,
    },
}

#[derive(Deserialize)]
struct Reply {
    stop_reason: Option<String>,
    content: Option<Vec<Block>>,
    status: Option<String>,
    output: Option<Vec<Output>>,
    incomplete_details: Option<serde::de::IgnoredAny>,
    error: Option<serde::de::IgnoredAny>,
}

fn answer(anthropic: bool, reply: Reply) -> Result<String> {
    ensure!(
        reply.error.is_none() && reply.incomplete_details.is_none(),
        INCOMPLETE
    );
    let mut result = String::new();
    let mut append = |blocks: Vec<Block>| -> Result<()> {
        for block in blocks {
            let text = match block {
                Block::Text { text } if anthropic => text,
                Block::OutputText { text } if !anthropic => text,
                Block::Thinking | Block::RedactedThinking if anthropic => continue,
                _ => bail!(INCOMPLETE),
            };
            ensure!(
                result.len() + text.len() <= MAX_ANSWER,
                "Model answer too large."
            );
            result.push_str(&text);
        }
        Ok(())
    };
    if anthropic {
        ensure!(reply.stop_reason.as_deref() == Some("end_turn"), INCOMPLETE);
        append(reply.content.ok_or_else(|| anyhow!(INCOMPLETE))?)?;
    } else {
        ensure!(reply.status.as_deref() == Some("completed"), INCOMPLETE);
        for item in reply.output.ok_or_else(|| anyhow!(INCOMPLETE))? {
            if let Output::Message {
                role,
                status,
                content,
            } = item
            {
                ensure!(
                    role == "assistant" && status.is_none_or(|s| s == "completed"),
                    INCOMPLETE
                );
                append(content)?;
            }
        }
    }
    ensure!(!result.trim().is_empty(), "Provider returned no answer.");
    Ok(result)
}

/// Submit a text conversation to Anthropic Messages when the first argument is
/// true, otherwise OpenAI Responses. Emit output only after checking completion.
pub fn chat(
    anthropic: bool,
    key: &str,
    model: &str,
    messages: &[Value],
    mut out: impl FnMut(&str),
    cancel: &AtomicBool,
) -> Result<String> {
    let text = cancellable(cancel, async {
        let request = chat_request(anthropic, key, model, messages)?;
        answer(anthropic, receive(request).await?)
    })?;
    out(&text);
    Ok(text)
}

#[derive(Deserialize)]
struct Catalog {
    data: Vec<Model>,
    has_more: bool,
}

#[derive(Deserialize)]
struct Model {
    id: String,
}

fn model_ids(catalog: Catalog) -> Result<Vec<String>> {
    ensure!(
        !catalog.has_more,
        "Too many provider models. Use /model ID."
    );
    let mut ids: Vec<_> = catalog
        .data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| (1..=256).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic()))
        .collect();
    ensure!(
        !ids.is_empty(),
        "No models available for this provider. Check your account access."
    );
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// List Anthropic model IDs with one bounded, cancellable request.
pub fn anthropic_models(key: &str, cancel: &AtomicBool) -> Result<Vec<String>> {
    cancellable(cancel, async {
        let request = client()?.get(MODELS).timeout(Duration::from_secs(10));
        model_ids(receive(authorize(request, true, key)?).await?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_use_distinct_auth_and_preserve_history() -> Result<()> {
        let messages = [
            json!({"role":"system","content":"Respond briefly."}),
            json!({"role":"user","content":"One?"}),
            json!({"role":"assistant","content":"1"}),
            json!({"role":"user","content":"Two?"}),
        ];
        for anthropic in [true, false] {
            let req = chat_request(anthropic, "fake-secret", "test", &messages)?.build()?;
            assert_eq!(req.method(), "POST");
            let bytes = req.body().unwrap().as_bytes().unwrap();
            assert!(!String::from_utf8_lossy(bytes).contains("fake-secret"));
            let body: Value = serde_json::from_slice(bytes)?;
            assert_eq!(body["model"], "test");
            let headers = req.headers();
            if anthropic {
                assert_eq!(req.url().as_str(), MESSAGES);
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                assert_eq!(headers["x-api-key"], "fake-secret");
                assert!(headers["x-api-key"].is_sensitive());
                assert!(!headers.contains_key("authorization"));
                assert_eq!(body["system"], "Respond briefly.");
                assert_eq!(body["messages"], json!(&messages[1..]));
                assert_eq!(body["max_tokens"], 8192);
            } else {
                assert_eq!(req.url().as_str(), RESPONSES);
                assert_eq!(headers["authorization"], "Bearer fake-secret");
                assert!(!headers.contains_key("x-api-key"));
                assert_eq!(body["instructions"], "Respond briefly.");
                assert_eq!(body["input"], json!(&messages[1..]));
                assert_eq!(body["store"], false);
            }
        }
        Ok(())
    }

    fn extract(anthropic: bool, value: &Value) -> Result<String> {
        answer(anthropic, parse(&serde_json::to_vec(value)?)?)
    }

    #[test]
    fn responses_only_emits_completed_assistant_text() -> Result<()> {
        let mut reply = json!({
            "status":"completed","error":null,"incomplete_details":null,
            "output":[
                {"type":"reasoning","summary":[]},
                {"type":"message","role":"assistant","status":"completed","content":[
                    {"type":"output_text","text":"One "},{"type":"output_text","text":"two"}
                ]},
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"!"}]}
            ]
        });
        assert_eq!(extract(false, &reply)?, "One two!");
        reply["status"] = json!("incomplete");
        assert!(extract(false, &reply).is_err());
        reply["status"] = json!("completed");
        reply["output"][1]["status"] = json!("incomplete");
        assert!(extract(false, &reply).is_err());
        reply["output"][1]["status"] = json!("completed");
        reply["incomplete_details"] = json!({"reason":"max_output_tokens"});
        assert!(extract(false, &reply).is_err());
        reply["incomplete_details"] = Value::Null;
        reply["output"][2]["content"][0] = json!({"type":"refusal","refusal":"private"});
        assert!(extract(false, &reply).is_err());
        Ok(())
    }

    #[test]
    fn messages_skips_thinking_and_rejects_partial_answers() -> Result<()> {
        let mut reply = json!({"stop_reason":"end_turn","content":[
            {"type":"thinking","thinking":"hidden"},
            {"type":"text","text":"A"},{"type":"text","text":"B"}
        ]});
        assert_eq!(extract(true, &reply)?, "AB");
        reply["stop_reason"] = json!("max_tokens");
        assert!(extract(true, &reply).is_err());
        reply["stop_reason"] = json!("end_turn");
        reply["content"][1]["text"] = json!("a".repeat(MAX_ANSWER));
        assert!(extract(true, &reply).is_err());
        Ok(())
    }

    #[test]
    fn models_are_bounded_filtered_and_deduplicated() -> Result<()> {
        let mut catalog = json!({"has_more":false,"data":[
            {"id":"z"},{"id":"a"},{"id":"z"},{"id":"bad\nname"},{"id":""}
        ]});
        assert_eq!(
            model_ids(serde_json::from_value(catalog.clone())?)?,
            ["a", "z"]
        );
        catalog["has_more"] = json!(true);
        assert!(model_ids(serde_json::from_value(catalog)?).is_err());
        Ok(())
    }

    #[test]
    fn errors_do_not_include_private_values_and_cancellation_precedes_io() {
        let malformed = json!({"content":[{"type":"private-data"}]});
        assert!(
            !extract(true, &malformed)
                .unwrap_err()
                .to_string()
                .contains("private-data")
        );
        let messages = [json!({"role":"user","content":"hi"})];
        for anthropic in [true, false] {
            let err = chat_request(anthropic, "private-data\n", "test", &messages).unwrap_err();
            assert!(!err.to_string().contains("private-data"));
            let err = chat(
                anthropic,
                "",
                "test",
                &messages,
                |_| panic!(),
                &AtomicBool::new(true),
            )
            .unwrap_err();
            assert_eq!(err.to_string(), "Cancelled");
        }
        assert_eq!(
            anthropic_models("", &AtomicBool::new(true))
                .unwrap_err()
                .to_string(),
            "Cancelled"
        );
    }
}
