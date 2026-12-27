use opencode_api::client::Client;
use opencode_api::generated::ModelListInput;
use opencode_util::error;
use serde_json::Value;

use super::Context;
use super::client::{block_on, connect, here, locale_compare};

pub fn run(context: &Context, variants: bool) -> error::Result<()> {
    let response = block_on(async {
        let server = connect(context).await?;
        super::client::wait_for_plugins(&server.client, Some(here()?)).await;
        let input = ModelListInput { location: Some(here()?), types: None };
        Ok::<_, error::Error>(server.client.json::<Value>(Client::model_list_call(&input)?).await?)
    })??;
    let mut models = names(&response, variants);
    models.sort_by(|a, b| locale_compare(a, b));
    if models.is_empty() {
        return Ok(());
    }
    crate::output::print(&opencode_tui_ui::terminal_text(&(models.join("\n") + "\n")))
}

/// `response.data` of a `{ location, data: [...] }` list.
pub fn data(response: &Value) -> &[Value] {
    response["data"].as_array().map_or(&[], Vec::as_slice)
}

// A value in a template string: a string as it is, a missing field as `undefined`.
fn text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => "undefined".to_owned(),
        value => value.to_string(),
    }
}

fn names(response: &Value, variants: bool) -> Vec<String> {
    let mut names = Vec::new();
    for model in data(response) {
        if model["providerID"].as_str().is_some_and(opencode_local::model_pref::is_hosted_provider) {
            continue;
        }
        let name = format!("{}/{}", text(&model["providerID"]), text(&model["id"]));
        if variants && let Some(items) = model["variants"].as_array() {
            for id in items.iter().filter_map(|item| item["id"].as_str()) {
                if !id.is_empty() && id != "default" && !id.contains('#') && !id.chars().any(char::is_control) {
                    names.push(format!("{name}#{id}"));
                }
            }
        }
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests {
    #[test]
    fn explicit_choices_are_opt_in_and_skip_ineligible_items() {
        let catalog = serde_json::json!({"data":[
            {"providerID":"opencode-go","id":"hidden","variants":[{"id":"high"}]},
            {"providerID":"local","id":"m","variants":[{"id":"default"},{"id":"high"},{"id":"bad#id"},{}]},
            {"providerID":"local","id":"simple"}
        ]});
        assert_eq!(super::names(&catalog, false), ["local/m", "local/simple"]);
        assert_eq!(super::names(&catalog, true), ["local/m#high", "local/m", "local/simple"]);
    }

    #[test]
    fn listing_filters_by_provider_instead_of_underlying_model() {
        let response = serde_json::json!({"data":[
            {"providerID":"opencode", "id":"shared"},
            {"providerID":"opencode-go", "id":"shared"},
            {"providerID":"anthropic", "id":"shared"},
            {"providerID":"local", "id":"shared"}
        ]});
        assert_eq!(super::names(&response, false), ["anthropic/shared", "local/shared"]);
    }
}
