//! Normalize each model request into non-overlapping counts for the session.
//! A stream can repeat cumulative snapshots or send only changed fields.
use serde_json::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    // Some compatible providers report a total without a complete breakdown.
    pub total: u64,
}

#[derive(Default)]
pub(super) struct Meter {
    input: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    tool_input: u64,
    cache_miss: Option<u64>,
}

impl Meter {
    pub(super) fn observe(&mut self, protocol: &str, frame: &Value) {
        if protocol == "generate-content" {
            if let Some(usage) = frame.get("usageMetadata") {
                self.input = usage["promptTokenCount"].as_u64().or(self.input);
                self.output = usage["candidatesTokenCount"].as_u64().or(self.output);
                self.total = usage["totalTokenCount"].as_u64().or(self.total);
                self.tool_input = usage["toolUsePromptTokenCount"].as_u64().unwrap_or(self.tool_input);
                self.reasoning = usage["thoughtsTokenCount"].as_u64().unwrap_or(self.reasoning);
                self.cache_read = usage["cachedContentTokenCount"].as_u64().unwrap_or(self.cache_read);
            }
            return;
        }

        // The initial Anthropic message and completed OpenAI Response wrap
        // their usage, unlike a bare JSON result or a chat usage-only chunk.
        let wrapped = if protocol == "messages" { "message" } else { "response" };
        for usage in [frame.get("usage"), frame[wrapped].get("usage")].into_iter().flatten().filter(|u| u.is_object()) {
            self.total = usage["total_tokens"].as_u64().or(self.total);
            if protocol == "messages" {
                self.anthropic(usage);
                continue;
            }
            self.input = usage["prompt_tokens"].as_u64().or_else(|| usage["input_tokens"].as_u64()).or(self.input);
            self.output =
                usage["completion_tokens"].as_u64().or_else(|| usage["output_tokens"].as_u64()).or(self.output);
            self.cache_miss = usage["prompt_cache_miss_tokens"].as_u64().or(self.cache_miss);
            self.cache_read = usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| usage["input_tokens_details"]["cached_tokens"].as_u64())
                .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
                .or_else(|| usage["cached_tokens"].as_u64())
                .or_else(|| usage["cache_read_input_tokens"].as_u64())
                .unwrap_or(self.cache_read);
            self.cache_write = usage["prompt_tokens_details"]["cache_write_tokens"]
                .as_u64()
                .or_else(|| usage["input_tokens_details"]["cache_write_tokens"].as_u64())
                .or_else(|| usage["prompt_tokens_details"]["cache_creation_input_tokens"].as_u64())
                .or_else(|| usage["cache_created_input_tokens"].as_u64())
                .or_else(|| usage["cache_creation_input_tokens"].as_u64())
                .unwrap_or(self.cache_write);
            self.reasoning = usage["completion_tokens_details"]["reasoning_tokens"]
                .as_u64()
                .or_else(|| usage["output_tokens_details"]["reasoning_tokens"].as_u64())
                .or_else(|| usage["reasoning_tokens"].as_u64())
                .unwrap_or(self.reasoning);
        }
    }

    fn anthropic(&mut self, usage: &Value) {
        // When a provider performs multiple iterations, charge each exactly
        // once. The top-level counts can describe just the final iteration.
        let iterations = usage["iterations"].as_array().filter(|rows| !rows.is_empty());
        let count = |field: fn(&Value) -> Option<u64>| {
            iterations
                .and_then(|rows| rows.iter().filter_map(field).reduce(u64::saturating_add))
                .or_else(|| field(usage))
        };
        self.input = count(|u| u["input_tokens"].as_u64()).or(self.input);
        self.output = count(|u| u["output_tokens"].as_u64()).or(self.output);
        self.cache_read = count(|u| u["cache_read_input_tokens"].as_u64()).unwrap_or(self.cache_read);
        self.cache_write = count(|u| {
            u["cache_creation_input_tokens"].as_u64().or_else(|| {
                let ttl = &u["cache_creation"];
                [ttl["ephemeral_5m_input_tokens"].as_u64(), ttl["ephemeral_1h_input_tokens"].as_u64()]
                    .into_iter()
                    .flatten()
                    .reduce(u64::saturating_add)
            })
        })
        .unwrap_or(self.cache_write);
        self.reasoning = count(|u| u["output_tokens_details"]["thinking_tokens"].as_u64()).unwrap_or(self.reasoning);
    }

    pub(super) fn finish(self, protocol: &str) -> Usage {
        // Anthropic separates cache reads and writes from ordinary input.
        // OpenAI and Google include them in the prompt count.
        let prompt = self.input.or_else(|| self.cache_miss.map(|miss| miss.saturating_add(self.cache_read)));
        let mut input = prompt.unwrap_or_default();
        let mut cache_read = self.cache_read;
        let mut cache_write = self.cache_write;
        if protocol != "messages" && prompt.is_some() {
            cache_read = cache_read.min(input);
            input -= cache_read;
            cache_write = cache_write.min(input);
            input -= cache_write;
        }
        input = input.saturating_add(self.tool_input);
        let mut output = self.output.unwrap_or_default();
        let mut reasoning = self.reasoning;
        // Gemini reports thoughts beside visible output. Some chat gateways
        // preserve that split, in which case the reported total confirms it.
        let separate = protocol == "generate-content"
            || (protocol == "chat-completions"
                && prompt
                    .is_some_and(|value| self.total == Some(value.saturating_add(output).saturating_add(reasoning))));
        if self.output.is_some() && !separate {
            reasoning = reasoning.min(output);
            output -= reasoning;
        }
        let classified = [input, output, reasoning, cache_read, cache_write].into_iter().fold(0, u64::saturating_add);
        let total = self.total.unwrap_or_default().max(classified);
        // Infer a missing side only when we have the other. Never invent a
        // split for a total-only response or double count an included subset.
        match (prompt, self.output) {
            (Some(_), None) => output += total - classified,
            (None, Some(_)) => input += total - classified,
            _ => {}
        }
        Usage { input, output, reasoning, cache_read, cache_write, total }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(protocol: &str, frames: &[Value]) -> Usage {
        let mut meter = Meter::default();
        for frame in frames {
            meter.observe(protocol, frame);
        }
        meter.finish(protocol)
    }

    #[test]
    fn chat_counts_the_final_snapshot_once_and_does_not_add_subsets_twice() {
        let final_chunk = json!({"choices":[],"usage":{
            "prompt_tokens":90,"completion_tokens":20,"total_tokens":110,
            "prompt_tokens_details":{"cached_tokens":60,"cache_write_tokens":5},
            "completion_tokens_details":{"reasoning_tokens":8}
        }});
        let actual = read(
            "chat-completions",
            &[json!({"usage":null}), json!({"usage":{"completion_tokens":3}}), final_chunk.clone(), final_chunk],
        );
        assert_eq!(actual, Usage { input: 25, output: 12, reasoning: 8, cache_read: 60, cache_write: 5, total: 110 });
    }

    #[test]
    fn chat_compatible_aliases_and_extra_thinking_are_reconciled_with_total() {
        let actual = read(
            "chat-completions",
            &[json!({"usage":{
                "prompt_tokens":100,"completion_tokens":6,"reasoning_tokens":25,
                "prompt_cache_hit_tokens":60,"total_tokens":131
            }})],
        );
        assert_eq!(
            actual,
            Usage { input: 40, output: 6, reasoning: 25, cache_read: 60, total: 131, ..Usage::default() }
        );
    }

    #[test]
    fn responses_and_chatgpt_use_same_breakdown_in_json_and_sse() {
        let response = json!({"status":"completed","usage":{
            "input_tokens":50,"input_tokens_details":{"cached_tokens":10,"cache_write_tokens":4},
            "output_tokens":20,"output_tokens_details":{"reasoning_tokens":7},"total_tokens":70
        }});
        let expected = Usage { input: 36, output: 13, reasoning: 7, cache_read: 10, cache_write: 4, total: 70 };
        assert_eq!(read("responses", std::slice::from_ref(&response)), expected);
        assert_eq!(read("responses", &[json!({"type":"response.completed","response":response})]), expected);
    }

    #[test]
    fn messages_preserve_separate_cache_counts_across_partial_updates() {
        let actual = read(
            "messages",
            &[
                json!({"type":"message_start","message":{"usage":{"input_tokens":15,"output_tokens":1,
              "cache_read_input_tokens":41,"cache_creation_input_tokens":2}}}),
                json!({"type":"message_delta","usage":{"output_tokens":12,"output_tokens_details":{"thinking_tokens":9}}}),
                json!({"type":"message_delta","usage":{"input_tokens":null,"output_tokens":16}}),
            ],
        );
        assert_eq!(actual, Usage { input: 15, output: 7, reasoning: 9, cache_read: 41, cache_write: 2, total: 74 });
    }

    #[test]
    fn messages_billed_iterations_replace_the_top_level_snapshot() {
        let actual = read(
            "messages",
            &[json!({"usage":{"input_tokens":7,"output_tokens":3,"iterations":[
                {"input_tokens":10,"cache_read_input_tokens":100,"output_tokens":5,"cache_creation_input_tokens":4},
                {"input_tokens":7,"cache_read_input_tokens":100,"output_tokens":3}
            ]}})],
        );
        assert_eq!(actual, Usage { input: 17, output: 8, reasoning: 0, cache_read: 200, cache_write: 4, total: 229 });
    }

    #[test]
    fn gemini_includes_tool_prompts_and_thoughts_once() {
        let actual = read(
            "generate-content",
            &[
                json!({"usageMetadata":{"promptTokenCount":11,"cachedContentTokenCount":8,"totalTokenCount":11}}),
                json!({"usageMetadata":{"toolUsePromptTokenCount":9,"thoughtsTokenCount":14,
                "candidatesTokenCount":5,"totalTokenCount":39}}),
            ],
        );
        assert_eq!(actual, Usage { input: 12, output: 5, reasoning: 14, cache_read: 8, cache_write: 0, total: 39 });
    }

    #[test]
    fn incomplete_breakdowns_only_infer_unambiguous_parts() {
        let usage = |v: Value| read("chat-completions", &[json!({"usage":v})]);
        assert_eq!(usage(json!({"total_tokens":11})), Usage { total: 11, ..Usage::default() });
        assert_eq!(
            usage(json!({"completion_tokens":3,"total_tokens":11})),
            Usage { input: 8, output: 3, total: 11, ..Usage::default() }
        );
        assert_eq!(
            usage(json!({"prompt_tokens":7,"reasoning_tokens":2,"total_tokens":11})),
            Usage { input: 7, output: 2, reasoning: 2, total: 11, ..Usage::default() }
        );
        assert_eq!(
            usage(json!({"input_tokens":7,"output_tokens":2,"total_tokens":11})),
            Usage { input: 7, output: 2, total: 11, ..Usage::default() }
        );
        assert_eq!(usage(json!({"completion_tokens":-1,"prompt_tokens":null})), Usage::default());
    }

    #[test]
    fn cache_components_fill_missing_totals_without_overriding_an_aggregate() {
        let split = read(
            "chat-completions",
            &[
                json!({"usage":{"prompt_cache_miss_tokens":13}}),
                json!({"usage":{"prompt_cache_hit_tokens":8,"completion_tokens":3}}),
            ],
        );
        assert_eq!(split, Usage { input: 13, cache_read: 8, output: 3, total: 24, ..Usage::default() });
        let creation = json!({"ephemeral_5m_input_tokens":6,"ephemeral_1h_input_tokens":5});
        let split = read("messages", &[json!({"usage":{"cache_creation":creation}})]);
        assert_eq!(split.cache_write, 11);
        let aggregate =
            read("messages", &[json!({"usage":{"cache_creation":creation,"cache_creation_input_tokens":12}})]);
        assert_eq!(aggregate.cache_write, 12);
    }

    #[test]
    fn malformed_details_cannot_overflow_or_duplicate_counts() {
        let actual = read(
            "chat-completions",
            &[json!({"usage":{"prompt_tokens":5,"completion_tokens":2,
            "cached_tokens":u64::MAX,"cache_created_input_tokens":u64::MAX,"reasoning_tokens":u64::MAX}})],
        );
        assert_eq!(actual, Usage { cache_read: 5, reasoning: 2, total: 7, ..Usage::default() });
        assert_eq!(read("messages", &[json!({"usage":{"input_tokens":u64::MAX,"output_tokens":1}})]).total, u64::MAX);
    }
}
