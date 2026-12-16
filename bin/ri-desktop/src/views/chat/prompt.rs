use super::diff_lines::{diff_row_numbers, hunk_starts};
use super::*;
use crate::callbacks::StrHandler;

pub(in crate::views::chat) struct PromptBand<'a> {
    pub(in crate::views::chat) content: &'a str,
    pub(in crate::views::chat) images: &'a [String],
    pub(in crate::views::chat) entry_id: Option<String>,
    pub(in crate::views::chat) entry_index: Option<usize>,
    pub(in crate::views::chat) menu_open: bool,
}

pub(in crate::views::chat) fn prompt_band(
    theme: Theme,
    message: &Message,
    band: PromptBand<'_>,
    handlers: MessageHandlers,
) -> impl IntoElement {
    let PromptBand {
        content,
        images,
        entry_id,
        entry_index,
        menu_open,
    } = band;
    let time = clock(message.timestamp);
    let id = message.id.clone();
    div()
        .id(id.clone())
        .bg(theme.prompt)
        .border_l_2()
        .border_color(theme.brand)
        .px(px(18.))
        .py(px(15.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .min_h(px(22.))
                .child(speaker(theme, "You"))
                .when(!time.is_empty(), |el| el.child(stamp(theme, time)))
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .when(!content.trim().is_empty(), |el| {
                            let copy = handlers.on_copy.clone();
                            let text = content.to_string();
                            el.child(text_action(
                                theme,
                                format!("copy-{id}"),
                                "Copy",
                                move |event, window, cx| copy(text.clone(), event, window, cx),
                            ))
                        })
                        .when(entry_id.is_some(), |el| {
                            el.child(prompt_menu(
                                theme,
                                id.clone(),
                                content.to_string(),
                                entry_id.clone(),
                                entry_index,
                                menu_open,
                                handlers.clone(),
                            ))
                        }),
                ),
        )
        .when(!content.trim().is_empty(), |el| {
            let prose = handlers.prose.clone();
            let body = content.to_string();
            el.child(
                div()
                    .mt(px(7.))
                    .font_family(FONT_SANS)
                    .text_size(px(14.))
                    .line_height(relative(1.5))
                    .text_color(theme.foreground)
                    .child(mention_body(theme, &prose, format!("{id}-prompt"), body)),
            )
        })
        .children(
            images
                .iter()
                .map(|name| attachment_chip(theme, name, false)),
        )
}

fn mention_body(
    theme: Theme,
    prose: &Option<ProseHost>,
    id: String,
    text: String,
) -> gpui::AnyElement {
    let segments = crate::app::mentions::mention_segments(&text);
    if segments.iter().all(|(_, hit)| !*hit) {
        return drawn_text(prose, id, text).into_any_element();
    }
    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    for (line_index, line) in text.split('\n').enumerate() {
        let mut row = div()
            .id(format!("{id}-line-{line_index}"))
            .flex()
            .flex_wrap()
            .items_baseline();
        for (segment, hit) in crate::app::mentions::mention_segments(line) {
            row = if hit {
                row.child(
                    div()
                        .px(px(4.))
                        .rounded(px(4.))
                        .bg(theme.brand.opacity(0.12))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.brand)
                        .child(segment),
                )
            } else {
                row.child(div().text_color(theme.foreground).child(segment))
            };
        }
        rows.push(row.into_any_element());
    }
    div().flex().flex_col().children(rows).into_any_element()
}

