//! Text-only perspectives. No session, project path, tool approval or other
//! worker's response is ever passed into a model request.
use super::{Endpoint, Event, Result, Value, inference, json, mpsc};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::time::Duration;
use tokio::sync::Semaphore;

const ROLES: [(&str, &str); 3] = [
    ("Plan", "Propose a practical implementation plan with explicit assumptions."),
    ("Review", "Independently identify the most important risks and concrete mitigations."),
    ("Tests", "Propose focused tests, including edge cases and expected outcomes."),
];
static SLOTS: Semaphore = Semaphore::const_new(ROLES.len());
const CANCELLED: &str = "Worker request cancelled.";
const MAX_ANSWER: usize = 64 * 1024;

pub(super) async fn run(
    endpoint: Endpoint,
    command: String,
    prompt: String,
    events: mpsc::Sender<Event>,
) -> Result<()> {
    report(&command, &prompt, events, |history, tx| {
        inference::run(endpoint.clone(), history, Default::default(), "worker".into(), tx)
    })
    .await
}

async fn report<F: Future<Output = Result<()>>>(
    command: &str,
    prompt: &str,
    events: mpsc::Sender<Event>,
    infer: impl Fn(Vec<Value>, mpsc::Sender<Event>) -> F,
) -> Result<()> {
    let count = match command {
        "subagent" => 2,
        "swarm" => 3,
        _ => return Err("Unknown worker command.".into()),
    };
    let header = format!("**/{command}** · {count} independent model requests. Each may be billed separately.");
    events.send(Event::Text(header)).await.map_err(|_| CANCELLED)?;

    // Poll requests inside this task. Interrupting the session drops every
    // pending HTTP stream, channel and permit, including requests waiting for a slot.
    let mut pending = FuturesUnordered::new();
    for &(name, instruction) in &ROLES[..count] {
        let infer = &infer;
        let events = &events;
        pending.push(async move {
            let _slot = SLOTS.acquire().await.expect("worker semaphore remains open");
            let system = format!(
                "{instruction} Work only from the submitted text. You have no tools, project access, or other context. \
                 Never delegate tasks or claim to have run commands. Keep the answer concise."
            );
            let history = vec![json!({"role":"system","content":system}), json!({"role":"user","content":prompt})];
            let (tx, rx) = mpsc::channel(8);
            let request = async {
                let (status, answer) = tokio::join!(infer(history, tx), collect(rx, events));
                status?;
                answer
            };
            let result = tokio::time::timeout(Duration::from_secs(120), request)
                .await
                .unwrap_or_else(|_| Err("Worker timed out.".into()));
            (name, result)
        });
    }

    let mut completed = 0;
    let mut successes = 0;
    loop {
        let next = tokio::select! {
            biased;
            _ = events.closed() => return Err(CANCELLED.into()),
            next = pending.next() => next,
        };
        let Some((name, result)) = next else { break };
        completed += 1;
        let answer = match result {
            Ok(answer) => {
                successes += 1;
                answer
            }
            Err(message) => format!("Request failed. {message}"),
        };
        let section = format!("\n\n### {name} ({completed}/{count})\n\n{answer}");
        events.send(Event::Text(section)).await.map_err(|_| CANCELLED)?;
    }
    if successes == 0 {
        return Err("All worker requests failed. Check the provider and selected model.".into());
    }
    Ok(())
}

