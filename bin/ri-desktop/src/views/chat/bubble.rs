use super::*;

pub fn message_bubble(
    theme: Theme,
    frost: Frost,
    message: &Message,
    handlers: MessageHandlers,
    row: RowState,
) -> AnyElement {
    let has_prose = !message.content.trim().is_empty();
    if !row.work_open && row.place.folds_into_log(message.role, has_prose) {
        return div()
            .id(message.id.clone())
            .h(px(0.))
            .overflow_hidden()
            .into_any_element();
    }
    if message.entry_type == Some(ri_sdk::message::EntryKind::Annotation) {
        let count = message
            .annotation_notes
            .as_ref()
            .map_or(0, |notes| notes.len());
        return turn_frame(
            theme,
            &row,
            annotation_row(theme, frost, count).into_any_element(),
        );
    }
    if message.entry_type == Some(ri_sdk::message::EntryKind::Compaction) {
        return turn_frame(
            theme,
            &row,
            compaction_row(
                theme,
                frost,
                message.content.clone(),
                message.id.clone(),
                handlers.prose.clone(),
            )
            .into_any_element(),
        );
    }
    let content = message.content.as_str();
    let entry_id = message.entry_id.clone();
    let reasoning = message
        .reasoning
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    let thought = if row.paint_thinking {
        row.thinking.clone()
    } else {
        None
    };
    let entry_index = message.entry_index;
    let is_user = message.role == MessageRole::User;
    let streaming = message.id == STREAMING_MESSAGE_ID;
    let image_names: Vec<String> = message
        .content_blocks
        .as_ref()
        .into_iter()
        .flatten()
        .filter_map(|block| match block {
            crate::state::ContentBlock::ImageUrl { url, name, .. } => {
                if let Some(name) = name {
                    return Some(name.clone());
                }
                if url.starts_with("data:") {
                    return Some("image".to_string());
                }
                Some(url.rsplit('/').next().unwrap_or(url.as_str()).to_string())
            }
            crate::state::ContentBlock::Text { .. } => None,
        })
        .collect();

    if message.role == MessageRole::System {
        return turn_frame(
            theme,
            &row,
            div()
                .id(message.id.clone())
                .w_full()
                .py(px(8.))
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child(drawn_text(
                    &handlers.prose,
                    format!("{}-system", message.id),
                    message.content.clone(),
                ))
                .into_any_element(),
        );
    }

    if message.role == MessageRole::Error {
        return turn_frame(
            theme,
            &row,
            div()
                .id(message.id.clone())
                .w_full()
                .my(px(8.))
                .px(px(11.))
                .py(px(10.))
                .border_l_2()
                .border_color(theme.destructive)
                .bg(theme.danger_bg)
                .font_family(FONT_SANS)
                .text_size(px(13.))
                .text_color(theme.foreground)
                .child(drawn_text(
                    &handlers.prose,
                    format!("{}-error", message.id),
                    message.content.clone(),
                ))
                .into_any_element(),
        );
    }

    if message.role == MessageRole::Tool {
        let failed = message.tool_status == Some(ToolStatus::Error);
        let summary = work_bar_summary(
            &work_headline_for(&row, true),
            row.work_preview.as_ref().map(AsRef::as_ref),
        );
        let duration = work_duration_for(&row);
        let work_key = format!("worklog-{}", row.place.number);
        return turn_frame(
            theme,
            &row,
            div()
                .id(message.id.clone())
                .w_full()
                .when(row.place.work_tail && row.work_open, |el| el.pb(px(24.)))
                .when(row.place.work_head, |el| {
                    el.child(worklog_bar(
                        theme,
                        WorklogHead {
                            key: work_key,
                            summary,
                            duration,
                        },
                        row.place.live,
                        row.work_error,
                        row.work_running,
                        row.work_open,
                        handlers.on_toggle_disclosure.clone(),
                    ))
                })
                .when_some(thought.clone(), |el, thinking| {
                    el.child(div().pl(px(17.)).child(thinking_step(
                        theme,
                        thinking,
                        format!("{}-thinking", message.id),
                        handlers.prose.clone(),
                    )))
                })
                .when(row.work_open, |el| {
                    el.child(div().pl(px(17.)).child(tool_panel(
                        theme,
                        frost,
                        message,
                        true,
                        row.output_full,
                        failed,
                        handlers.clone(),
                    )))
                })
                .into_any_element(),
        );
    }

    if row.place.narration {
        let text = content.trim().to_string();
        return turn_frame(
            theme,
            &row,
            div()
                .id(message.id.clone())
                .w_full()
                .when(row.place.work_tail && row.work_open, |el| el.pb(px(24.)))
                .when(row.place.work_head, |el| {
                    el.child(worklog_bar(
                        theme,
                        WorklogHead {
                            key: format!("worklog-{}", row.place.number),
                            summary: work_bar_summary(
                                &work_headline_for(&row, false),
                                row.work_preview.as_ref().map(AsRef::as_ref),
                            ),
                            duration: work_duration_for(&row),
                        },
                        row.place.live,
                        row.work_error,
                        row.work_running,
                        row.work_open,
                        handlers.on_toggle_disclosure.clone(),
                    ))
                })
                .when_some(thought.clone(), |el, thinking| {
                    el.child(div().pl(px(17.)).child(thinking_step(
                        theme,
                        thinking,
                        format!("{}-thinking", message.id),
                        handlers.prose.clone(),
                    )))
                })
                .child(div().pl(px(17.)).child(narration_step(
                    theme,
                    text,
                    format!("{}-narration", message.id),
                    handlers.prose.clone(),
                )))
                .into_any_element(),
        );
    }

    if is_user {
        return turn_frame(
            theme,
            &row,
            prompt_band(
                theme,
                message,
                PromptBand {
                    content,
                    images: &image_names,
                    entry_id,
                    entry_index,
                    menu_open: row.menu_open,
                },
                handlers,
            )
            .into_any_element(),
        );
    }

    if row.place.folds_into_log(message.role, has_prose)
        && message.artifact_chip.is_none()
        && row.files.is_empty()
        && row.excerpt.is_none()
    {
        return div()
            .id(message.id.clone())
            .h(px(0.))
            .overflow_hidden()
            .into_any_element();
    }
    let summary = work_bar_summary(
        &work_headline_for(&row, false),
        row.work_preview.as_ref().map(AsRef::as_ref).or(reasoning),
    );
    let show_work = row.place.work_head && !summary.is_empty();
    let duration = if row.metrics.gutter <= 14. || summary.is_empty() {
        String::new()
    } else if row.place.live || streaming {
        "live".to_string()
    } else {
        message
            .duration_ms
            .filter(|ms| *ms > 0)
            .map(format_work_duration)
            .unwrap_or_default()
    };
    turn_frame(
        theme,
        &row,
        div()
            .id(message.id.clone())
            .w_full()
            .flex()
            .flex_col()
            .when(show_work, |el| {
                el.child(worklog_bar(
                    theme,
                    WorklogHead {
                        key: format!("worklog-{}", row.place.number),
                        summary,
                        duration,
                    },
                    row.place.live || streaming,
                    row.work_error,
                    row.work_running,
                    row.work_open,
                    handlers.on_toggle_disclosure.clone(),
                ))
            })
            .when_some(thought, |el, thinking| {
                el.child(thinking_step(
                    theme,
                    thinking,
                    format!("{}-thinking", message.id),
                    handlers.prose.clone(),
                ))
            })
            .when(has_prose, |el| {
                let copy = handlers.on_copy.clone();
                let copy_content = content.to_string();
                el.child(answer_head(
                    theme,
                    clock(message.timestamp),
                    streaming,
                    move |e, w, cx| copy(copy_content.clone(), e, w, cx),
                    message.id.clone(),
                ))
                .child({
                    let cached = cached_markdown(content, streaming);
                    markdown_block_cached(
                        theme,
                        &cached,
                        message.id.clone(),
                        false,
                        handlers.prose.clone(),
                        Some(handlers.on_copy_code.clone()),
                        handlers.copied_flash.clone(),
                    )
                })
            })
            .when_some(message.artifact_chip.clone(), |el, chip| {
                el.child(
                    div()
                        .mt(px(12.))
                        .font_family(FONT_SANS)
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Artifact · {} · {} chars",
                            chip.title, chip.char_count
                        )),
                )
            })
            .when(!row.files.is_empty(), |el| {
                el.child(files_changed(theme, &row.files))
            })
            .when_some(row.excerpt.clone(), |el, (path, diff)| {
                el.child(diff_excerpt(
                    theme,
                    &path,
                    &diff,
                    handlers.on_copy.clone(),
                    handlers.prose.clone(),
                ))
            })
            .when_some(message.tool_result.clone(), |el, result| {
                if result.trim().is_empty() {
                    return el;
                }
                let file_path = message
                    .tool_presentation
                    .as_ref()
                    .and_then(|p| p.file_path.as_deref());
                let spec = detect_output_spec(
                    message.tool_name.as_deref(),
                    file_path,
                    message.tool_args.as_deref(),
                    &result,
                );
                el.child(output_well(
                    theme,
                    frost,
                    OutputWell {
                        key: format!("{}:output", message.id),
                        is_error: false,
                        text: result,
                        full: row.output_full,
                        streaming: message.tool_status == Some(ToolStatus::Running),
                        spec,
                        status: None,
                        footer: None,
                        actions: vec![WellAction {
                            key: format!("{}:output-copy", message.id),
                            label: "Copy output",
                            flash: Some("Copied"),
                            payload: message.tool_result.clone().unwrap_or_default(),
                            handler: handlers.on_copy_code.clone(),
                            blocked: None,
                            lit: handlers.copied_flash.as_deref().is_some_and(|flash| {
                                flash == format!("{}:output-copy", message.id)
                            }),
                        }],
                    },
                    handlers.on_toggle_disclosure.clone(),
                    handlers.prose.clone(),
                ))
            })
            .into_any_element(),
    )
}

