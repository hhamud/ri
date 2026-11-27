use super::*;
use crate::callbacks::{ClickHandler, ThinkingHandler};
use crate::components::{ICON_SM, ICON_XS, Icon, icon_at};
use crate::theme::Frost;
use gpui::{AnyElement, Role, StatefulInteractiveElement};

pub(super) fn short_model_name(id: &str) -> String {
    let tail = id.rsplit(['/', ':']).next().unwrap_or(id).trim();
    let tail = if tail.is_empty() { "No model" } else { tail };
    let count = tail.chars().count();
    if count > 22 {
        let trimmed: String = tail.chars().take(21).collect();
        format!("{trimmed}…")
    } else {
        tail.to_string()
    }
}

/// The menu grows a filter once the list is long enough to scroll past.
pub(crate) const MODEL_FILTER_MIN: usize = 6;

/// One row the model menu draws, in drawing order.
pub(crate) struct ModelChoice {
    pub(crate) id: String,
    pub(crate) provider: String,
    /// `128K`, or nothing when the provider did not report a window.
    pub(crate) context: Option<String>,
    /// The provider header drawn above this row, when it opens a group.
    pub(crate) header: Option<String>,
}

/// A model is worth showing when the query appears in its id or in the name of
/// the provider it comes from, case-insensitively.
fn choice_matches(id: &str, provider: &str, query: &str) -> bool {
    query.is_empty() || id.to_lowercase().contains(query) || provider.to_lowercase().contains(query)
}

fn context_window_label(window: Option<u32>) -> Option<String> {
    let w = window?;
    if w == 0 {
        None
    } else if w >= 1_000_000 {
        Some(format!("{:.1}M", w as f32 / 1_000_000.0))
    } else if w >= 1_000 {
        Some(format!("{}K", w / 1000))
    } else {
        Some(w.to_string())
    }
}

/// Providers whose models can be run from the composer. Local endpoints declare
/// no category but serve `/v1`, which is what `provider_panel` treats as an LLM.
fn llm_providers(state: &AppState) -> Vec<String> {
    state
        .providers
        .iter()
        .filter(|p| {
            matches!(p.category, ri_sdk::config::ProviderCategory::Llm) || p.api_url.contains("/v1")
        })
        .map(|p| p.name.clone())
        .collect()
}

fn model_choices_for(state: &AppState, query: &str) -> Vec<ModelChoice> {
    let mut rows = Vec::new();
    for provider in llm_providers(state) {
        // Every provider renders its models as one group, so the header goes on
        // the first row that survives the filter.
        let mut opening = true;
        for model in state.models.iter().filter(|m| m.provider == provider) {
            if !choice_matches(&model.id, &provider, query) {
                continue;
            }
            rows.push(ModelChoice {
                id: model.id.clone(),
                provider: provider.clone(),
                context: context_window_label(model.context_window),
                header: opening.then(|| provider.clone()),
            });
            opening = false;
        }
    }
    rows
}

/// The rows the menu draws, in the order it draws them. One definition, because
/// the keyboard moves through exactly what is drawn.
pub(crate) fn filtered_models(state: &AppState) -> Vec<ModelChoice> {
    model_choices_for(state, &state.model_query.trim().to_lowercase())
}

/// Whether the menu is long enough to be worth a filter field. Counts the
/// unfiltered list: the field must not disappear because of what was typed.
pub(crate) fn model_filter_shown(state: &AppState) -> bool {
    model_choices_for(state, "").len() > MODEL_FILTER_MIN
}

/// Which child of the scroll port the nth row is: provider headers are
/// children too, and the row's own header is drawn before it.
pub(crate) fn model_row_item_index(rows: &[ModelChoice], index: usize) -> usize {
    index
        + rows
            .iter()
            .take(index + 1)
            .filter(|row| row.header.is_some())
            .count()
}

fn group_header(theme: Theme, provider: String) -> AnyElement {
    div()
        .id(format!("model-hdr-{provider}"))
        .px(px(8.))
        .pt(px(6.))
        .pb(px(2.))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(provider)
        .into_any_element()
}

/// A provider's initial, so rows stay scannable once the header has scrolled
/// past. The letter carries the information; the tint only groups it.
fn provider_tile(theme: Theme, provider: &str) -> impl IntoElement {
    let initial = provider
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "·".into());
    div()
        .size(px(16.))
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(theme.subtle)
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_MONO)
        .text_size(px(9.))
        .text_color(theme.muted_foreground)
        .child(initial)
}