async fn collect(mut rx: mpsc::Receiver<Event>, events: &mpsc::Sender<Event>) -> Result<String> {
    let mut answer = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            Event::Text(text) => {
                if answer.len() + text.len() > MAX_ANSWER {
                    return Err("Answer exceeded 64 KiB.".into());
                }
                answer.push_str(&text);
            }
            usage @ (Event::Usage(_) | Event::AccessChanged) => events.send(usage).await.map_err(|_| CANCELLED)?,
            Event::Reasoning(_) => {}
            // Never forward a permission request to the session. Dropping
            // the sender also denies the tool if an adapter requests one.
            Event::ToolRequest { .. } | Event::ToolResult { .. } => {
                return Err("Tools are disabled for workers.".into());
            }
        }
    }
    answer.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    if answer.trim().is_empty() {
        return Err("Worker returned no text.".into());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use tokio::sync::{Barrier, oneshot};

    #[tokio::test]
    async fn swarm_runs_three_independent_requests_and_accounts_for_all_usage() {
        let (events, mut rx) = mpsc::channel(16);
        let barrier = Barrier::new(3);
        let prompt = "Plan a reliable import.";
        let run = report("swarm", prompt, events, |history, tx| {
            let barrier = &barrier;
            async move {
                assert_eq!(history.len(), 2);
                assert_eq!(history[1], json!({"role":"user","content":prompt}));
                assert_eq!(history[0]["role"], "system");
                let role = history[0]["content"].as_str().unwrap();
                barrier.wait().await;
                tx.send(Event::Reasoning("private".into())).await.unwrap();
                tx.send(Event::Usage(inference::Usage { input: 8, output: 4, total: 12, ..Default::default() }))
                    .await
                    .unwrap();
                let text = if role.contains("implementation") {
                    "Stage changes"
                } else if role.contains("mitigations") {
                    "Check for duplicates"
                } else {
                    "Test rollbacks"
                };
                tx.send(Event::Text(text.into())).await.unwrap();
                Ok(())
            }
        });
        tokio::time::timeout(Duration::from_secs(5), run).await.unwrap().unwrap();
        let mut usage = (0, 0);
        let mut report = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                Event::Usage(inference::Usage { input, output, .. }) => {
                    usage.0 += input;
                    usage.1 += output;
                }
                Event::Text(t) => report.push_str(&t),
                _ => panic!("Unexpected worker event"),
            }
        }
        assert_eq!(usage, (24, 12));
        assert!(report.starts_with("**/swarm** · 3 independent model requests"));
        for expected in ["Stage changes", "Check for duplicates", "Test rollbacks", "(3/3)"] {
            assert!(report.contains(expected));
        }
    }

    #[tokio::test]
    async fn subagent_denies_tools_and_keeps_the_other_answer() {
        let (events, mut rx) = mpsc::channel(8);
        let started = Cell::new(0);
        report("subagent", "review", events, |_, tx| {
            let first = started.get() == 0;
            started.set(started.get() + 1);
            async move {
                if first {
                    let (approval, decision) = oneshot::channel();
                    let tool = Event::ToolRequest {
                        id: "test".into(),
                        name: "shell".into(),
                        input: json!({"command":"unexpected"}),
                        approval,
                    };
                    tx.send(tool).await.unwrap();
                    assert!(decision.await.is_err());
                } else {
                    tx.send(Event::Text("other answer".into())).await.unwrap();
                }
                Ok(())
            }
        })
        .await
        .unwrap();
        assert_eq!(started.get(), 2);
        let mut summary = String::new();
        while let Some(event) = rx.recv().await {
            let Event::Text(section) = event else { panic!("Worker forwarded a tool") };
            summary.push_str(&section);
        }
        assert!(summary.contains("other answer") && summary.contains("Tools are disabled"));
        assert!(!summary.contains("unexpected"));
    }

    #[tokio::test]
    async fn closed_session_does_not_start_requests() {
        let (events, rx) = mpsc::channel(2);
        drop(rx);
        let result = report("swarm", "test", events, |_, _| async { panic!("Unexpected inference") }).await;
        assert_eq!(result.unwrap_err(), CANCELLED);
    }

    #[tokio::test]
    async fn dropping_the_session_cancels_in_flight_workers() {
        let (events, rx) = mpsc::channel(2);
        let (started, mut requests) = mpsc::channel(3);
        let run = report("swarm", "test", events, move |_, tx| {
            let started = started.clone();
            async move {
                started.send(tx).await.unwrap();
                std::future::pending().await
            }
        });
        let cancel = async move {
            let request = requests.recv().await.unwrap();
            drop(rx);
            request.closed().await;
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, cancel) }).await.unwrap();
        assert_eq!(result.unwrap_err(), CANCELLED);
    }

    #[tokio::test]
    async fn empty_and_oversized_outputs_fail() {
        let (events, _rx) = mpsc::channel(8);
        let result = report("subagent", "test", events, |history, tx| async move {
            if history[0]["content"].as_str().unwrap().contains("implementation") {
                tx.send(Event::Text("x".repeat(MAX_ANSWER + 1))).await.unwrap();
            }
            Ok(())
        })
        .await;
        assert!(result.unwrap_err().contains("All worker requests failed"));
    }
}