pub(in crate::views::chat) const READING_PX: f32 = 840.0;

fn turn_frame(theme: Theme, row: &RowState, child: AnyElement) -> AnyElement {
    let number = row.place.number;
    let show_number = row.place.opens && number > 0;
    let label = format!("{number:02}");
    let gap_top = if row.metrics.rail < 30. { 37. } else { 48. };
    div()
        .w_full()
        .flex()
        .flex_row()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(READING_PX))
                .flex()
                .flex_col()
                .when_some(row.kicker.clone(), |el, kicker| {
                    el.child(
                        div()
                            .mb(px(24.))
                            .ml(px(row.metrics.rail + row.metrics.gap))
                            .font_family(FONT_SANS)
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(kicker),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_stretch()
                        .gap(px(row.metrics.gap))
                        .when(row.place.opens && number > 1, |el| el.mt(px(gap_top)))
                        .child(
                            div()
                                .w(px(row.metrics.rail))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .when(show_number, |el| {
                                    el.child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(if row.metrics.rail < 30. {
                                                10.
                                            } else {
                                                12.
                                            }))
                                            .line_height(px(24.))
                                            .text_color(theme.brand)
                                            .child(label),
                                    )
                                })
                                .child(
                                    div()
                                        .w(px(1.))
                                        .flex_1()
                                        .min_h(px(12.))
                                        .mt(px(if show_number { 8. } else { 0. }))
                                        .bg(theme.border),
                                ),
                        )
                        .child(div().flex_1().min_w_0().child(child)),
                ),
        )
        .into_any_element()
}

pub(in crate::views::chat) fn drawn_text(
    prose: &Option<ProseHost>,
    id: impl Into<gpui::SharedString>,
    text: impl Into<gpui::SharedString>,
) -> AnyElement {
    let text = text.into();
    let Some(host) = prose.clone() else {
        return text.into_any_element();
    };
    if !text.contains('\n') {
        return selectable_text(id, text, host).into_any_element();
    }
    let id = id.into();
    let mut origin = 0usize;
    let mut rows = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            origin += 1;
        }
        rows.push(
            selectable_line(
                id.clone(),
                text.clone(),
                origin,
                line.to_string(),
                host.clone(),
            )
            .into_any_element(),
        );
        origin += line.len();
    }
    div().flex().flex_col().children(rows).into_any_element()
}

#[cfg(test)]
pub(in crate::views::chat) fn line_color_spans(
    line: &str,
    lang: &str,
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, Hsla)> {
    highlight_line_spans(line, lang, palette)
}
