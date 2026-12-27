//! Aggregate one persisted session at a time, without retaining conversation text.
use super::*;
use opencode_util::time::{Date, UTC, Zone};
use std::collections::BTreeMap;

#[derive(Default)]
struct Usage {
    steps: u64,
    cost: f64,
    counts: [u64; 6],
}

impl Usage {
    fn add(&mut self, message: &Value) {
        self.steps += 1;
        self.cost += message["cost"].as_f64().unwrap_or_default();
        let t = &message["tokens"];
        let fields = [
            &t["input"],
            &t["output"],
            &t["reasoning"],
            &t["cache"]["read"],
            &t["cache"]["write"],
            &message["metadata"][UNCLASSIFIED],
        ];
        for (count, field) in self.counts.iter_mut().zip(fields) {
            *count = count.saturating_add(field.as_u64().unwrap_or_default());
        }
    }

    fn tokens(&self) -> Value {
        let [input, output, reasoning, read, write, unclassified] = self.counts;
        let mut counts =
            json!({"input":input,"output":output,"reasoning":reasoning,"cache":{"read":read,"write":write}});
        if unclassified > 0 {
            counts["unclassified"] = json!(unclassified);
        }
        counts
    }
}

#[derive(Default, Serialize)]
struct Calls {
    calls: u64,
    succeeded: u64,
    failed: u64,
    unfinished: u64,
    #[serde(skip)]
    durations: Vec<f64>,
}

impl Calls {
    fn count(&mut self, part: &Value) {
        self.calls += 1;
        match part["state"]["status"].as_str() {
            Some("completed") => self.succeeded += 1,
            Some("error") => self.failed += 1,
            _ => self.unfinished += 1,
        }
    }

    fn detail(mut self, name: String) -> Value {
        let mut row = json!(self);
        row["name"] = json!(name);
        if !self.durations.is_empty() {
            self.durations.sort_by(f64::total_cmp);
            let n = self.durations.len();
            row["durationP50"] = json!((self.durations[(n - 1) / 2] + self.durations[n / 2]) / 2.);
        }
        row
    }
}

