//! Configure a direct Anthropic Messages request and verify its wire format offline.

#[cfg(feature = "anthropic")]
mod example {
    use opencode_ai::Request;
    use opencode_ai::providers::anthropic::{self, AnthropicOptions, AnthropicThinking};

    pub fn request(provider: anthropic::Anthropic) -> Request {
        // #region providers
        let claude = provider.model("claude-sonnet-4-6");
        Request::prompt(claude, "Explain ownership.")
            .max_tokens(4096)
            .provider_options(AnthropicOptions::new().thinking(AnthropicThinking::enabled(2_048)))
        // #endregion
    }
}

#[cfg(all(feature = "reqwest-transport", feature = "anthropic"))]
#[tokio::main]
async fn main() -> opencode_ai::Result<()> {
    let client = opencode_ai::Client::default_http();
    // The direct provider reads ANTHROPIC_API_KEY lazily when sending a request.
    let provider = opencode_ai::providers::anthropic::Anthropic::from_env();
    println!("{}", client.text(example::request(provider)).await?);
    Ok(())
}

#[cfg(not(all(feature = "reqwest-transport", feature = "anthropic")))]
fn main() {}

#[cfg(all(test, feature = "anthropic"))]
mod tests {
    #[test]
    fn builds_anthropic_request() {
        let provider = opencode_ai::providers::anthropic::Anthropic::from_env().api_key("fixture");
        let request = super::example::request(provider);
        let compiled = opencode_ai::Client::default()
            .compile_request(&request)
            .unwrap();
        assert_eq!(compiled.body["model"], "claude-sonnet-4-6");
        assert_eq!(compiled.body["max_tokens"], 4096);
    }
}
