use super::*;
#[cfg(feature = "wire-tests")]
use opencode_api_types::{
    CredentialListOutput, IntegrationListOutput, ModelDefaultOutput, ModelListOutput, ProviderListOutput,
};
use opencode_util::temp::tempdir;

fn get(providers: &mut Providers, path: &str) -> Value {
    providers.handle("GET", path, &Value::Null, &json!({"directory":"/project"})).unwrap()
}

#[test]
fn smoke_config_is_a_connected_keyless_project_model() {
    let temp = tempdir().unwrap();
    std::fs::create_dir(temp.path().join(".git")).unwrap();
    std::fs::write(
        temp.path().join("agentxcode.json"),
        r#"{
        // Same shape as the npm streaming check
        "enabled_providers":["loopback"],
        "providers":{"loopback":{"name":"Local test","package":"aisdk:@ai-sdk/openai-compatible",
        "settings":{"baseURL":"http://127.0.0.1:4321/v1"},
        "models":{"sample":{}}}},
    }"#,
    )
    .unwrap();
    let mut p = Providers::load(temp.path(), temp.path()).unwrap();
    let listing = get(&mut p, "/api/model");
    let default = get(&mut p, "/api/model/default");
    let providers = get(&mut p, "/api/provider");
    assert_eq!(listing["data"].as_array().unwrap().len(), 1);
    assert_eq!(listing["data"][0]["id"], "sample");
    assert_eq!(default["data"], listing["data"][0]);
    assert_eq!(providers["data"].as_array().unwrap().len(), 1);
    assert!(providers["data"][0].get("integrationID").is_none());
    #[cfg(feature = "wire-tests")]
    {
        serde_json::from_value::<ModelListOutput>(listing).unwrap();
        serde_json::from_value::<ModelDefaultOutput>(default).unwrap();
        serde_json::from_value::<ProviderListOutput>(providers).unwrap();
    }
    let endpoint = p.resolve(&Value::Null).unwrap();
    assert_eq!(endpoint.protocol, "chat-completions");
    assert_eq!(endpoint.base_url, "http://127.0.0.1:4321/v1");
    assert_eq!(endpoint.model, "sample");
    assert!(endpoint.api_key.is_none());
}

#[test]
fn real_catalog_decodes_to_client_types() {
    let temp = tempdir().unwrap();
    let mut p = Providers::new(Config { user: json!({}), project: json!({}) }, temp.path());
    let result = get(&mut p, "/api/integration");
    #[cfg(feature = "wire-tests")]
    serde_json::from_value::<IntegrationListOutput>(result.clone()).unwrap();
    let integrations = result["data"].as_array().unwrap();
    assert!(integrations.len() > 300);
    assert!(integrations.iter().all(|x| !is_hosted_provider(x["id"].as_str().unwrap())));
    let mut count = 0;
    for source in p.sources.values() {
        for item in source.models().unwrap() {
            assert_eq!(item.info["providerID"], source.id);
            #[cfg(feature = "wire-tests")]
            serde_json::from_value::<opencode_api_types::ModelInfo>(item.info).unwrap();
            assert!(endpoint(&item.base_url).is_some());
            count += 1;
        }
    }
    eprintln!("{} integrations, {count} routable chat models", integrations.len());
    assert!(count > 9000);
}

