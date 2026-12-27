//! Native streaming adapters. Tool execution needs a fresh approval for each completed call.
//! HTTP errors are described by status only: provider messages can echo secrets and prompts.

use crate::providers::Endpoint;
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

pub(crate) mod limits;
mod privacy;
pub(crate) use privacy::Guard;
mod stream;
pub(crate) mod tools;
mod usage;
pub(crate) use usage::Usage;
mod wire;

#[cfg(test)]
mod tests;

pub enum Event {
    AccessChanged,
    Text(String),
    Reasoning(String),
    ToolRequest { id: String, name: String, input: Value, approval: oneshot::Sender<bool> },
    ToolResult { id: String, output: String, error: bool, change: Option<crate::session::Change> },
    Usage(Usage),
}

type Events = mpsc::Sender<Event>;
type Result<T> = std::result::Result<T, String>;

const MAX_STEPS: usize = 20;
const MAX_CALLS: usize = 16;
const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_OUTPUT: usize = 2 * 1024 * 1024;
const CANCELLED: &str = "Request cancelled.";
const MALFORMED: &str = "Invalid model response. Check the selected provider and protocol.";
const INCOMPLETE: &str = "The model did not finish its response. No pending tools were run.";

async fn emit(events: &Events, event: Event) -> Result<()> {
    events.send(event).await.map_err(|_| CANCELLED.into())
}

pub async fn run(
    endpoint: Endpoint,
    history: Vec<Value>,
    directory: PathBuf,
    agent: String,
    events: Events,
) -> Result<()> {
    let mut endpoint = endpoint;
    let scope = limits::Scope::inference(&endpoint)?;
    scope.check()?;
    if let Some(data) = &endpoint.plan_data {
        if endpoint.base_url != crate::plan::API || endpoint.protocol != "responses" || !endpoint.headers.is_empty() {
            return Err("ChatGPT plan connections require the OpenAI Responses endpoint.".into());
        }
        endpoint.api_key = Some(crate::plan::authorize(data, &endpoint.model, endpoint.variant.as_deref()).await?);
    }
    // A plan request may have refreshed its access token since admission.
    let guard = Guard::for_endpoint(&endpoint);
    let request = request(&crate::client()?, &endpoint)?;
    let mut tools = tools::definitions(&agent);
    let mut mcp = crate::mcp::Tools::discover(&directory, &agent, &mut tools).await;
    let mut body = wire::start(&endpoint, history, &tools)?;
    for step in 0..MAX_STEPS {
        // Bound actual network streams across sessions and workers, without
        // holding a permit while the user is considering a tool approval.
        let permit = tokio::select! {
            _ = events.closed() => return Err(CANCELLED.into()),
            permit = limits::REQUESTS.acquire() => permit.map_err(|_| CANCELLED)?,
        };
        scope.check()?;
        let mut response = tokio::select! {
            _ = events.closed() => return Err(CANCELLED.into()),
            response = send(&request, &body, &guard) => response?,
        };
        // Only renegotiate a field explicitly rejected on the first request.
        // Each field can be removed once. Never replay a successful stream.
        while step == 0 && matches!(response.status().as_u16(), 400 | 422) {
            let Some(field) = unsupported_field(&mut response, &body).await else { break };
            body.as_object_mut().unwrap().remove(field);
            scope.check()?;
            response = tokio::select! {
                _ = events.closed() => return Err(CANCELLED.into()),
                response = send(&request, &body, &guard) => response?,
            };
        }
        scope.observe(&response)?;
        let status = response.status();
        if !status.is_success() {
            if matches!(status.as_u16(), 401 | 403 | 404) {
                crate::providers::reject(&endpoint, status.as_u16());
                emit(&events, Event::AccessChanged).await?;
            }
            let hint = match status.as_u16() {
                301..=308 => "Set the final API endpoint directly. Redirects are disabled.",
                401 | 403 => "Check your credentials with /connect.",
                404 => "Check your model ID and provider base URL.",
                413 => "Reduce the prompt or start a new session.",
                _ => "Check the provider settings and try again.",
            };
            return Err(format!("Provider returned HTTP {}. {hint}", status.as_u16()));
        }
        let reply = tokio::select! {
            _ = events.closed() => return Err(CANCELLED.into()),
            reply = stream::receive(response, &endpoint.protocol, &events, &guard) => reply?,
        };
        drop(permit);
        if reply.calls.is_empty() {
            return Ok(());
        }
        if step + 1 == MAX_STEPS {
            return Err("Reached the tool step limit. Ask to continue with a narrower task.".into());
        }
        // Validate the complete batch before requesting any permissions. A name received
        // from the model never grants a capability that the current agent was not offered.
        for call in &reply.calls {
            guard.check_text(&call.id)?;
            guard.check_text(&call.name)?;
            guard.check(&call.input)?;
            let Some(def) = tools.iter().find(|d| d["name"] == call.name && body["tools"].is_array()) else {
                return Err("Model requested an unavailable tool. No pending tools were run.".into());
            };
            if call.name.starts_with("mcp__") {
                crate::mcp::validate(def, &call.input)?;
            } else {
                tools::validate(def, &call.input)?;
            }
        }
        let mut results = Vec::new();
        for call in &reply.calls {
            let (approval, decision) = oneshot::channel();
            emit(
                &events,
                Event::ToolRequest {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                    approval,
                },
            )
            .await?;
            let granted = tokio::select! {
                _ = events.closed() => return Err(CANCELLED.into()),
                decision = decision => decision.unwrap_or(false),
            };
            let mut change = None;
            let result = if granted && call.name.starts_with("mcp__") {
                mcp.execute(&call.name, &call.input).await
            } else if granted {
                tools::tracked(directory.clone(), call.name.clone(), call.input.clone()).await.map(|(output, edit)| {
                    change = edit;
                    output
                })
            } else {
                Err("Permission denied by the user.".into())
            };
            let error = result.is_err();
            let mut output = result.unwrap_or_else(|message| message);
            output.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
            protect_output(&guard, &mut output);
            emit(&events, Event::ToolResult { id: call.id.clone(), output: output.clone(), error, change }).await?;
            if !granted {
                return Err("Permission denied. Stopped without running the requested tool.".into());
            }
            results.push((output, error));
        }
        wire::append(&endpoint.protocol, &mut body, reply, results);
        if endpoint.plan_data.is_some() {
            for item in body["input"].as_array_mut().into_iter().flatten() {
                if item["type"] == "function_call" {
                    item["namespace"] = Value::String("agentxcode".into());
                }
            }
        }
    }
    Err("Reached the tool step limit.".into())
}

