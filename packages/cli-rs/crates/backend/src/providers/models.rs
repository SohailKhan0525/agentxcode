use std::collections::{BTreeSet, HashSet};
use std::io::{BufRead, BufReader};

use flate2::read::ZlibDecoder;
use opencode_util::time::Date;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Efforts, Model, Source, blocked, config, endpoint, setting, variable};

const PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/models.zlib"));

#[derive(Deserialize)]
struct RowID {
    id: String,
}

impl Source {
    pub(super) fn lookup(&self, id: &str) -> Result<Option<Model>, String> {
        Ok(self.rows(Some(id))?.pop())
    }

    pub(super) fn models(&self) -> Result<Vec<Model>, String> {
        self.rows(None)
    }

    fn rows(&self, wanted: Option<&str>) -> Result<Vec<Model>, String> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        if let Some(index) = self.catalog {
            // Read one record at a time. Resolving one model should never
            // allocate every model's pricing, capabilities and variants.
            let mut reader = BufReader::new(ZlibDecoder::new(&PACKED[index.start..index.end]));
            let mut line = Vec::new();
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line).map_err(|_| "Cannot read model catalog")? == 0 {
                    break;
                }
                if let Some(wanted) = wanted {
                    let item: RowID = serde_json::from_slice(&line).map_err(|_| "Cannot decode catalog row")?;
                    if item.id != wanted {
                        continue;
                    }
                }
                let mut model: Value = serde_json::from_slice(&line).map_err(|_| "Cannot decode model catalog")?;
                let id = model["id"].as_str().ok_or("Missing catalog ID")?.to_owned();
                if let Some(extra) = self.options["models"].get(&id) {
                    seen.insert(id.clone());
                    config::merge(&mut model, extra.clone());
                }
                if let Some(row) = self.model(&id, &model) {
                    rows.push(row);
                }
                if wanted.is_some() {
                    return Ok(rows);
                }
            }
        }
        for (id, item) in self.options["models"].as_object().into_iter().flatten() {
            if wanted.is_none_or(|wanted| wanted == id)
                && !seen.contains(id)
                && let Some(row) = self.model(id, item)
            {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn model(&self, id: &str, model: &Value) -> Option<Model> {
        if blocked(model)
            || !model.is_object()
            || !valid_model(id)
            || model.get("type").is_some_and(|ty| ty != "chat")
            || self.options["blacklist"].as_array().is_some_and(|a| a.iter().any(|m| m == id))
            || self.options["whitelist"].as_array().is_some_and(|a| !a.iter().any(|m| m == id))
        {
            return None;
        }
        let options = &self.options;
        let configured = model["settings"].get("baseURL").or_else(|| options["settings"].get("baseURL"));
        let base_url = match configured {
            Some(base) => setting(base, self.trusted)?,
            None => expand(model["baseURL"].as_str()?, self.trusted)?,
        };
        let url = endpoint(&base_url)?;
        if !self.trusted && !config::loopback(&url) {
            return None;
        }
        let protocol = match model["package"].as_str().or_else(|| options["package"].as_str()) {
            Some(pkg) if pkg.contains("anthropic") => "messages",
            Some(pkg) if pkg.contains("google") || pkg.contains("gemini") => "generate-content",
            Some(pkg) if pkg.ends_with("/responses") => "responses",
            Some(pkg) if pkg.contains("openai-compatible") || pkg.ends_with("/chat") => "chat-completions",
            _ => model["protocol"].as_str().unwrap_or("chat-completions"),
        };
        if !matches!(protocol, "chat-completions" | "messages" | "responses" | "generate-content") {
            return None;
        }
        let actual = model["modelID"].as_str().unwrap_or(id);
        if !valid_model(actual) {
            return None;
        }
        let caps = &model["capabilities"];
        let tools = caps["tools"].as_bool().unwrap_or(true);
        // Only known models on their original service accept token budgets
        // instead of named effort levels. Arbitrary model aliases, projects
        // and custom hosts cannot opt other routes into this translation.
        let budgeted = self.catalog.is_some()
            && id == actual
            && matches!(
                (self.id.as_str(), url.host_str(), protocol, actual),
                (
                    "google",
                    Some("generativelanguage.googleapis.com"),
                    "generate-content",
                    "gemini-2.5-pro" | "gemini-2.5-flash" | "gemini-2.5-flash-lite"
                ) | (
                    "anthropic",
                    Some("api.anthropic.com"),
                    "messages",
                    "claude-haiku-4-5" | "claude-haiku-4-5-20251001"
                )
            );
        let variants = Efforts::configured(model, budgeted).variants(protocol);
        let release = model["releaseDate"]
            .as_str()
            .and_then(|raw| if raw.len() == 7 { Date::parse(&format!("{raw}-01")) } else { Date::parse(raw) })
            .map_or(0, |date| date.days() * 86_400_000);
        let status =
            model["status"].as_str().filter(|s| matches!(*s, "deprecated" | "beta" | "alpha")).unwrap_or("active");
        let mut info = json!({
             "id":id,"modelID":actual,"providerID":self.id,
             "name":model["name"].as_str().unwrap_or(id),
             "type":"chat","family":model["family"].as_str(),"status":status,
             "enabled":true, "time":{"released":release},
             "capabilities":{
                 "tools":tools,"input":media(&caps["input"]),"output":media(&caps["output"]),
                 "temperature":caps["temperature"].as_bool()
             },
             "variants":variants,
             "limit":{"context":positive(&model["limit"]["context"],0),
                      "output":positive(&model["limit"]["output"],8192)},
             "cost":cost(&model["cost"]),
        });
        if let Some(limit) = model["limit"]["input"].as_i64().filter(|n| *n > 0) {
            info["limit"]["input"] = json!(limit);
        }
        // A built-in provider may be pointed at another origin in trusted
        // config. Do not send saved or ambient vendor keys to that origin.
        let redirected = self.catalog.is_some()
            && options["canonical"].as_str().is_none_or(|canonical| canonical == self.id)
            && options["settings"].get("baseURL").is_some()
            // An override merged into the catalog row is not an independent
            // source of proof that the configured URL is the vendor origin.
            && (options["models"][id].get("baseURL").is_some()
                || model["baseURL"]
                    .as_str()
                    .and_then(|s| expand(s, self.trusted))
                    .and_then(|s| endpoint(&s))
                    .is_none_or(|original| original.origin() != url.origin()));
        Some(Model { info, base_url, protocol: protocol.into(), redirected, budgeted })
    }
}

fn valid_model(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control)
}