fn prompt_menu(
    theme: Theme,
    id: String,
    content: String,
    entry_id: Option<String>,
    entry_index: Option<usize>,
    open: bool,
    handlers: MessageHandlers,
) -> impl IntoElement {
    let menu_key = format!("prompt-menu-{id}");
    div()
        .relative()
        .child(
            div()
                .id(format!("more-{id}"))
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .hover(|style| style.bg(theme.secondary).text_color(theme.foreground))
                .on_click({
                    let toggle = handlers.on_toggle_disclosure.clone();
                    let menu_key = menu_key.clone();
                    move |event, window, cx| toggle(menu_key.clone(), event, window, cx)
                })
                .child(icon_at(
                    Icon::MoreHorizontal,
                    ICON_SM,
                    theme.muted_foreground,
                )),
        )
        .when(open, |el| {
            let entry_id = entry_id.clone();
            el.child(gpui::deferred(
                div()
                    .absolute()
                    .top(px(26.))
                    .right(px(0.))
                    .min_w(px(150.))
                    .p(px(4.))
                    .rounded(px(6.))
                    .bg(theme.surface_pop(Frost::Off))
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .when_some(entry_index.zip(entry_id.clone()), |menu, (index, entry)| {
                        let edit = handlers.on_edit.clone();
                        let text = content.clone();
                        let toggle = handlers.on_toggle_disclosure.clone();
                        let menu_key = menu_key.clone();
                        menu.child(menu_row(
                            theme,
                            format!("edit-{id}"),
                            "Edit",
                            move |event, window, cx| {
                                toggle(menu_key.clone(), event, window, cx);
                                edit(entry.clone(), index, text.clone(), event, window, cx);
                            },
                        ))
                    })
                    .when_some(entry_id.clone(), |menu, entry| {
                        let fork = handlers.on_fork.clone();
                        let toggle = handlers.on_toggle_disclosure.clone();
                        let menu_key = menu_key.clone();
                        menu.child(menu_row(
                            theme,
                            format!("fork-{id}"),
                            "Fork",
                            move |event, window, cx| {
                                toggle(menu_key.clone(), event, window, cx);
                                fork(entry.clone(), event, window, cx);
                            },
                        ))
                    })
                    .when_some(entry_id, |menu, entry| {
                        let remove = handlers.on_remove.clone();
                        let toggle = handlers.on_toggle_disclosure.clone();
                        let menu_key = menu_key.clone();
                        menu.child(menu_row(
                            theme,
                            format!("rm-{id}"),
                            "Remove from here",
                            move |event, window, cx| {
                                toggle(menu_key.clone(), event, window, cx);
                                remove(entry.clone(), event, window, cx);
                            },
                        ))
                    }),
            ))
        })
}

fn menu_row(
    theme: Theme,
    id: String,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(3.))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|style| style.bg(theme.secondary))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(label)
}

fn attachment_chip(theme: Theme, name: &str, unavailable: bool) -> impl IntoElement {
    div()
        .mt(px(13.))
        .px(px(10.))
        .py(px(7.))
        .flex()
        .items_center()
        .gap(px(10.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .child(
            div()
                .size(px(29.))
                .flex_shrink_0()
                .border_1()
                .border_color(theme.border)
                .bg(theme.subtle)
                .flex()
                .items_center()
                .justify_center()
                .text_color(if unavailable {
                    theme.destructive
                } else {
                    theme.brand
                })
                .child(icon_at(
                    Icon::FileImage,
                    ICON_SM,
                    if unavailable {
                        theme.destructive
                    } else {
                        theme.brand
                    },
                )),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(11.))
                .text_color(theme.foreground)
                .child(name.to_string()),
        )
}

pub(in crate::views::chat) fn answer_head(
    theme: Theme,
    time: String,
    streaming: bool,
    on_copy: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    id: String,
) -> impl IntoElement {
    div()
        .mt(px(36.))
        .mb(px(20.))
        .flex()
        .items_center()
        .gap(px(9.))
        .min_h(px(22.))
        .child(
            div()
                .size(px(20.))
                .flex_shrink_0()
                .rounded(px(3.))
                .bg(theme.foreground)
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::BOLD)
                .text_size(px(8.))
                .text_color(theme.background)
                .child("RI"),
        )
        .child(speaker(theme, "ri"))
        .when(!time.is_empty(), |el| el.child(stamp(theme, time)))
        .when(streaming, |el| el.child(stamp(theme, "streaming".into())))
        .when(!streaming, |el| {
            el.child(div().ml_auto().child(text_action(
                theme,
                format!("copy-answer-{id}"),
                "Copy answer",
                on_copy,
            )))
        })
}

fn speaker(theme: Theme, label: &'static str) -> impl IntoElement {
    div()
        .font_family(FONT_SANS)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
        .text_color(theme.foreground)
        .child(label)
}

fn stamp(theme: Theme, time: String) -> impl IntoElement {
    div()
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .child(time)
}

fn text_action(
    theme: Theme,
    id: String,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(6.))
        .py(px(3.))
        .rounded(px(4.))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|style| style.bg(theme.secondary).text_color(theme.foreground))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(label)
}

fn count_text(color: gpui::Rgba, text: String) -> impl IntoElement {
    div().text_color(color).child(text)
}

