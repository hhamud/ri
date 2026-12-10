use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};

use crate::callbacks::{ClickHandler, StrHandler};
use crate::skills;
use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};
use crate::views::chat::truncate;

const LIST_MAX_H: f32 = 264.;

pub(in crate::views::chat) struct SkillPaletteHandlers {
    pub(in crate::views::chat) on_select: StrHandler,
    pub(in crate::views::chat) on_new: ClickHandler,
    pub(in crate::views::chat) on_edit: StrHandler,
    pub(in crate::views::chat) on_import: ClickHandler,
    pub(in crate::views::chat) on_refresh: ClickHandler,
}

pub(in crate::views::chat) struct SkillPalette<'a> {
    theme: Theme,
    state: &'a AppState,
    query: String,
    scroll: &'a ScrollHandle,
    handlers: SkillPaletteHandlers,
}

impl<'a> SkillPalette<'a> {
    pub(in crate::views::chat) fn new(
        theme: Theme,
        state: &'a AppState,
        query: String,
        scroll: &'a ScrollHandle,
        handlers: SkillPaletteHandlers,
    ) -> Self {
        Self {
            theme,
            state,
            query,
            scroll,
            handlers,
        }
    }

    pub(in crate::views::chat) fn render(self) -> impl IntoElement {
        let Self {
            theme,
            state,
            query,
            scroll,
            handlers,
        } = self;
        let SkillPaletteHandlers {
            on_select,
            on_new,
            on_edit,
            on_import,
            on_refresh,
        } = handlers;
        let matches = skills::filter(&state.skills, &query);
        let highlighted = state
            .skill_palette
            .index()
            .min(matches.len().saturating_sub(1));
        let highlighted_name = matches.get(highlighted).map(|skill| skill.name.clone());
        let count = matches.len();
        let empty = matches.is_empty();
        let rows = matches
            .into_iter()
            .enumerate()
            .map(|(index, skill)| skill_row(theme, skill, index == highlighted, on_select.clone()))
            .collect::<Vec<_>>();
        div()
            .id("skill-palette")
            .debug_selector(|| "skill-palette".into())
            .w_full()
            .mb(px(6.))
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .bg(theme.surface_pop(state.frost))
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child("Skills")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if empty {
                                String::new()
                            } else {
                                format!("{count} matching")
                            }),
                    )
                    .child("↑↓ choose · Enter use · Esc close"),
            )
            .when(empty, |el| el.child(empty_state(theme, state, &query)))
            .when(!empty, |el| {
                el.child(
                    div()
                        .id("skill-palette-list")
                        .debug_selector(|| "skill-palette-list".into())
                        .max_h(px(LIST_MAX_H))
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .py(px(4.))
                        .children(rows),
                )
            })
            .child(
                div()
                    .px(px(9.))
                    .py(px(5.))
                    .border_t_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .when_some(state.skill_notice.clone(), |el, notice| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(notice),
                        )
                    })
                    .when(state.skill_notice.is_none(), |el| {
                        el.child(div().flex_1().child("Pick a skill, then type your prompt"))
                    })
                    .child(
                        div()
                            .id("refresh-skills")
                            .debug_selector(|| "refresh-skills".into())
                            .flex_shrink_0()
                            .text_color(theme.brand)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.foreground))
                            .on_click(move |event, window, cx| on_refresh(event, window, cx))
                            .child("Refresh"),
                    )
                    .child(
                        div()
                            .id("import-skills")
                            .debug_selector(|| "import-skills".into())
                            .flex_shrink_0()
                            .text_color(theme.brand)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.foreground))
                            .on_click(move |event, window, cx| on_import(event, window, cx))
                            .child("Import"),
                    )
                    .when_some(highlighted_name, |el, name| {
                        el.child(
                            div()
                                .id("edit-skill")
                                .debug_selector(|| "edit-skill".into())
                                .flex_shrink_0()
                                .text_color(theme.brand)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.foreground))
                                .on_click(move |event, window, cx| {
                                    on_edit(name.clone(), event, window, cx)
                                })
                                .child("Edit"),
                        )
                    })
                    .child(
                        div()
                            .id("new-skill")
                            .debug_selector(|| "new-skill".into())
                            .flex_shrink_0()
                            .text_color(theme.brand)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.foreground))
                            .on_click(move |event, window, cx| on_new(event, window, cx))
                            .child("+ New skill"),
                    ),
            )
    }
}

fn skill_row(
    theme: Theme,
    skill: &skills::Skill,
    highlighted: bool,
    on_select: StrHandler,
) -> impl IntoElement {
    let name = skill.name.clone();
    let callback_name = name.clone();
    let description = skill.description.clone();
    let path = skill.path.display().to_string();
    let id = format!("skill-row-{name}");
    div()
        .id(id.clone())
        .debug_selector(move || id)
        .w_full()
        .px(px(9.))
        .py(px(6.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .cursor_pointer()
        .when(highlighted, |el| el.bg(theme.accent))
        .hover(|style| style.bg(theme.accent))
        .on_click(move |event, window, cx| on_select(callback_name.clone(), event, window, cx))
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.popover_foreground)
                .child(name),
        )
        .when(!description.trim().is_empty(), |el| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(description),
            )
        })
        .child(
            div()
                .font_family(FONT_SANS)
                .text_size(px(10.))
                .text_color(theme.muted_foreground)
                .opacity(0.7)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(truncate(&path, 96)),
        )
}

fn empty_state(theme: Theme, state: &AppState, query: &str) -> impl IntoElement {
    let where_to_put_it = state
        .skill_roots
        .first()
        .map(|dir| dir.display().to_string())
        .unwrap_or_else(|| "~/.agents/skills".to_string());
    let message = if state.skills.is_empty() {
        format!("No skills yet. Put skill folders in {where_to_put_it}, or use “+ New skill”.")
    } else if query.trim().is_empty() {
        "No skills found.".to_string()
    } else {
        format!("No skill matches “{}”.", query.trim())
    };
    div()
        .px(px(9.))
        .py(px(12.))
        .font_family(FONT_SANS)
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
        .child(message)
}
