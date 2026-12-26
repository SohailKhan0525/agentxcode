//! Newline-delimited MCP JSON-RPC. Use a fresh process for each discovery
//! or Build turn, and keep its tools and calls on that same connection.

use super::{Result, Server};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

const PROTOCOL: &str = "2025-11-25";
const INVALID: &str = "Invalid response from local MCP server.";
const CLOSED: &str = "Local MCP server closed the connection.";
const LIMIT: usize = 512 * 1024;
static SLOTS: std::sync::LazyLock<std::sync::Arc<Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(Semaphore::new(12)));

pub(super) struct Connection {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _child: Child,
    _slot: OwnedSemaphorePermit,
    id: u64,
}

impl Connection {
    fn spawn(server: &Server, cwd: &Path) -> Result<Self> {
        let slot = SLOTS.clone().try_acquire_owned().map_err(|_| "Too many active MCP processes.")?;
        let mut cmd = Command::new(&server.command[0]);
        cmd.args(&server.command[1..])
            .current_dir(cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // Never copy PATH, provider credentials or runtime preload variables
        // from the terminal. The executable itself is always an absolute path.
        #[cfg(windows)]
        if let Some(system) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", system);
        }
        let mut child = cmd.envs(&server.environment).spawn().map_err(|_| "Cannot start local MCP executable.")?;
        Ok(Self {
            input: child.stdin.take().ok_or(CLOSED)?,
            output: BufReader::new(child.stdout.take().ok_or(CLOSED)?),
            _child: child,
            _slot: slot,
            id: 0,
        })
    }

    async fn write(&mut self, msg: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&msg).map_err(|_| INVALID)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await.map_err(|_| CLOSED)?;
        self.input.flush().await.map_err(|_| CLOSED.into())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.write(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})).await?;
        let mut budget = LIMIT;
        for _ in 0..32 {
            let mut bytes = Vec::new();
            let size =
                (&mut self.output).take(budget as u64).read_until(b'\n', &mut bytes).await.map_err(|_| CLOSED)?;
            if size == 0 || bytes.last() != Some(&b'\n') {
                return Err("Incomplete or oversized MCP response.".into());
            }
            budget -= size;
            let mut msg: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
            if msg["jsonrpc"] != "2.0" {
                return Err(INVALID.into());
            }
            if let Some(method) = msg["method"].as_str() {
                if let Some(id) = msg.get("id") {
                    // No sampling, resource roots or user interaction are
                    // offered by this client. Never forward these to a model.
                    let answer = if method == "ping" {
                        json!({"jsonrpc":"2.0","id":id,"result":{}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                    };
                    self.write(answer).await?;
                }
                continue;
            }
            if msg["id"] != self.id || msg.get("error").is_some() || !msg["result"].is_object() {
                return Err(INVALID.into());
            }
            return Ok(msg["result"].take());
        }
        Err("Too many MCP notifications.".into())
    }

    pub(super) async fn discover(server: &Server, cwd: &Path) -> Result<(Self, Vec<Value>)> {
        timeout(Duration::from_secs(6), async {
            let mut client = Self::spawn(server, cwd)?;
            let reply = client
                .request(
                    "initialize",
                    json!({
                        "protocolVersion":PROTOCOL,"capabilities":{},
                        "clientInfo":{"name":"agentxcode","title":"AGENTX CODE","version":env!("CARGO_PKG_VERSION")}
                    }),
                )
                .await?;
            if !matches!(reply["protocolVersion"].as_str(), Some(PROTOCOL | "2025-06-18" | "2025-03-26" | "2024-11-05"))
                || !reply["capabilities"]["tools"].is_object()
            {
                return Err("This MCP server did not negotiate tool support.".into());
            }
            client.write(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await?;
            let mut params = json!({});
            let mut definitions = vec![];
            for _ in 0..8 {
                let mut page = client.request("tools/list", params).await?;
                for tool in page["tools"].as_array_mut().ok_or(INVALID)? {
                    if let Some(def) = super::definition(&server.name, tool) {
                        definitions.push(def);
                    }
                    if definitions.len() >= 32 {
                        break;
                    }
                }
                if definitions.len() >= 32 || page["nextCursor"].is_null() {
                    break;
                }
                params = json!({"cursor":page["nextCursor"].as_str().ok_or(INVALID)?});
            }
            Ok((client, definitions))
        })
        .await
        .map_err(|_| "Local MCP discovery timed out.")?
    }

    pub(super) async fn execute(&mut self, name: &str, args: &Value) -> Result<String> {
        let result =
            timeout(Duration::from_secs(30), self.request("tools/call", json!({"name":name,"arguments":args})))
                .await
                .map_err(|_| "MCP tool timed out. Check its state before retrying.")??;
        if result["isError"].as_bool() == Some(true) {
            return Err("The local MCP server reported a tool failure.".into());
        }
        let mut output = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if output.is_empty() && result["structuredContent"].is_object() {
            output = result["structuredContent"].to_string();
        }
        if output.is_empty() {
            return Err("MCP returned no text or structured output.".into());
        }
        if output.len() > 48 * 1024 {
            output.truncate(output.floor_char_boundary(48 * 1024));
            output.push_str("\n[MCP output truncated]");
        }
        Ok(output)
    }
}