fn positive(v: &Value, default: i64) -> i64 {
    v.as_i64().filter(|n| *n > 0).unwrap_or(default)
}

// Only the trusted catalog's account/region template inputs may be expanded.
// Secrets cannot be interpolated in a URL by a project.
fn expand(raw: &str, trusted: bool) -> Option<String> {
    let mut base = raw.to_owned();
    if !raw.contains('$') {
        return Some(base);
    }
    if trusted {
        for field in [
            "CLOUDFLARE_ACCOUNT_ID",
            "CLOUDFLARE_GATEWAY_ID",
            "AZURE_RESOURCE_NAME",
            "INFOMANIAK_PRODUCT_ID",
            "AWS_REGION",
            "SNOWFLAKE_ACCOUNT",
            "WATSONX_REGION",
        ] {
            let placeholder = format!("${{{field}}}");
            if base.contains(&placeholder) {
                let value = variable(field)?;
                if !value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
                    return None;
                }
                base = base.replace(&placeholder, &value);
            }
        }
    }
    Some(base)
}

fn media(items: &Value) -> Vec<&str> {
    let types = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|mime| match mime.split_once('/').map_or(mime, |parts| parts.0) {
            kind @ ("text" | "audio" | "video" | "image" | "pdf") => Some(kind),
            _ if mime == "application/pdf" => Some("pdf"),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    if types.is_empty() { vec!["text"] } else { types.into_iter().collect() }
}

fn cost(value: &Value) -> Vec<Value> {
    let items = value.as_array().map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    items.iter().filter_map(|v|Some(json!({
        "input":v["input"].as_f64()?, "output":v["output"].as_f64()?,
        "cache":{"read":v["cache"]["read"].as_f64().unwrap_or_default(),"write":v["cache"]["write"].as_f64().unwrap_or_default()}
    }))).collect()
}