pub(in crate::views::chat) fn files_changed(theme: Theme, files: &[FileStat]) -> impl IntoElement {
    if files.is_empty() {
        return div();
    }
    div()
        .mt(px(22.))
        .mb(px(18.))
        .border_t_1()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .pt(px(10.))
                .pb(px(5.))
                .font_family(FONT_SANS)
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child("Files changed"),
        )
        .children(files.iter().enumerate().map(|(index, file)| {
            let (added, removed) = count_sides(file.added, file.removed);
            let counts = (added.is_some() || removed.is_some()).then(|| {
                div()
                    .flex_shrink_0()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .children(added.map(|text| count_text(theme.success, text)))
                            .children(removed.map(|text| count_text(theme.destructive, text))),
                    )
            });
            div()
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(12.))
                .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(theme.foreground)
                        .child(file.path.clone()),
                )
                .children(counts)
        }))
}

pub(in crate::views::chat) fn diff_excerpt(
    theme: Theme,
    path: &str,
    diff: &str,
    on_copy: StrHandler,
    prose: Option<ProseHost>,
) -> impl IntoElement {
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut shown = 0usize;
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    let mut copy_lines: Vec<String> = Vec::new();
    let lang = crate::syntax::Language::from_path(path).unwrap_or(crate::syntax::Language::Plain);
    let palette = crate::theme::SyntaxPalette::for_theme(&theme);
    let mut lex_state = crate::syntax::LexerState::default();
    for line in diff.lines() {
        if shown >= 8 {
            break;
        }
        if line.starts_with("@@") {
            if let Some((old, new)) = hunk_starts(line) {
                old_ln = old;
                new_ln = new;
            }
            lex_state = crate::syntax::LexerState::default();
            continue;
        }
        if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            continue;
        }
        let (old, new, sign) = diff_row_numbers(line, &mut old_ln, &mut new_ln);
        let code = line.get(1..).unwrap_or(line);
        copy_lines.push(code.to_string());
        let number = new
            .or(old)
            .map(|value| value.to_string())
            .unwrap_or_default();
        let wash = match sign {
            "+" => Some(theme.added),
            "-" => Some(theme.removed),
            _ => None,
        };
        let row_id = format!("excerpt-{path}-{}", rows.len());
        let code_el: AnyElement = match prose.clone() {
            Some(host) => {
                let spans = crate::syntax::highlight_line_hsla(code, lang, &mut lex_state, palette);
                if spans.is_empty() {
                    selectable_text(row_id, code.to_string(), host).into_any_element()
                } else {
                    selectable_text(row_id, code.to_string(), host)
                        .color_spans(spans)
                        .into_any_element()
                }
            }
            None => {
                let styles =
                    crate::syntax::highlight_line_styles(code, lang, &mut lex_state, palette);
                if styles.is_empty() {
                    code.to_string().into_any_element()
                } else {
                    gpui::StyledText::new(code.to_string())
                        .with_highlights(styles)
                        .into_any_element()
                }
            }
        };
        shown += 1;
        rows.push(
            div()
                .flex()
                .whitespace_nowrap()
                .font_family(FONT_MONO)
                .text_size(px(12.))
                .line_height(px(19.))
                .when_some(wash, |el, wash| el.bg(wash))
                .child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .text_right()
                        .pr(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(number),
                )
                .child(
                    div()
                        .w(px(18.))
                        .flex_shrink_0()
                        .text_center()
                        .text_color(match sign {
                            "+" => theme.success,
                            "-" => theme.destructive,
                            _ => theme.muted_foreground,
                        })
                        .child(if sign.is_empty() {
                            " ".to_string()
                        } else {
                            sign.to_string()
                        }),
                )
                .child(
                    div()
                        .pr(px(18.))
                        .font_family(FONT_MONO)
                        .text_size(px(12.))
                        .line_height(px(19.))
                        .text_color(theme.foreground)
                        .child(code_el),
                )
                .into_any_element(),
        );
    }
    let copy_text = copy_lines.join("\n");
    div()
        .mt(px(17.))
        .mb(px(13.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.code_bg)
        .child(
            div()
                .h(px(32.))
                .px(px(13.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(FONT_MONO)
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(path.to_string()),
                )
                .child(text_action(
                    theme,
                    format!("copy-diff-{path}"),
                    "Copy",
                    move |event, window, cx| on_copy(copy_text.clone(), event, window, cx),
                )),
        )
        .child(
            div()
                .id(format!("excerpt-{path}"))
                .overflow_x_scroll()
                .py(px(7.))
                .children(rows),
        )
}