// A tool can read an application log, a source file or a command's stderr.
// Omit the entire result on a match: partial redaction could leave fragments
// of a multi-line private key or a second occurrence in the same result.
fn protect_output(guard: &Guard, output: &mut String) {
    if guard.contains(output) || crate::session::contains_secret(output) {
        *output = "Tool output withheld locally because it may contain credentials. Do not request the secret.".into();
    }
}

fn request(client: &reqwest::Client, endpoint: &Endpoint) -> Result<reqwest::RequestBuilder> {
    const INVALID: &str = "Check the provider base URL and protocol.";
    let mut url = crate::providers::endpoint(&endpoint.base_url).ok_or(INVALID)?;
    let google_path;
    let suffix = match endpoint.protocol.as_str() {
        "messages" => "messages",
        "responses" => "responses",
        "chat-completions" => "chat/completions",
        "generate-content" => {
            let model = endpoint.model.strip_prefix("models/").unwrap_or(&endpoint.model);
            if model.is_empty() || !model.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)) {
                return Err("Invalid Google model ID.".into());
            }
            url.query_pairs_mut().append_pair("alt", "sse");
            google_path = format!("models/{model}:streamGenerateContent");
            &google_path
        }
        _ => return Err("Unsupported provider protocol.".into()),
    };
    let path = url.path().trim_end_matches('/');
    if !path.ends_with(&format!("/{suffix}")) {
        url.set_path(&format!("{path}/{suffix}"));
    }
    let mut request = client.post(url).header("accept", "text/event-stream");
    if endpoint.protocol == "messages" {
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(key) = &endpoint.api_key {
        request = match endpoint.protocol.as_str() {
            "messages" => request.header("x-api-key", secret(key)?),
            "generate-content" => request.header("x-goog-api-key", secret(key)?),
            _ => request.bearer_auth(key),
        };
    }
    for (key, value) in &endpoint.headers {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| "Invalid provider header.")?;
        if matches!(
            name.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection" | "proxy-authorization"
        ) {
            return Err("Invalid provider header.".into());
        }
        request = request.header(name, secret(value)?);
    }
    Ok(request)
}

fn secret(value: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(value).map_err(|_| "Invalid provider credentials or header.")?;
    value.set_sensitive(true);
    Ok(value)
}

// Unlike the CLI's redirect-following transport, inference must not send API keys,
// custom authentication headers or prompt bodies to a newly supplied origin.
#[allow(clippy::disallowed_methods)]
async fn send(request: &reqwest::RequestBuilder, body: &Value, guard: &Guard) -> Result<reqwest::Response> {
    let data = serde_json::to_vec(body).map_err(|_| "Could not serialize the prompt.")?;
    if data.len() > MAX_INPUT {
        return Err("Prompt too large. Reduce its size or start a new session.".into());
    }
    guard.check(body)?;
    request
        .try_clone()
        .ok_or("Invalid provider request.")?
        .header("content-type", "application/json")
        .body(data)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "Provider request timed out."
            } else if e.is_builder() {
                "Invalid provider configuration."
            } else {
                "Could not reach the provider. Check your connection and base URL."
            }
            .into()
        })
}

async fn unsupported_field(response: &mut reqwest::Response, request: &Value) -> Option<&'static str> {
    if request.get("tools").is_none() && request.get("stream_options").is_none() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 8192 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&body).to_ascii_lowercase();
    let unsupported = [
        "unsupported",
        "does not support",
        "not supported",
        "unknown field",
        "unknown parameter",
        "unrecognized",
        "unexpected keyword",
        "extra inputs are not permitted",
        "not allowed",
    ]
    .iter()
    .any(|term| text.contains(term));
    if !unsupported {
        return None;
    }
    if text.contains("stream_options") || text.contains("include_usage") {
        return request.get("stream_options").map(|_| "stream_options");
    }
    if text.contains("tool") && request.get("tools").is_some() {
        return Some("tools");
    }
    None
}

struct Call {
    id: String,
    name: String,
    input: Value,
    signature: Option<String>,
}

#[derive(Default)]
struct Reply {
    text: String,
    reasoning: String,
    calls: Vec<Call>,
    extra: Vec<Value>,
}
