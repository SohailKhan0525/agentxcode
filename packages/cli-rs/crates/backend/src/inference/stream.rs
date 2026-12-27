//! Decode SSE incrementally, including UTF-8 code points split across network chunks.
//! A partial JSON tool call can never reach the permission or execution layer.

use super::privacy::Masker;
use super::{Call, Event, Events, INCOMPLETE, MALFORMED, MAX_CALLS, MAX_OUTPUT, Reply, Result, emit};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_EVENT: usize = 4 * 1024 * 1024;
const MAX_WIRE: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Draft {
    id: String,
    name: String,
    args: String,
}

#[derive(Default)]
struct State {
    reply: Reply,
    masker: Masker,
    drafts: BTreeMap<u64, Draft>,
    done: bool,
    thinking_signature: String,
}

impl State {
    fn draft(&mut self, index: u64) -> Result<&mut Draft> {
        if self.drafts.len() >= MAX_CALLS && !self.drafts.contains_key(&index) {
            return Err("Too many tool calls in one response.".into());
        }
        Ok(self.drafts.entry(index).or_default())
    }

    fn call(&mut self, id: String, name: String, input: Value, signature: Option<String>) -> Result<()> {
        if id.is_empty()
            || id.len() > 256
            || id.chars().any(char::is_control)
            || name.is_empty()
            || !input.is_object()
            || self.reply.calls.len() >= MAX_CALLS
            || self.reply.calls.iter().any(|call| call.id == id)
        {
            return Err(MALFORMED.into());
        }
        self.reply.calls.push(Call { id, name, input, signature });
        Ok(())
    }

    async fn finish(mut self, events: &Events) -> Result<Reply> {
        if !self.done {
            return Err(INCOMPLETE.into());
        }
        for (_, draft) in std::mem::take(&mut self.drafts) {
            let input = serde_json::from_str(&draft.args).map_err(|_| "Invalid tool arguments.")?;
            self.call(draft.id, draft.name, input, None)?;
        }
        if let Some((reasoning, text)) = self.masker.finish() {
            self.append_delta(reasoning, text, events).await?;
        }
        if self.reply.calls.is_empty() && self.reply.text.is_empty() {
            return Err("The model returned no answer.".into());
        }
        Ok(self.reply)
    }

