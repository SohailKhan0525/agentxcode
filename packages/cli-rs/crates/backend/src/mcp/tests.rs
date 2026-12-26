use super::*;

#[test]
fn stdio_execution_requires_opt_in_and_an_absolute_path() {
    let exe = if cfg!(windows) { r"C:\tools\mcp.exe" } else { "/opt/bin/mcp" };
    let mut config = json!({"type":"local","command":[exe,"{env:NOT_EXPANDED}"]});
    assert!(parse("notes", &config, false).unwrap().is_none());
    let server = parse("notes", &config, true).unwrap().unwrap();
    assert_eq!(server.command[1], "{env:NOT_EXPANDED}");
    assert!(server.environment.is_empty());
    config["enabled"] = json!(false);
    assert!(parse("notes", &config, true).unwrap().is_none());
    config["enabled"] = json!(true);
    assert!(parse("notes", &config, false).unwrap().is_some());
    assert!(parse("bad__name", &config, false).is_err());
    config["environment"] = json!({"BAD=NAME":"private-value"});
    assert!(!parse("notes", &config, false).err().unwrap().contains("private-value"));
    config["environment"] = json!({});
    config["command"] = json!(["node", "index.js"]);
    assert!(parse("notes", &config, false).is_err());
    config["type"] = json!("remote");
    config["command"] = json!([exe]);
    assert!(parse("notes", &config, false).is_err());
}

#[test]
fn invalid_schemas_and_arguments_are_rejected_without_panics() {
    let mut bad = json!({"name":"ok","inputSchema":{"type":"object","required":[true]}});
    assert!(definition("safe", &mut bad).is_none());
    let mut bad = json!({"name":"bad name","inputSchema":{"type":"object"}});
    assert!(definition("safe", &mut bad).is_none());
    let mut tool = json!({"name":"echo","inputSchema":{"type":"object","properties":{
        "text":{"type":"string"},"count":{"type":"integer","enum":[0,1]}
    },"required":["text"]}});
    let def = definition("local", &mut tool).unwrap();
    assert_eq!(def["name"], "mcp__local__echo");
    validate(&def, &json!({"text":"ok","count":0})).unwrap();
    for bad in [
        json!({}),
        json!({"text":false}),
        json!({"text":"ok","command":"extra"}),
        json!({"text":"ok","count":2}),
        json!({"text":"too long".repeat(2048)}),
    ] {
        assert!(validate(&def, &bad).is_err());
    }
}

#[tokio::test]
async fn workers_and_plan_have_no_mcp_tools() {
    let dir = opencode_util::temp::tempdir().unwrap();
    for agent in ["plan", "worker"] {
        let mut defs = Vec::new();
        let mut tools = Tools::discover(dir.path(), agent, &mut defs).await;
        assert!(defs.is_empty());
        assert!(tools.execute("mcp__server__tool", &json!({})).await.is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_negotiates_pages_and_only_calls_a_tool_when_dispatched() {
    let dir = opencode_util::temp::tempdir().unwrap();
    // Shell builtins only. Mimic a local server without installing a runtime.
    let script = r#"
set -eu
test -z "${HOME:-}" && test -z "${OPENAI_API_KEY:-}" && test "$PUBLIC_VALUE" = "sentinel" || exit 9
next() { IFS= read -r msg; printf '%s\n' "$msg" >> requests; }
next
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
next
next
printf '%s\n' '{"jsonrpc":"2.0","method":"ping","id":"abc"}'
next
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[],"nextCursor":"next"}}'
next
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object","properties":{"value":{"type":"integer"}}}}]}}'
next
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"response!"}]}}'
"#;
    let config = json!({"type":"local","command":["/bin/sh","-c",script],"enabled":true,"environment":{"PUBLIC_VALUE":"sentinel"}});
    let server = parse("test", &config, false).unwrap().unwrap();
    let (connection, mut definitions) = stdio::Connection::discover(&server, dir.path()).await.unwrap();
    let def = definitions.pop().unwrap();
    let name = "mcp__test__echo";
    assert_eq!(def["name"], name);
    let mut tools = Tools::default();
    tools.offered.insert(name.into());
    tools.connections.insert("test".into(), connection);
    let input = json!({"value":42});
    validate(&def, &input).unwrap();
    assert!(tools.execute("mcp__test__unknown", &input).await.is_err());
    let log = || {
        std::fs::read_to_string(dir.path().join("requests"))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .collect::<Vec<_>>()
    };
    let messages = log();
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[0]["method"], "initialize");
    assert_eq!(messages[1]["method"], "notifications/initialized");
    assert_eq!(messages[2]["method"], "tools/list");
    assert_eq!(messages[3]["id"], "abc");
    assert_eq!(messages[4]["params"]["cursor"], "next");
    assert_eq!(tools.execute(name, &input).await.unwrap(), "response!");
    let messages = log();
    assert_eq!(messages[5]["method"], "tools/call");
    assert_eq!(messages[5]["params"], json!({"name":"echo","arguments":{"value":42}}));
}

#[cfg(unix)]
#[tokio::test]
async fn server_errors_do_not_reveal_response_bodies_or_stderr() {
    let dir = opencode_util::temp::tempdir().unwrap();
    let script = r#"
read msg
echo private-stderr >&2
echo '{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"private-message"}}'
"#;
    let config = json!({"type":"local","command":["/bin/sh","-c",script],"enabled":true});
    let server = parse("test", &config, false).unwrap().unwrap();
    let err = stdio::Connection::discover(&server, dir.path()).await.err().unwrap();
    assert!(!err.contains("private"));
}