fn empty_row(theme: Theme, id: String, text: impl Into<String>) -> AnyElement {
    div()
        .id(id)
        .px(px(8.))
        .py(px(7.))
        .font_family(FONT_SANS)
        .text_size(px(13.))
        .text_color(theme.muted_foreground)
        .child(text.into())
        .into_any_element()
}

/// What the list says when the filter hides every model, or when a provider has
/// none. The first case offers the way back to the full list.
fn no_match_row(theme: Theme, on_clear: ClickHandler) -> AnyElement {
    div()
        .id("model-no-match")
        .debug_selector(|| "model-no-match".into())
        .px(px(8.))
        .py(px(7.))
        .flex()
        .items_center()
        .gap(px(8.))
        .font_family(FONT_SANS)
        .text_size(px(13.))
        .text_color(theme.muted_foreground)
        .child(div().flex_1().child("No models match"))
        .child(
            div()
                .id("model-clear-filter")
                .debug_selector(|| "model-clear-filter".into())
                .role(Role::Button)
                .aria_label("Clear the model filter")
                .px(px(6.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|style| style.bg(theme.accent))
                .on_click(move |e, w, cx| on_clear(e, w, cx))
                .child("Clear"),
        )
        .into_any_element()
}

/// The menu's last row: where a provider is configured, since the list can only
/// show what is already set up.
fn manage_row(theme: Theme, on_manage: ClickHandler) -> impl IntoElement {
    div()
        .id("model-manage-providers")
        .debug_selector(|| "model-manage-providers".into())
        .w_full()
        .px(px(8.))
        .py(px(7.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .role(Role::Button)
        .aria_label("Manage providers")
        .font_family(FONT_SANS)
        .text_size(px(13.))
        .text_color(theme.popover_foreground)
        .cursor_pointer()
        .hover(|style| style.bg(theme.accent))
        .on_click(move |e, w, cx| on_manage(e, w, cx))
        .child(icon_at(Icon::Settings, ICON_SM).text_color(theme.popover_foreground))
        .child(div().flex_1().child("Manage providers"))
        .child(icon_at(Icon::ChevronRight, ICON_XS).text_color(theme.muted_foreground))
}

pub(super) fn model_menu(
    theme: Theme,
    state: &AppState,
    handlers: &ComposerHandlers,
) -> impl IntoElement {
    let active = state
        .current_session()
        .map(|s| s.active_model.clone())
        .unwrap_or_default();
    let query = state.model_query.trim().to_string();
    let rows = filtered_models(state);
    let highlight = state.model_highlight.min(rows.len().saturating_sub(1));
    let filter_shown = model_filter_shown(state);
    let has_provider = !llm_providers(state).is_empty();
    let on_select = handlers.on_select_model.clone();
    let on_clear = handlers.on_clear_model_query.clone();
    let scroll = handlers.model_menu_scroll.clone();
    let mut list: Vec<AnyElement> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(header) = row.header.clone() {
            list.push(group_header(theme, header));
        }
        let selected = row.id == active;
        let id = row.id.clone();
        let provider = row.provider.clone();
        let tile_provider = provider.clone();
        let on_select = on_select.clone();
        let selector = format!("model-row-{}", row.id);
        list.push(
            div()
                .id(selector.clone())
                .debug_selector(move || selector)
                .w_full()
                .px(px(8.))
                .py(px(7.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .role(Role::Button)
                .aria_label(row.id.clone())
                .font_family(FONT_SANS)
                .when(index == highlight, |el| el.bg(theme.accent))
                .cursor_pointer()
                .hover(|style| style.bg(theme.accent))
                .on_click(move |e, w, cx| on_select(id.clone(), Some(provider.clone()), e, w, cx))
                // The check is a second, non-colour mark of the model in use:
                // a tinted row is also the row under the keyboard's cursor.
                .child(
                    div()
                        .w(px(12.))
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(theme.brand)
                        .child(if selected { "✓" } else { "" }),
                )
                .child(provider_tile(theme, &tile_provider))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(13.))
                        .text_color(theme.popover_foreground)
                        .child(row.id.clone()),
                )
                .when_some(row.context.clone(), |el, ctx| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(ctx),
                    )
                })
                .into_any_element(),
        );
    }
    if list.is_empty() {
        list.push(if query.is_empty() {
            empty_row(
                theme,
                "model-empty".into(),
                if has_provider {
                    "No models yet — refresh in Settings"
                } else {
                    "No LLM providers configured"
                },
            )
        } else {
            no_match_row(theme, on_clear.clone())
        });
    }
    menu_shell("model-menu", theme, state.frost, MENU_WIDTH)
        .w(px(280.))
        .absolute()
        .bottom(px(36.))
        .right(px(0.))
        .child(
            div()
                .flex()
                .flex_col()
                .when(filter_shown, |el| {
                    el.child(
                        div()
                            .px(px(4.))
                            .pb(px(4.))
                            .child(handlers.model_filter.clone()),
                    )
                })
                .child(
                    div()
                        .id("model-menu-scroll")
                        .max_h(px(296.))
                        .overflow_x_hidden()
                        .overflow_y_scroll()
                        .pb(px(4.))
                        .track_scroll(&scroll)
                        .children(list),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .mx(px(4.))
                        .my(px(4.))
                        .h(px(1.))
                        .bg(theme.border),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .child(manage_row(theme, handlers.on_manage_providers.clone())),
                ),
        )
}