    async fn delta(&mut self, text: &str, reasoning: bool, events: &Events) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if self.reply.text.len() + self.reply.reasoning.len() + text.len() > MAX_OUTPUT {
            return Err("Model output too large.".into());
        }
        let mut text = text.to_owned();
        text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
        for (kind, part) in self.masker.push(reasoning, text) {
            self.append_delta(kind, part, events).await?;
        }
        Ok(())
    }

    async fn append_delta(&mut self, reasoning: bool, text: String, events: &Events) -> Result<()> {
        if self.reply.text.len() + self.reply.reasoning.len() + text.len() > MAX_OUTPUT {
            return Err("Model output too large.".into());
        }
        if reasoning {
            self.reply.reasoning.push_str(&text);
            emit(events, Event::Reasoning(text)).await
        } else {
            self.reply.text.push_str(&text);
            emit(events, Event::Text(text)).await
        }
    }

    async fn parse(&mut self, protocol: &str, frame: Value, events: &Events) -> Result<()> {
        if !frame["error"].is_null() || frame["type"] == "error" {
            return Err("The provider returned an error during generation.".into());
        }
        match protocol {
            "messages" => self.messages(&frame, events).await,
            "responses" => self.responses(&frame, events).await,
            "generate-content" => self.google(&frame, events).await,
            "chat-completions" => self.chat(&frame, events).await,
            _ => Err(MALFORMED.into()),
        }
    }

    async fn chat(&mut self, frame: &Value, events: &Events) -> Result<()> {
        let choice = &frame["choices"][0];
        if !choice["error"].is_null() {
            return Err("The provider returned an error during generation.".into());
        }
        if choice.is_null() {
            return Ok(());
        }
        let delta = choice.get("delta").filter(|v| !v.is_null()).unwrap_or(&choice["message"]);
        if self.done {
            // Some compatible servers repeat the stop choice in a usage
            // trailer. Only a content-free trailer can follow completion.
            let empty = |v: &Value| {
                v.is_null()
                    || v.as_object().is_some_and(|obj| {
                        obj.values().all(|part| {
                            part.is_null() || part.as_str() == Some("") || part.as_array().is_some_and(Vec::is_empty)
                        })
                    })
            };
            if empty(&choice["delta"])
                && empty(&choice["message"])
                && choice["error"].is_null()
                && matches!(choice["finish_reason"].as_str(), None | Some("" | "stop" | "tool_calls" | "eos"))
            {
                return Ok(());
            }
            return Err(MALFORMED.into());
        }
        self.delta(text(delta.get("reasoning_content").unwrap_or(&delta["reasoning"])), true, events).await?;
        self.delta(text(&delta["content"]), false, events).await?;
        if delta["content"].is_null() {
            self.delta(text(&delta["refusal"]), false, events).await?;
        }
        for (i, call) in list(&delta["tool_calls"]).iter().enumerate() {
            let draft = self.draft(call["index"].as_u64().unwrap_or(i as u64))?;
            draft.id.push_str(text(&call["id"]));
            draft.name.push_str(text(&call["function"]["name"]));
            draft.args.push_str(text(&call["function"]["arguments"]));
        }
        match choice["finish_reason"].as_str() {
            Some("stop" | "tool_calls" | "eos") => self.done = true,
            Some("") | None => {}
            _ => return Err(INCOMPLETE.into()),
        }
        Ok(())
    }

    async fn messages(&mut self, frame: &Value, events: &Events) -> Result<()> {
        let index = frame["index"].as_u64().unwrap_or_default();
        match text(&frame["type"]) {
            "message" => {
                for part in list(&frame["content"]) {
                    match text(&part["type"]) {
                        "text" => self.delta(text(&part["text"]), false, events).await?,
                        "tool_use" => self.call(
                            text(&part["id"]).into(),
                            text(&part["name"]).into(),
                            part["input"].clone(),
                            None,
                        )?,
                        "thinking" | "redacted_thinking" => self.reply.extra.push(part.clone()),
                        _ => {}
                    }
                }
                self.done = matches!(text(&frame["stop_reason"]), "end_turn" | "stop_sequence" | "tool_use");
            }
            "content_block_start" => {
                let part = &frame["content_block"];
                match text(&part["type"]) {
                    "text" => self.delta(text(&part["text"]), false, events).await?,
                    "thinking" => self.delta(text(&part["thinking"]), true, events).await?,
                    "redacted_thinking" => self.reply.extra.push(part.clone()),
                    "tool_use" => {
                        let draft = self.draft(index)?;
                        draft.id = text(&part["id"]).into();
                        draft.name = text(&part["name"]).into();
                        if part["input"].as_object().is_some_and(|obj| !obj.is_empty()) {
                            draft.args = part["input"].to_string();
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let delta = &frame["delta"];
                match text(&delta["type"]) {
                    "text_delta" => self.delta(text(&delta["text"]), false, events).await?,
                    "thinking_delta" => self.delta(text(&delta["thinking"]), true, events).await?,
                    "signature_delta" => self.thinking_signature.push_str(text(&delta["signature"])),
                    "input_json_delta" => self.draft(index)?.args.push_str(text(&delta["partial_json"])),
                    _ => {}
                }
            }
            "content_block_stop" if !self.thinking_signature.is_empty() => {
                self.reply.extra.push(serde_json::json!({
                    "type": "thinking", "thinking": self.reply.reasoning,
                    "signature": std::mem::take(&mut self.thinking_signature)
                }));
            }
            "message_delta"
                if !matches!(text(&frame["delta"]["stop_reason"]), "end_turn" | "stop_sequence" | "tool_use" | "") =>
            {
                return Err(INCOMPLETE.into());
            }
            "message_stop" => self.done = true,
            _ => {}
        }
        Ok(())
    }

    async fn responses(&mut self, frame: &Value, events: &Events) -> Result<()> {
        match text(&frame["type"]) {
            "response.output_text.delta" | "response.refusal.delta" => {
                self.delta(text(&frame["delta"]), false, events).await?;
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.delta(text(&frame["delta"]), true, events).await?;
            }
            "response.failed" | "response.incomplete" | "response.cancelled" => return Err(INCOMPLETE.into()),
            "" if frame.get("usage").is_some()
                && frame.get("status").is_none()
                && frame.get("output").is_none()
                && frame.get("response").is_none() => {}
            "response.completed" | "" => {
                let response = frame.get("response").unwrap_or(frame);
                if response["status"] != "completed" || !response["error"].is_null() {
                    return Err(INCOMPLETE.into());
                }
                let needs_text = self.reply.text.is_empty() && !self.masker.pending_text();
                // The completed response contains the authoritative output list, including
                // arguments fragmented across multiple delta frames and encrypted reasoning.
                for item in list(&response["output"]) {
                    match text(&item["type"]) {
                        "function_call" => {
                            let input = serde_json::from_str(text(&item["arguments"])).map_err(|_| MALFORMED)?;
                            self.call(text(&item["call_id"]).into(), text(&item["name"]).into(), input, None)?;
                        }
                        "reasoning" if item["encrypted_content"].is_string() => self.reply.extra.push(item.clone()),
                        "message" if needs_text => {
                            for part in list(&item["content"]) {
                                self.delta(text(part.get("text").unwrap_or(&part["refusal"])), false, events).await?;
                            }
                        }
                        _ => {}
                    }
                }
                self.done = true;
            }
            _ => {}
        }
        Ok(())
    }

    async fn google(&mut self, frame: &Value, events: &Events) -> Result<()> {
        let choice = &frame["candidates"][0];
        for part in list(&choice["content"]["parts"]) {
            if let Some(call) = part.get("functionCall") {
                let id = call["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("call_{:016x}", rand::random::<u64>()));
                self.call(
                    id,
                    text(&call["name"]).into(),
                    call["args"].clone(),
                    part["thoughtSignature"].as_str().map(str::to_owned),
                )?;
            } else {
                self.delta(text(&part["text"]), part["thought"] == true, events).await?;
            }
        }
        match text(&choice["finishReason"]) {
            "STOP" => self.done = true,
            "" => {}
            _ => return Err(INCOMPLETE.into()),
        }
        Ok(())
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Buffer only an incomplete event, not the response. Data lines can be split
/// arbitrarily between reads. Multiple data lines in a block join with LF.
#[derive(Default)]
struct Decoder {
    line: Vec<u8>,
    data: Vec<u8>,
    previous_cr: bool,
}

impl Decoder {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut ready = Vec::new();
        for &byte in chunk {
            if byte == b'\n' && self.previous_cr {
                self.previous_cr = false;
                continue;
            }
            self.previous_cr = byte == b'\r';
            if !matches!(byte, b'\n' | b'\r') {
                if self.data.len() + self.line.len() >= MAX_EVENT {
                    return Err("Provider event too large.".into());
                }
                self.line.push(byte);
                continue;
            }
            if self.line.is_empty() && !self.data.is_empty() {
                ready.push(std::mem::take(&mut self.data));
            } else if let Some(bytes) = self.line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(bytes.strip_prefix(b" ").unwrap_or(bytes));
            }
            self.line.clear();
        }
        Ok(ready)
    }
}

pub(super) async fn receive(
    response: reqwest::Response,
    protocol: &str,
    events: &Events,
    guard: &super::Guard,
) -> Result<Reply> {
    // Usage is cumulative within one HTTP request. Emit it once, including
    // when the provider reports a billed but incomplete generation.
    let mut meter = super::usage::Meter::default();
    let result = decode(response, protocol, events, &mut meter, guard).await;
    let usage = meter.finish(protocol);
    if usage.total > 0 {
        emit(events, Event::Usage(usage)).await?;
    }
    result
}

async fn decode(
    mut response: reqwest::Response,
    protocol: &str,
    events: &Events,
    meter: &mut super::usage::Meter,
    guard: &super::Guard,
) -> Result<Reply> {
    let single = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    let mut decoder = Decoder::default();
    let mut size = 0;
    let mut state = State { masker: Masker::new(guard.clone()), ..Default::default() };
    loop {
        let chunk = match response.chunk().await {
            Ok(data) => data,
            // Some proxies end HTTP without a closing chunk *after* a
            // complete turn. Never recover a tool call or partial SSE frame.
            Err(_)
                if state.done
                    && state.drafts.is_empty()
                    && state.reply.calls.is_empty()
                    && decoder.line.is_empty()
                    && decoder.data.is_empty() =>
            {
                break;
            }
            Err(_) => return Err(INCOMPLETE.into()),
        };
        let bytes = chunk.as_deref().unwrap_or(b"\n\n");
        size += bytes.len();
        if size > MAX_WIRE || (single && size > MAX_EVENT) {
            return Err("Provider response too large.".into());
        }
        if single {
            if chunk.is_none() {
                let frame = serde_json::from_slice(&decoder.data).map_err(|_| MALFORMED)?;
                meter.observe(protocol, &frame);
                state.parse(protocol, frame, events).await?;
                break;
            }
            decoder.data.extend_from_slice(bytes);
            continue;
        }
        for data in decoder.push(bytes)? {
            let data = data.trim_ascii();
            if data.is_empty() {
                continue;
            }
            if data == b"[DONE]" {
                if protocol == "chat-completions" && state.drafts.is_empty() {
                    state.done = true;
                }
                return state.finish(events).await;
            }
            let frame = serde_json::from_slice(data).map_err(|_| MALFORMED)?;
            meter.observe(protocol, &frame);
            state.parse(protocol, frame, events).await?;
        }
        if chunk.is_none() {
            break;
        }
    }
    state.finish(events).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_utf8_multiline_and_crlf() {
        let mut decoder = Decoder::default();
        let mut frames = vec![];
        for byte in ": ping\r\n\r\ndata: {\"a\":\r\ndata:\"😊\"}\r\n\r\ndata: [DONE]\r\r".as_bytes() {
            frames.extend(decoder.push(&[*byte]).unwrap());
        }
        assert_eq!(frames, [b"{\"a\":\n\"\xf0\x9f\x98\x8a\"}".to_vec(), b"[DONE]".to_vec()]);
    }

    #[tokio::test]
    async fn truncated_tool_calls_are_never_considered_complete() {
        let mut state = State::default();
        let (events, _rx) = tokio::sync::mpsc::channel(1);
        state
            .parse(
                "chat-completions",
                serde_json::json!({"choices": [{"delta": {"tool_calls": [
                    {"id":"a","function":{"name":"read","arguments":"{}"}}
                ]}}]}),
                &events,
            )
            .await
            .unwrap();
        assert!(state.finish(&events).await.is_err());
    }
}
