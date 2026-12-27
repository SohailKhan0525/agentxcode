//! Select the current model's variant.

use crate::local::Local;
use crate::prelude::*;

/// Render the pending selection locally, before any request or tool is sent.
pub(super) fn info(local: &Rc<Local>) {
    let Some(selection) = local.selection() else {
        local.toasts.show(ToastOptions::new(Variant::Info, "Choose a model with /models."));
        return;
    };
    let Some(model) = local.model_info(&selection.model) else {
        local.toasts.show(ToastOptions::new(Variant::Warning, "Model unavailable. Choose another with /models."));
        return;
    };
    let mut label = selection.model.key();
    if let Some(variant) = selection.variant {
        label.push('#');
        label.push_str(&variant);
        if !model.variants.iter().any(|item| item.id == variant) {
            local.toasts.show(
                ToastOptions::new(Variant::Warning, format!("{label} · reset with /variant default"))
                    .title("Variant unavailable"),
            );
            return;
        }
    } else {
        label.push_str(" · provider default");
    }
    if model.model_id != selection.model.model_id {
        label.push_str(&format!(" · API model {}", model.model_id));
    }
    local.toasts.show(ToastOptions::new(Variant::Info, label).title("Selected model").duration(Duration::from_secs(7)));
}

/// With no argument, open the picker. With an argument, resolve it against
/// the active catalog only. A typo must never become a billable prompt.
pub(super) fn run(local: &Rc<Local>, input: Option<&str>) {
    let value = input.unwrap_or_default().trim();
    let variants = local.variants();
    if variants.is_empty() && local.variant().is_none() && !value.eq_ignore_ascii_case("default") {
        local.toasts.show(
            ToastOptions::new(Variant::Info, "This connection lists no variants for the current model. Try /models.")
                .title("No variants available"),
        );
        return;
    }
    if value.is_empty() {
        show(local);
        return;
    }
    if value.eq_ignore_ascii_case("default") {
        local.set_variant(None);
    } else if let Some(id) = variants.iter().find(|id| id.eq_ignore_ascii_case(value)) {
        local.set_variant(Some(id));
    } else {
        local
            .toasts
            .show(ToastOptions::new(Variant::Warning, "Unknown variant. Use /variants to see available choices."));
        return;
    }
    info(local);
}

pub fn show(local: &Rc<Local>) {
    local.dialogs.replace(
        bind!(local, |local, cx| {
            let options = std::iter::once(SelectOption::new("Default", "default".to_owned()))
                .chain(
                    local
                        .variants()
                        .into_iter()
                        .filter(|variant| variant != "default")
                        .map(|variant| SelectOption::new(variant.clone(), variant)),
                )
                .collect();
            let mut props = SelectProps::new("Select variant", options);
            props.render_filter = false;
            props.flat = true;
            props.current = Some(local.variant().unwrap_or_else(|| "default".to_owned()));
            props.on_select = Some(Rc::new(bind!(local, |local, option: &SelectOption<String>| {
                local.dialogs.clear();
                local.set_variant((option.value != "default").then_some(option.value.as_str()));
            })));
            select::select(cx, props).0
        }, else View::new(&cx.app)),
        None,
        DialogOptions::default(),
    );
}