pub(super) fn thinking_menu(
    theme: Theme,
    frost: Frost,
    current: ThinkingLevel,
    on_select: ThinkingHandler,
) -> impl IntoElement {
    let levels = [
        ThinkingLevel::None,
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Max,
    ];
    menu_shell("thinking-menu", theme, frost, MENU_WIDTH)
        .absolute()
        .bottom(px(36.))
        .right(px(0.))
        .children(levels.into_iter().map(move |level| {
            let selected = level == current;
            let on_select = on_select.clone();
            div()
                .id(format!("think-{}", level.as_str()))
                .w_full()
                .px(px(8.))
                .py(px(7.))
                .rounded(px(8.))
                .font_family(FONT_SANS)
                .text_size(px(13.))
                .text_color(theme.popover_foreground)
                .when(selected, |el| el.bg(theme.accent))
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click(move |e, w, cx| on_select(level, e, w, cx))
                .child(level.display_name())
        }))
}

#[cfg(test)]
mod tests {
    use super::{
        ModelChoice, choice_matches, context_window_label, model_row_item_index, short_model_name,
    };

    #[test]
    fn short_model_names_keep_the_tail_and_cap_the_width() {
        assert_eq!(short_model_name("openai/gpt-4"), "gpt-4");
        assert_eq!(short_model_name("provider:model"), "model");
        assert_eq!(short_model_name(""), "No model");
        assert_eq!(short_model_name("org/"), "No model");
        assert_eq!(short_model_name("  local-model  "), "local-model");
        let long = "abcdefghijklmnopqrstuvw";
        assert_eq!(long.chars().count(), 23);
        assert_eq!(short_model_name(long), "abcdefghijklmnopqrstu…");
    }

    #[test]
    fn the_filter_reads_model_ids_and_provider_names() {
        assert!(choice_matches("openai/gpt-5", "OpenAI", ""));
        assert!(choice_matches("openai/gpt-5", "OpenAI", "gpt-5"));
        assert!(choice_matches("openai/gpt-5", "OpenAI", "open"));
        assert!(choice_matches("openai/gpt-5", "OpenAI", "openai"));
        assert!(!choice_matches("openai/gpt-5", "OpenAI", "claude"));
    }

    #[test]
    fn a_context_window_reads_in_the_unit_it_deserves() {
        assert_eq!(context_window_label(None), None);
        assert_eq!(context_window_label(Some(0)), None);
        assert_eq!(context_window_label(Some(512)), Some("512".into()));
        assert_eq!(context_window_label(Some(128_000)), Some("128K".into()));
        assert_eq!(context_window_label(Some(1_000_000)), Some("1.0M".into()));
    }

    #[test]
    fn a_row_is_scrolled_to_past_the_headers_above_it() {
        let rows = vec![
            ModelChoice {
                id: "a/1".into(),
                provider: "a".into(),
                context: None,
                header: Some("a".into()),
            },
            ModelChoice {
                id: "a/2".into(),
                provider: "a".into(),
                context: None,
                header: None,
            },
            ModelChoice {
                id: "b/1".into(),
                provider: "b".into(),
                context: None,
                header: Some("b".into()),
            },
        ];
        // Each row sits after the header that opens its group.
        assert_eq!(model_row_item_index(&rows, 0), 1);
        assert_eq!(model_row_item_index(&rows, 1), 2);
        assert_eq!(model_row_item_index(&rows, 2), 4);
    }
}