pub(super) fn stats(sessions: &Sessions, q: &Query) -> Result<Value> {
    let timestamp =
        |name: &str| q.get(name).map(|v| v.parse::<i64>().map_err(|_| format!("Invalid stats {name}"))).transpose();
    let to = timestamp("to")?.unwrap_or_else(opencode_util::time::now_ms);
    let from = timestamp("from")?;
    if from.is_some_and(|v| v >= to) {
        return Err("Stats range must end after it starts".into());
    }
    let project = q.get("project").filter(|v| !v.is_empty());
    let mode = q.get("tools").map_or("summary", String::as_str);
    if !matches!(mode, "none" | "summary" | "detail") {
        return Err("Invalid tools mode".into());
    }
    let zone = timezone(q.get("timezone").map_or("UTC", String::as_str))?;
    let mut earliest = to;
    let (mut roots, mut children, mut prompts) = (0u64, 0u64, 0u64);
    let mut days = BTreeMap::<Date, u64>::new();
    let mut total = Usage::default();
    let mut models = BTreeMap::<(String, String, String), Usage>::new();
    let mut calls = Calls::default();
    let mut detail = BTreeMap::<String, Calls>::new();
    for entry in fs::read_dir(&sessions.dir).map_err(|e| e.to_string())?.flatten() {
        let filename = entry.file_name();
        let Some(sid) = filename.to_str().and_then(|s| s.strip_suffix(".json")) else { continue };
        let Ok(s) = sessions.read(sid) else { continue };
        if project.is_some_and(|p| s.info["projectID"] != p.as_str()) {
            continue;
        }
        let child = !s.info["parentID"].is_null();
        let fork = !s.info["fork"].is_null();
        let created = s.info["time"]["created"].as_i64().unwrap_or_default();
        let mut counted = false;
        for message in &s.messages {
            let Some(time) = message["time"]["created"].as_i64() else { continue };
            if time >= to || from.is_some_and(|f| time < f) || (fork && time < created) {
                continue;
            }
            if !matches!(message["type"].as_str(), Some("user" | "assistant")) {
                continue;
            }
            counted = true;
            earliest = earliest.min(time);
            if message["type"] == "user" {
                if !child {
                    prompts += 1;
                }
                continue;
            }
            total.add(message);
            let day = zone(time).at(time).ok_or("Invalid activity timestamp")?.date;
            *days.entry(day).or_default() += 1;
            let model = &message["model"];
            if let (Some(provider), Some(id)) = (model["providerID"].as_str(), model["id"].as_str())
                && !provider.is_empty()
                && !id.is_empty()
            {
                let variant = model["variant"].as_str().unwrap_or_default();
                models.entry((provider.into(), id.into(), variant.into())).or_default().add(message);
            }
            if mode == "none" {
                continue;
            }
            for part in message["content"].as_array().into_iter().flatten().filter(|p| p["type"] == "tool") {
                calls.count(part);
                if mode != "detail" {
                    continue;
                }
                let Some(name) = part["name"].as_str().filter(|s| !s.is_empty()) else { continue };
                let tool = detail.entry(name.to_owned()).or_default();
                tool.count(part);
                let t = &part["time"];
                if let (Some(start), Some(end)) =
                    (t["ran"].as_f64().or_else(|| t["created"].as_f64()), t["completed"].as_f64())
                {
                    tool.durations.push(end - start);
                }
            }
        }
        if counted {
            if child { children += 1 } else { roots += 1 }
        }
    }
    let mut models: Vec<_> = models.into_iter().collect();
    models.sort_by_key(|(_, v)| std::cmp::Reverse(v.counts.iter().copied().map(u128::from).sum::<u128>()));
    let models: Vec<_> = models
        .into_iter()
        .map(|((provider, id, variant), u)| {
            let mut model = json!({"providerID":provider,"id":id});
            if !variant.is_empty() {
                model["variant"] = json!(variant)
            }
            json!({"model":model,"steps":u.steps,"tokens":u.tokens(),"cost":u.cost})
        })
        .collect();
    let mut tools = json!({"mode":mode});
    if mode != "none" {
        tools["totals"] = json!(calls);
    }
    if mode == "detail" {
        let mut rows: Vec<_> = detail.into_iter().collect();
        rows.sort_by_key(|(_, c)| std::cmp::Reverse(c.calls));
        tools["usage"] = rows.into_iter().map(|(name, c)| c.detail(name)).collect();
    }
    let (mut last, mut current, mut streak) = (None, 0u64, 0u64);
    let activity: Vec<_> = days
        .into_iter()
        .map(|(day, steps)| {
            current = if last == Some(day.days() - 1) { current + 1 } else { 1 };
            last = Some(day.days());
            streak = streak.max(current);
            json!({"date":day.to_string(),"steps":steps})
        })
        .collect();
    data(json!({"range":{"from":from.unwrap_or(earliest),"to":to},"sessions":roots,"subagents":children,
        "prompts":prompts,"steps":total.steps,"tokens":total.tokens(),"cost":total.cost,"tools":tools,
        "activeDays":activity.len(),"streak":streak,"activity":activity,"models":models}))
}

// The CLI resolves the local IANA zone from TZ or /etc/localtime, falling
// back to UTC. Do not mutate process-wide TZ while other requests run.
fn timezone(name: &str) -> Result<Box<dyn Fn(i64) -> Zone>> {
    if matches!(name, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Zulu") {
        return Ok(Box::new(|_| UTC));
    }
    let local = std::env::var("TZ").ok().map(|s| s.trim_start_matches(':').to_owned()).or_else(|| {
        fs::read_link("/etc/localtime").ok()?.to_str()?.split_once("zoneinfo/").map(|(_, name)| name.to_owned())
    });
    if !name.is_empty() && local.as_deref() == Some(name) {
        return Ok(Box::new(|_| Zone::Local));
    }
    if name.len() <= 128
        && name
            .split('/')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+')))
        && let Ok(raw) = fs::read(Path::new("/usr/share/zoneinfo").join(name))
        && let Some(changes) = transitions(&raw)
    {
        return Ok(Box::new(move |ms| {
            let end = changes.partition_point(|(at, _)| *at <= ms.div_euclid(1000));
            Zone::Fixed(changes[end.saturating_sub(1)].1)
        }));
    }
    Err(format!("Invalid time zone: {name}"))
}