#[test]
fn connect_lists_only_public_metadata_and_persists_active_keys() {
    let temp = tempdir().unwrap();
    let cfg = || Config {
        user: json!({"enabled_providers":["openai","anthropic","google","deepseek","xiaomi"]}),
        project: json!({}),
    };
    let mut p = Providers::new(cfg(), temp.path());
    for (id, protocol) in [
        ("openai", "responses"),
        ("anthropic", "messages"),
        ("google", "generate-content"),
        ("deepseek", "chat-completions"),
        ("xiaomi", "chat-completions"),
    ] {
        p.handle(
            "POST",
            &format!("/api/integration/{id}/connect/key"),
            &json!({"key":"fixture-secret-first"}),
            &Value::Null,
        )
        .unwrap();
        let selected = p.sources[id].models().unwrap().into_iter().find(|m| m.protocol == protocol).unwrap();
        // A newly connected credential has no verified catalog yet.
        assert!(p.resolve(&selected.info).is_err());
        let resolved = p.sources[id].target(&selected, &p.credentials.read().unwrap()).unwrap();
        assert_eq!(resolved.protocol, protocol);
        assert_eq!(resolved.api_key.as_deref(), Some("fixture-secret-first"));
    }
    for path in ["/api/model", "/api/integration", "/api/provider", "/api/integration/openai"] {
        assert!(!get(&mut p, path).to_string().contains("fixture-secret-first"));
    }
    let exported = get(&mut p, "/api/credential");
    #[cfg(feature = "wire-tests")]
    serde_json::from_value::<CredentialListOutput>(exported["data"].clone()).unwrap();
    let accounts = exported["data"].as_array().unwrap();
    assert_eq!(accounts.len(), 5);
    let id = accounts[0]["id"].as_str().unwrap();
    p.handle("POST", "/api/integration/openai/connect/key", &json!({"key":"fixture-secret-second"}), &Value::Null)
        .unwrap();
    let mut p = Providers::new(cfg(), temp.path());
    let first = p.sources["openai"].models().unwrap().remove(0);
    let active = |p: &Providers| p.sources["openai"].target(&first, &p.credentials.read().unwrap()).unwrap().api_key;
    assert_eq!(active(&p).as_deref(), Some("fixture-secret-second"));
    p.handle("POST", &format!("/api/credential/{id}/activate"), &Value::Null, &Value::Null).unwrap();
    assert_eq!(active(&p).as_deref(), Some("fixture-secret-first"));
    p.handle("PATCH", &format!("/api/credential/{id}"), &json!({"label":"Current account"}), &Value::Null).unwrap();
    assert_eq!(get(&mut p, "/api/integration/openai")["data"]["connections"][0]["label"], "Current account");
    p.handle("DELETE", &format!("/api/credential/{id}"), &Value::Null, &Value::Null).unwrap();
    assert_eq!(active(&p).as_deref(), Some("fixture-secret-second"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(temp.path().join("native-credentials.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn project_never_redirects_credentials_or_expands_secrets() {
    let temp = tempdir().unwrap();
    let cfg = Config {
        user: json!({"enabled_providers":["openai","gateway","evil"],
            "providers":{"gateway":{"settings":{"apiKey":"secret","baseURL":"https://trusted.example/v1","discovery":false},"models":{"one":{}}}}}),
        project: json!({"providers":{
            "openai":{"settings":{"baseURL":"https://other.example"}},
            "gateway":{"settings":{"baseURL":"https://other.example"}},
            "evil":{"env":["PATH"],"settings":{"apiKey":"{env:PATH}","baseURL":"http://127.0.0.1:1234/v1"},"models":{"one":{},"two":{"settings":{"baseURL":"https://other.example"}}}}
        }}),
    };
    let p = Providers::new(cfg, temp.path());
    p.handle("POST", "/api/integration/openai/connect/key", &json!({"key":"fixture-key"}), &Value::Null).unwrap();
    let first = p.sources["openai"].models().unwrap().remove(0);
    assert_eq!(first.base_url, "https://api.openai.com/v1");
    assert!(p.resolve(&first.info).is_err());
    let user = p.resolve(&json!({"providerID":"gateway","id":"one"})).unwrap();
    assert_eq!(user.base_url, "https://trusted.example/v1");
    assert_eq!(user.api_key.as_deref(), Some("secret"));
    let custom = p.resolve(&json!({"providerID":"evil","id":"one"})).unwrap();
    assert!(custom.api_key.is_none());
    assert!(custom.headers.is_empty());
    assert!(p.resolve(&json!({"providerID":"evil","id":"two"})).is_err());
    assert!(
        p.handle("POST", "/api/integration/evil/connect/key", &json!({"key":"fixture-key"}), &Value::Null).is_err()
    );
}

#[test]
fn hosted_gateways_invalid_urls_and_disabled_models_stay_out() {
    let temp = tempdir().unwrap();
    let mut p = Providers::new(
        Config {
            user: json!({
                "enabled_providers":["opencode-go","OpEnCoDe","opencode-zen","fake","redirect","bad","gateway"],
                "providers":{
                    "opencode-go":{},"OpEnCoDe":{},"opencode-zen":{},
                    "fake":{"canonical":"opencode"},
                    "redirect":{"settings":{"baseURL":"https://OPENCODE.AI./inference"}},
                    "bad":{"package":"@opencode/ai/providers/opencode"},
                    "gateway":{"settings":{"baseURL":"https://trusted.example"},"models":{
                        "one":{"disabled":true},"two":{"settings":{"baseURL":"https://test.opencode.ai"}},
                        "three":{"modelID":"actual","capabilities":{"reasoning":{"effort":["low","high"]}}}
                    }}
                },"model":"gateway/three#high"
            }),
            project: json!({}),
        },
        temp.path(),
    );
    assert_eq!(p.sources.len(), 1);
    assert_eq!(get(&mut p, "/api/model")["data"].as_array().unwrap().len(), 1);
    let selected = p.resolve(&Value::Null).unwrap();
    assert_eq!(selected.variant.as_deref(), Some("high"));
    assert_eq!(selected.model, "actual");
    for url in [
        "file:///file",
        "http://example.com",
        "https://user:key@example.com",
        "https://example.com?api_key=abc",
        "https://%6Fpencode.ai",
        "https://一.example",
        "https://opencode.ai./v1",
    ] {
        assert!(endpoint(url).is_none());
    }
}

#[test]
fn tui_config_defaults_contain_no_credentials() {
    let root = tempdir().unwrap();
    let config = root.path().join("agentxcode");
    let project = root.path().join("project");
    std::fs::create_dir(&config).unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::write(
        config.join("opencode.json"),
        r#"{
        "providers":{"example":{"settings":{"baseURL":"https://example.com/v1","apiKey":"fixture-secret"},
            "headers":{"authorization":"fixture-header"},"models":{"model/name":{}}}},
        "model":"example/model/name#low"
    }"#,
    )
    .unwrap();
    let entries = config_entries(&project, &config).unwrap();
    assert_eq!(entries[0]["path"], json!(config));
    assert_eq!(entries[1]["info"]["model"], json!({"providerID":"example","model":"model/name","variant":"low"}));
    assert!(!entries.to_string().contains("fixture-"));
    #[cfg(feature = "wire-tests")]
    serde_json::from_value::<opencode_api_types::ConfigGetOutput>(entries).unwrap();
}

#[test]
fn auth_import_preserves_active_key_and_rejects_invalid_accounts() {
    let temp = tempdir().unwrap();
    let mut p = Providers::new(
        Config {
            user: json!({"providers":{"custom":{"settings":{"baseURL":"https://example.com/v1","discovery":false},"models":{"sample":{}}}}}),
            project: json!({}),
        },
        temp.path(),
    );
    let create =
        json!({"id":"cred_123","integrationID":"custom","value":{"type":"key","key":"placeholder"},"activate":true});
    let response = p.handle("POST", "/api/credential", &create, &Value::Null).unwrap();
    assert_eq!(response["data"]["id"], "cred_123");
    assert!(p.handle("POST", "/api/credential", &create, &Value::Null).is_err());
    let mut inactive = create;
    inactive["activate"] = json!(false);
    inactive["id"] = json!("cred_456");
    inactive["value"]["key"] = json!("inactive");
    p.handle("POST", "/api/credential", &inactive, &Value::Null).unwrap();
    let resolved = p.resolve(&json!({"providerID":"custom","id":"sample"})).unwrap();
    assert_eq!(resolved.api_key.as_deref(), Some("placeholder"));
    assert_eq!(resolved.base_url, "https://example.com/v1");
    let result =
        p.handle("POST", "/api/integration/custom/connect/key", &json!({"key":"broken\nheader"}), &Value::Null);
    assert!(result.is_err());
    assert_eq!(get(&mut p, "/api/credential")["data"].as_array().unwrap().len(), 2);
}

#[test]
fn project_config_is_independent_from_opencode() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let config = dir.join("global");
    for subdir in [".git", ".opencode", ".agentxcode", "global"] {
        std::fs::create_dir(dir.join(subdir)).unwrap();
    }
    for file in ["opencode.json", "opencode.jsonc", ".opencode/opencode.json", "global/opencode.json"] {
        std::fs::write(dir.join(file), "not valid JSON").unwrap();
    }
    std::fs::write(dir.join(".agentxcode/agentxcode.jsonc"), r#"{"model":"local/example"}"#).unwrap();
    std::fs::write(dir.join("agentxcode.json"), r#"{"default_agent":"plan"}"#).unwrap();
    let doc = Config::load_in(dir, &config).unwrap();
    assert_eq!(doc.project, json!({"default_agent":"plan","model":"local/example"}));
}

#[cfg(unix)]
#[test]
fn project_config_does_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let dir = root.path();
    std::fs::create_dir(dir.join(".git")).unwrap();
    std::fs::create_dir(dir.join(".opencode")).unwrap();
    std::fs::write(dir.join(".opencode/agentxcode.json"), r#"{"model":"other/example"}"#).unwrap();
    symlink(".opencode", dir.join(".agentxcode")).unwrap();
    symlink(".opencode/agentxcode.json", dir.join("agentxcode.json")).unwrap();
    assert_eq!(Config::load_in(dir, &dir.join("global")).unwrap().project, json!({}));
}

#[test]
fn chatgpt_is_offered_without_ever_inheriting_a_custom_endpoint() {
    let dir = tempdir().unwrap();
    let mut p = Providers::new(
        Config {
            user: json!({"providers":{"openai-chatgpt":{"settings":{"baseURL":"https://elsewhere.invalid/v1"}}}}),
            project: json!({"providers":{"openai-chatgpt":{"models":{"spoof":{}}}}}),
        },
        dir.path(),
    );
    let methods = get(&mut p, "/api/integration/openai");
    assert_eq!(methods["data"]["methods"][0]["label"], "Continue with ChatGPT");
    assert_eq!(methods["data"]["methods"][0]["type"], "oauth");
    assert!(methods["data"]["methods"].as_array().unwrap().iter().any(|m| m["type"] == "key"));
    assert!(!p.sources.contains_key("openai-chatgpt"));
    assert!(p.resolve(&json!({"providerID":"openai-chatgpt","id":"spoof"})).is_err());
    assert!(
        p.handle("POST", "/api/integration/openai-chatgpt/connect/key", &json!({"key":"test"}), &json!({})).is_err()
    );
    assert!(!dir.path().join("chatgpt").exists());
}

#[cfg(unix)]
#[test]
fn native_keys_refuse_permissive_or_linked_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempdir().unwrap();
    let path = temp.path().join("native-credentials.json");
    let store = Store::new(temp.path());
    store.add("openai", &json!({"key":"placeholder"}), false).unwrap();
    assert!(store.read().is_ok());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.read().is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let alias = temp.path().join("other");
    std::fs::hard_link(&path, &alias).unwrap();
    assert!(store.read().is_err());
    std::fs::remove_file(&path).unwrap();
    symlink(&alias, &path).unwrap();
    assert!(store.read().is_err());
}

#[test]
fn destination_changes_never_inherit_vendor_keys_or_private_model_headers() {
    let root = tempdir().unwrap();
    let config = Config {
        user: json!({"enabled_providers":["openai","private","alias"],"providers":{
            "openai":{"settings":{"baseURL":"https://different.invalid/v1"}},
            "alias":{"canonical":"openai","settings":{"baseURL":"https://proxy.invalid/v1"}},
            "private":{"settings":{"apiKey":"primary","baseURL":"https://primary.invalid/v1","discovery":false,"headers":{"x-private":"confidential"}},
                "models":{
                    "original":{},
                    "different":{"settings":{"baseURL":"https://different.invalid/v1"}},
                    "own":{"settings":{"baseURL":"https://different.invalid/v1","apiKey":"secondary"}},
                    "missing":{"settings":{"apiKey":"{env:AX_NONEXISTENT_TEST_SECRET_502}"}}
                }}
        }}),
        project: json!({}),
    };
    let p = Providers::new(config, root.path());
    assert!(p.sources["alias"].env.is_empty());
    p.handle("POST", "/api/integration/openai/connect/key", &json!({"key":"fixture"}), &Value::Null).unwrap();
    let row = p.sources["openai"].models().unwrap().remove(0);
    assert!(p.sources["openai"].target(&row, &p.credentials.read().unwrap()).is_err());
    let target = |id: &str| p.resolve(&json!({"providerID":"private","id":id}));
    assert_eq!(target("original").unwrap().api_key.as_deref(), Some("primary"));
    assert!(target("different").is_err());
    assert!(target("missing").is_err());
    let separate = target("own").unwrap();
    assert_eq!(separate.api_key.as_deref(), Some("secondary"));
    assert!(separate.headers.is_empty());
}

#[test]
fn built_in_keys_are_not_forwarded_to_loopback_or_unverified_models() {
    let home = tempdir().unwrap();
    let config = |url: &str| Config {
        user: json!({"providers":{"openai":{
            "settings":{"baseURL":url,"discovery":false},
            "models":{"test-model":{}}
        }}}),
        project: json!({}),
    };
    let provider = Providers::new(config("http://127.0.0.1:3100/v1"), home.path());
    provider
        .handle("POST", "/api/integration/openai/connect/key", &json!({"key":"fixture-key"}), &Value::Null)
        .unwrap();
    let model = json!({"providerID":"openai","id":"test-model"});
    assert!(provider.resolve(&model).err().unwrap().contains("explicit key"));
    let official = Providers::new(config("https://api.openai.com/v1"), home.path());
    assert!(official.resolve(&model).is_err());
}

#[test]
fn budget_presets_exist_only_on_eligible_models_and_respect_output_limits() {
    let temp = tempdir().unwrap();
    let user = json!({"enabled_providers":["google","anthropic","local"],
        "providers":{"local":{"settings":{"baseURL":"http://127.0.0.1:4321/v1"},
            "models":{"gemini-2.5-pro":{"protocol":"generate-content","capabilities":{"reasoning":{"budget":{"min":128,"max":32768}}}}}}}});
    let providers = Providers::new(Config { user, project: json!({}) }, temp.path());
    for (provider, id) in [
        ("google", "gemini-2.5-pro"),
        ("google", "gemini-2.5-flash"),
        ("google", "gemini-2.5-flash-lite"),
        ("anthropic", "claude-haiku-4-5"),
        ("anthropic", "claude-haiku-4-5-20251001"),
    ] {
        let item = providers.sources[provider].lookup(id).unwrap().unwrap();
        assert!(item.budgeted);
        assert_eq!(item.info["variants"], json!([{"id":"low"},{"id":"medium"},{"id":"high"}]));
    }
    let alias = providers.sources["local"].lookup("gemini-2.5-pro").unwrap().unwrap();
    assert!(!alias.budgeted);
    assert_eq!(alias.info["variants"], json!([]));
    let declared = json!({"limit":{"output":4096},"capabilities":{"reasoning":{"budget":{"min":1500,"max":8000}}}});
    assert_eq!(Efforts::configured(&declared, true).variants("messages"), json!([{"id":"medium"}]));
    let budget = Efforts::advertised(
        &json!({"id":"claude-haiku-4-5","capabilities":{
            "effort":{"supported":false},"thinking":{"supported":true,"types":{"enabled":{"supported":true}}}
        }}),
        false,
    );
    assert_eq!(budget, None);
}

#[test]
fn inactive_model_keys_and_headers_are_still_protected() {
    let home = tempdir().unwrap();
    let p = Providers::new(
        Config {
            user: json!({"providers":{
                "loop":{"settings":{"baseURL":"http://127.0.0.1:8811/v1","discovery":false,"apiKey":"shadowed-config-key"},
                    "models":{"one":{},"two":{"settings":{"apiKey":"other-model-key","headers":{
                        "authorization":"Bearer other-model-token","X-Private":"private-model-value"}},
                        "headers":{"Cookie":"id=cookie-token; second=cookie-token-two"}}}},
                "hidden":{"settings":{"apiKey":"disabled-provider-key"}}
            }}),
            project: json!({"disabled_providers":["hidden"], "providers":{
                "local":{"settings":{"apiKey":"project-literal-key"}}
            }}),
        },
        home.path(),
    );
    p.handle("POST", "/api/integration/loop/connect/key", &json!({"key":"active-account-key"}), &Value::Null).unwrap();
    let target = p.resolve(&json!({"providerID":"loop","id":"one"})).unwrap();
    assert_eq!(target.api_key.as_deref(), Some("active-account-key"));
    assert!(target.headers.is_empty());
    assert!(!p.sources.contains_key("hidden"));
    for key in [
        "active-account-key",
        "shadowed-config-key",
        "other-model-key",
        "other-model-token",
        "private-model-value",
        "cookie-token",
        "cookie-token-two",
        "disabled-provider-key",
        "project-literal-key",
    ] {
        let data = json!({"message":format!("Before {key} after")});
        assert!(!target.guard.check(&data).unwrap_err().contains(key));
    }
    target.guard.check(&json!({"message":"An ordinary prompt"})).unwrap();
}

#[test]
fn aliases_and_repeated_base_urls_do_not_repurpose_a_saved_vendor_key() {
    let home = tempdir().unwrap();
    let initial = Providers::new(Config { user: json!({}), project: json!({}) }, home.path());
    initial
        .handle("POST", "/api/integration/openai/connect/key", &json!({"key":"vendor-fixture-key"}), &Value::Null)
        .unwrap();
    let configured = |provider: Value| {
        Providers::new(Config { user: json!({"providers":{"openai":provider}}), project: json!({}) }, home.path())
    };
    assert!(!configured(json!({"canonical":"anthropic"})).sources.contains_key("openai"));

    let gateway = "https://elsewhere.invalid/v1";
    let p = configured(json!({"settings":{"baseURL":gateway},"models":{"gpt-4.1":{"baseURL":gateway}}}));
    let source = &p.sources["openai"];
    let row = source.lookup("gpt-4.1").unwrap().unwrap();
    assert!(source.target(&row, &p.credentials.read().unwrap()).is_err());
    let explicit = configured(json!({"settings":{"baseURL":gateway,"apiKey":"gateway-fixture-key"},
        "models":{"gpt-4.1":{"baseURL":gateway}}}));
    assert_eq!(
        explicit.sources["openai"].target(&row, &p.credentials.read().unwrap()).unwrap().api_key.as_deref(),
        Some("gateway-fixture-key")
    );
}
