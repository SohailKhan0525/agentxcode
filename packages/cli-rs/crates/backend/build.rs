//! Compile the checked-in snapshot to independently compressed provider records.
//! Opening /connect needs only the index. /models inflates only connected providers.
use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use serde_json::{Value, json};

const SOURCE: &str = "../../../core/src/models-dev/snapshot.txt";
const CHAT: [&str; 4] = ["messages", "generate-content", "chat-completions", "responses"];

fn main() {
    println!("cargo:rerun-if-changed={SOURCE}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let providers: Value = serde_json::from_slice(&fs::read(SOURCE).unwrap()).unwrap();
    let mut index = json!({});
    let mut data = Vec::new();
    for (id, provider) in providers.as_object().unwrap() {
        if matches!(id.as_str(), "opencode" | "opencode-go" | "opencode-zen") {
            continue;
        }
        let start = data.len();
        let mut rows = ZlibEncoder::new(&mut data, Compression::fast());
        let mut count = 0;
        for (name, model) in provider["models"].as_object().unwrap() {
            if model["type"] != "chat" {
                continue;
            }
            let recommended = model["recommended_api"].as_str().unwrap_or_default();
            let Some(protocol) = std::iter::once(recommended)
                .chain(CHAT)
                .find(|p| CHAT.contains(p) && model["api"][*p]["base_url"].is_string())
            else {
                continue;
            };
            let base = &model["api"][protocol]["base_url"];
            let caps = &model["capabilities"];
            let input = &model["cost"]["text"]["input"];
            let cache = &input["cache"];
            let write = cache["write"].as_object().and_then(|items| items.values().next()).unwrap_or(&cache["write"]);
            let cost = if input["price"].is_number() || model["cost"]["text"]["output"]["price"].is_number() {
                json!([{
                    "input": input["price"].as_f64().unwrap_or_default(),
                    "output": model["cost"]["text"]["output"]["price"].as_f64().unwrap_or_default(),
                    "cache": {"read": cache["read"].as_f64().unwrap_or_default(), "write": write.as_f64().unwrap_or_default()}
                }])
            } else {
                json!([])
            };
            let model = json!({
                "id":name, "name":model["name"], "family":model["family"], "status": model["status"],
                "releaseDate":model["release_date"], "limit":model["limit"], "cost":cost,
                "capabilities":{
                    "tools":caps["tools"]["supported"], "temperature":caps["temperature"],
                    "input":model["modalities"]["input"], "output":model["modalities"]["output"],
                    "reasoning":{"effort":caps["reasoning"]["effort"]},
                },
                "baseURL":base, "protocol":protocol,
            });
            serde_json::to_writer(&mut rows, &model).unwrap();
            rows.write_all(b"\n").unwrap();
            count += 1;
        }
        rows.finish().unwrap();
        if count != 0 {
            index[id] = json!({
                "name":provider["name"], "env":provider["env"],
                "start":start, "end":data.len()
            });
        }
    }
    fs::write(out.join("models.zlib"), data).unwrap();
    fs::write(out.join("providers.json"), serde_json::to_vec(&index).unwrap()).unwrap();
}