// A remote client can request a different IANA zone. Read the system TZif
// transition table, preferring its 64-bit block for dates after 2038.
fn transitions(bytes: &[u8]) -> Option<Vec<(i64, i32)>> {
    fn count(b: &[u8], off: usize) -> Option<usize> {
        let n = u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?) as usize;
        (n <= 65536).then_some(n)
    }
    if !bytes.starts_with(b"TZif") {
        return None;
    }
    let (block, width) = if bytes.get(4) == Some(&0) {
        (bytes, 4)
    } else {
        let size = 44
            + count(bytes, 20)?
            + count(bytes, 24)?
            + count(bytes, 28)? * 8
            + count(bytes, 32)? * 5
            + count(bytes, 36)? * 6
            + count(bytes, 40)?;
        (bytes.get(size..)?, 8)
    };
    if !block.starts_with(b"TZif") {
        return None;
    }
    let n = count(block, 32)?;
    let times = block.get(44..44 + n * width)?;
    let indices = block.get(44 + n * width..44 + n * (width + 1))?;
    let offsets = block.get(44 + n * (width + 1)..)?.get(..count(block, 36)? * 6)?;
    let offset = |index: u8| -> Option<i32> {
        let i = usize::from(index) * 6;
        Some(i32::from_be_bytes(offsets.get(i..i + 4)?.try_into().ok()?))
    };
    let mut rows = vec![(i64::MIN, offset(0)?)];
    for (stamp, index) in times.chunks_exact(width).zip(indices) {
        let time = if width == 8 {
            i64::from_be_bytes(stamp.try_into().ok()?)
        } else {
            i64::from(i32::from_be_bytes(stamp.try_into().ok()?))
        };
        rows.push((time, offset(*index)?));
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requested_zone_handles_daylight_saving_without_process_state_changes() {
        assert!(timezone("../etc/passwd").is_err());
        if Path::new("/usr/share/zoneinfo/America/New_York").is_file() {
            let zone = timezone("America/New_York").unwrap();
            assert_eq!(zone(0).offset(0), -18000);
            let july = 1_751_328_000_000;
            assert_eq!(zone(july).offset(july), -14400);
        }
    }

    #[test]
    fn counts_by_day_model_and_tool() {
        let dir = opencode_util::temp::tempdir().unwrap();
        let sessions = Sessions::new(dir.path().to_owned());
        let mut q = Query::from([("to".into(), "172800000".into()), ("tools".into(), "detail".into())]);
        assert_eq!(stats(&sessions, &q).unwrap()["data"]["range"]["from"], 172800000);
        let session = Session {
            info: json!({"id":"ses_stats","projectID":"test","location":{"directory":dir.path()}}),
            messages: vec![
                json!({"type":"user","time":{"created":1}}),
                json!({"type":"assistant","time":{"created":2},"model":{"providerID":"a","id":"m"},"tokens":tokens(4,5),
                "content":[{"type":"tool","name":"read","state":{"status":"completed"},"time":{"ran":3,"completed":9}},
                           {"type":"tool","name":"read","state":{"status":"error"},"time":{"created":3,"completed":7}}]}),
                json!({"type":"assistant","time":{"created":86400000},"tokens":tokens(1,2)}),
                json!({"type":"user","time":{"created":172800000}}),
            ],
            ..Default::default()
        };
        fs::write(dir.path().join("ses_stats.json"), serde_json::to_vec(&session).unwrap()).unwrap();
        let out = stats(&sessions, &q).unwrap();
        let v = &out["data"];
        assert_eq!(v["range"]["from"], 1);
        assert_eq!(v["prompts"], 1);
        assert_eq!(v["streak"], 2);
        assert_eq!(v["models"][0]["tokens"], tokens(4, 5));
        assert_eq!(v["tokens"], tokens(5, 7));
        assert_eq!(v["tools"]["usage"][0]["durationP50"], 5.0);
        assert_eq!(v["tools"]["totals"]["failed"], 1);
        q.insert("project".into(), "other".into());
        assert_eq!(stats(&sessions, &q).unwrap()["data"]["sessions"], 0);
        q.insert("from".into(), "172800000".into());
        assert!(stats(&sessions, &q).is_err());
    }
}
