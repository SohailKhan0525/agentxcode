//! Supported effort identifiers are data, never instructions or arbitrary
//! request overlays. Keep a fixed-size set per model in the account cache.
use serde_json::{Value, json};

const IDS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Efforts([bool; IDS.len()]);

// A local preset, independent of each provider's named efforts. Leave ample
// room for a visible answer within the 8,192-token Messages output limit.
pub(super) fn budget(id: &str) -> Option<u32> {
    match id {
        "low" => Some(1024),
        "medium" => Some(2048),
        "high" => Some(4096),
        _ => None,
    }
}

impl Efforts {
    pub(crate) fn from_list(items: &Value) -> Self {
        let mut levels = Self::default();
        for item in items.as_array().into_iter().flatten() {
            if item["disabled"] == true || item["enabled"] == false || item["supported"] == false {
                continue;
            }
            let key = item.as_str().or_else(|| item["effort"].as_str()).or_else(|| item["id"].as_str());
            if let Some(index) = IDS.iter().position(|&id| Some(id) == key) {
                levels.0[index] = true;
            }
        }
        levels
    }

    fn matching(predicate: impl Fn(&str) -> bool) -> Self {
        Self(IDS.map(predicate))
    }

    pub(super) fn contains(self, id: &str) -> bool {
        IDS.iter().zip(self.0).any(|(name, enabled)| enabled && *name == id)
    }

    pub(super) fn configured(model: &Value, budgeted: bool) -> Self {
        let reasoning = &model["capabilities"]["reasoning"];
        if reasoning["supported"] == false {
            return Self::default();
        }
        if budgeted {
            let limits = &reasoning["budget"];
            let min = limits["min"].as_u64().unwrap_or(1024);
            let max = limits["max"].as_u64().unwrap_or(4096);
            let output = model["limit"]["output"].as_u64().unwrap_or(8192);
            let allowed = model.get("variants").map(Self::explicit);
            return Self::matching(|id| {
                let Some(tokens) = budget(id).map(u64::from) else { return false };
                limits.is_object()
                    && tokens >= min
                    && tokens <= max
                    && tokens < output
                    && allowed.is_none_or(|levels| levels.contains(id))
            });
        }
        let advertised = reasoning.get("effort").map(Self::from_list);
        match (advertised, model.get("variants").map(Self::explicit)) {
            // A customization can narrow a known model's capabilities. It
            // cannot turn an unsupported effort into a valid request.
            (Some(a), Some(b)) => Self::matching(|id| a.contains(id) && b.contains(id)),
            (a, b) => a.or(b).unwrap_or_default(),
        }
    }

    fn explicit(variants: &Value) -> Self {
        if variants.is_object() {
            return Self::matching(|id| {
                let v = &variants[id];
                (v == true || v.is_object())
                    && v["disabled"] != true
                    && v["enabled"] != false
                    && v["supported"] != false
            });
        }
        Self::from_list(variants)
    }

    pub(crate) fn advertised(row: &Value, router: bool) -> Option<Self> {
        if router {
            let reasoning = &row["reasoning"];
            let mut efforts = match reasoning.get("supported_efforts") {
                // OpenRouter documents null as all supported, absent as none.
                Some(Value::Null) => Self([true; IDS.len()]),
                Some(list) => Self::from_list(list),
                None => Self::default(),
            };
            if reasoning["mandatory"] == true {
                efforts.0[0] = false;
            }
            return Some(efforts);
        }
        if row["capabilities"]["reasoning"]["supported"] == false || row["thinking"] == false {
            return Some(Self::default());
        }
        let thinking = &row["capabilities"]["thinking"];
        if thinking.is_object() && matches!(row["id"].as_str(), Some("claude-haiku-4-5" | "claude-haiku-4-5-20251001"))
        {
            // This family supports manual thinking but has no named effort.
            return (thinking["supported"] == false || thinking["types"]["enabled"]["supported"] == false)
                .then_some(Self::default());
        }
        if let Some(effort) = row["capabilities"].get("effort") {
            return Some(Self::matching(|id| effort["supported"] != false && effort[id]["supported"] == true));
        }
        row.get("supported_reasoning_levels")
            .or_else(|| row.get("supported_reasoning_efforts"))
            .or_else(|| row["reasoning"].get("supported_efforts"))
            .or_else(|| row["capabilities"]["reasoning"].get("effort"))
            .or_else(|| row.get("variants").filter(|v| v.is_array()))
            .map(Self::from_list)
    }

    pub(crate) fn variants(self, protocol: &str) -> Value {
        IDS.into_iter()
            .zip(self.0)
            .filter(|(id, selected)| {
                *selected
                    && match protocol {
                        "messages" => !matches!(*id, "none" | "minimal"),
                        "generate-content" => !matches!(*id, "none" | "max"),
                        "chat-completions" | "responses" => true,
                        _ => false,
                    }
            })
            .map(|(id, _)| json!({"id":id}))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_efforts_are_explicit_and_bounded() {
        let router = json!({"reasoning":{"mandatory":true,
            "supported_efforts":["high","none","low","low","default","persistent"]}});
        assert_eq!(
            Efforts::advertised(&router, true).unwrap().variants("chat-completions"),
            json!([{"id":"low"},{"id":"high"}])
        );
        let all = json!({"reasoning":{"supported_efforts":null}});
        assert_eq!(
            Efforts::advertised(&all, true).unwrap().variants("chat-completions").as_array().unwrap().len(),
            IDS.len()
        );
        assert_eq!(Efforts::advertised(&json!({}), true), Some(Efforts::default()));
        let claude = json!({"capabilities":{"effort":{"supported": true,
            "medium":{"supported":true},"max":{"supported":false},"high":{"supported":true}}}});
        assert_eq!(
            Efforts::advertised(&claude, false).unwrap().variants("messages"),
            json!([{"id":"medium"},{"id":"high"}])
        );
        assert_eq!(Efforts::advertised(&json!({"thinking":false}), false), Some(Efforts::default()));
        assert_eq!(Efforts::advertised(&json!({"id":"no metadata"}), false), None);
    }

    #[test]
    fn custom_variants_cannot_forward_parameters_or_invalid_levels() {
        let config = json!({"variants":{"low":{},"medium":{"disabled":true},"high":{"headers":{"x-key":"secret"}},
            "max":{"body":{"model":"other"}},"id":"unknown","default":true}});
        assert_eq!(
            Efforts::configured(&config, false).variants("generate-content"),
            json!([{"id":"low"},{"id":"high"}])
        );
        let array = json!({"variants":["none",{"id":"medium","enabled":false},"max","minimal","none","xhigh"]});
        assert_eq!(Efforts::configured(&array, false).variants("messages"), json!([{"id":"xhigh"},{"id":"max"}]));
        let known = json!({"capabilities":{"reasoning":{"effort":["low","medium","high"]}},
            "variants":{"high":true,"max":true,"low":{"supported":false}}});
        assert_eq!(Efforts::configured(&known, false).variants("responses"), json!([{"id":"high"}]));
    }
}
