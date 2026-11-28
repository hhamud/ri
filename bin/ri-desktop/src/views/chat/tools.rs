use super::*;

/// The verb for a tool call, in sans. Verbs are for people, so they are words;
/// targets are machine text and get mono. Mirrors ri-web's `TOOL_LABELS`.
fn tool_verb(name: &str) -> String {
    match name {
        "search" | "find" | "grep" => "Searched codebase",
        "read" => "Read",
        "write" => "Wrote",
        "edit" => "Edited",
        "bash" | "sandbox" => "Ran command",
        "web_search" => "Searched web",
        "web_fetch" | "fetch_webpage" => "Fetched page",
        "apply_changeset" => "Applied changes",
        "artifact" => "Artifact",
        other => other,
    }
    .to_string()
}

/// What the call acted on: a path if the server supplied one, else the command,
/// else the raw arguments.
pub fn tool_target(message: &Message) -> String {
    if let Some(path) = message
        .tool_presentation
        .as_ref()
        .and_then(|p| p.file_path.as_ref())
    {
        return path.clone();
    }
    if let Some(command) = message.tool_args.as_deref().and_then(command_from_args) {
        return command;
    }
    message
        .tool_args
        .as_deref()
        .map(collapse_ws)
        .unwrap_or_default()
}

/// `{"command": "cargo test"}` -> `cargo test`.
///
/// Deliberately narrow: it understands the one shape the bash tool sends and
/// returns `None` for anything else, rather than guessing at a display string.
fn command_from_args(raw: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct BashArgs {
        command: String,
    }
    let args: BashArgs = serde_json::from_str(raw).ok()?;
    let command = collapse_ws(&args.command);
    (!command.is_empty()).then_some(command)
}

/// One line, however the input was wrapped.
fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Characters of tool output shown before the well collapses.
///
/// The old code truncated at 2,000 with no sign that anything had been cut, which
/// is the failure this replaces: output that silently stops is worse than output
/// that admits it is long.
const WELL_PREVIEW_CHARS: usize = 1_600;

/// A tool's output, in a sunken well with its own label.
///
/// The label is what separates it from the model's prose, which is otherwise just
/// text on screen. `full` comes from a second disclosure key, so opening a panel
/// and expanding a long output stay separate decisions.
/// One tool result: what to show, and whether the reader expanded it.
pub(in crate::views::chat) struct OutputWell {
    pub(in crate::views::chat) key: String,
    pub(in crate::views::chat) is_error: bool,
    pub(in crate::views::chat) text: String,
    pub(in crate::views::chat) full: bool,
    pub(in crate::views::chat) streaming: bool,
    pub(in crate::views::chat) spec: OutputHighlightSpec,
    /// What the call did, beside the label: `Failed · 1.4s`.
    pub(in crate::views::chat) status: Option<String>,
    /// What the reader cannot see from the output alone: the sandbox's own
    /// verdict, or how many files the call left changed.
    pub(in crate::views::chat) footer: Option<String>,
    pub(in crate::views::chat) actions: Vec<WellAction>,
}

/// One button in the well's header.
pub(in crate::views::chat) struct WellAction {
    /// Element id, and the key the copy flash is compared against.
    pub(in crate::views::chat) key: String,
    pub(in crate::views::chat) label: &'static str,
    /// Shown instead of the label while this control's flash is lit.
    pub(in crate::views::chat) flash: Option<&'static str>,
    /// The payload handed to the handler: the text to copy, or the message id.
    pub(in crate::views::chat) payload: String,
    pub(in crate::views::chat) handler: CopyCodeHandler,
    /// Set when the action cannot run yet; the button stays visible, dims, and
    /// says why in place of a click.
    pub(in crate::views::chat) blocked: Option<&'static str>,
    pub(in crate::views::chat) lit: bool,
}

/// Facts the well can state about a failure without inventing an exit code the
/// protocol never carried: the cage's own verdict, and whether anything changed.
pub(in crate::views::chat) fn failure_footer(
    result: &str,
    changed: Option<(usize, usize)>,
) -> String {
    let verdict = if result.contains("execution timed out") {
        "Timed out"
    } else if result.contains("blocked by the session policy") {
        "Blocked by the session policy"
    } else {
        "Failed"
    };
    match changed {
        None => format!("{verdict} · no files changed"),
        Some((added, removed)) => {
            let counts = count_pair(added, removed);
            // A binary diff has no countable lines. It still changed a file, so
            // the footer keeps the verdict and states no counts rather than
            // printing `+0 −0` or claiming nothing happened.
            if counts.is_empty() {
                verdict.to_string()
            } else {
                format!("{verdict} · {counts}")
            }
        }
    }
}

/// Tools whose call can be asked for again. A write is not on the list: replaying
/// one would change the workspace a second time for a second failure.
pub(in crate::views::chat) fn can_replay(tool: Option<&str>) -> bool {
    matches!(
        tool.unwrap_or(""),
        "bash"
            | "sandbox"
            | "read"
            | "search"
            | "find"
            | "grep"
            | "web_search"
            | "web_fetch"
            | "fetch_webpage"
    )
}

pub(in crate::views::chat) fn output_well(
    theme: Theme,
    _frost: Frost,
    well: OutputWell,
    on_toggle: MessageAction,
    prose: Option<ProseHost>,
) -> impl IntoElement {
    let OutputWell {
        key,
        is_error,
        text,
        full,
        streaming,
        spec,
        status,
        footer,
        actions,
    } = well;
    let chars = text.chars().count();
    let approx_visual_lines: usize = text
        .lines()
        .map(|l| l.len().div_ceil(72).max(1))
        .sum::<usize>()
        .max(1);
    let capped = chars > WELL_PREVIEW_CHARS || approx_visual_lines > 10;
    let shown = if full || chars <= WELL_PREVIEW_CHARS {
        text
    } else {
        truncate(&text, WELL_PREVIEW_CHARS)
    };
    let cached = cached_tool_output(&shown, spec, streaming);
    let base_color = if is_error && !cached.has_spans() {
        theme.destructive
    } else {
        theme.foreground
    };
    let well_bg = if is_error {
        theme.danger_bg
    } else {
        theme.code_bg
    };

    div()
        .w_full()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(if is_error {
            theme.destructive
        } else {
            theme.border
        })
        .bg(well_bg)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(micro_label(
                    theme,
                    if is_error { "Error" } else { "Output" },
                ))
                .when_some(spec.badge(), |el, badge| {
                    el.child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(theme.faint)
                            .child(badge),
                    )
                })
                .when_some(status.clone(), |el, status| {
                    el.child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                })
                .child(div().flex_1())
                .children(actions.into_iter().map(|action| well_action(theme, action)))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(9.5))
                        .text_color(theme.muted_foreground)
                        .child(format!("{} chars", super::composer::fmt_tokens(chars))),
                ),
        )
        .when_some(footer.clone(), |el, footer| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .child(footer),
            )
        })
        .child(
            div()
                // Collapsed is capped; expanded is not. A cap that survived the
                // expansion would make "Show all" a lie - the button would reveal
                // more, but still stop short, and the reader would have no way to
                // tell. The collapsed text is also truncated to a bounded number
                // of characters, because GPUI shapes everything it is given and a
                // capped well would otherwise shape tens of thousands of hidden
                // characters every frame. Relative is the default position, so
                // this wrapper is already the context the fade anchors to.
                .when(!full, |el| el.max_h(px(200.)).overflow_hidden())
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_xs()
                        .text_color(base_color)
                        .child(highlighted_output_body(
                            theme,
                            &prose,
                            format!("{key}-body"),
                            &cached,
                        )),
                )
                // The fade is the well admitting it is capped: text dissolves into
                // the well's own tint at the bottom edge, so the reader sees there
                // is more before reaching for "Show all".
                .when(capped && !full, |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(48.))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(well_bg.opacity(0.), 0.),
                                linear_color_stop(well_bg, 1.),
                            )),
                    )
                }),
        )
        // Only offered when something was actually withheld.
        .when(capped, |el| {
            el.child(
                div()
                    .id(format!("well-more-{key}"))
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(theme.muted_foreground)
                    .on_click({
                        let cb = on_toggle.clone();
                        let key = key.clone();
                        move |e, w, cx| cb(key.clone(), e, w, cx)
                    })
                    .child(if full {
                        "Collapse".to_string()
                    } else {
                        format!("Show all {}", super::composer::fmt_tokens(chars))
                    }),
            )
        })
}

/// One action in a well header: focusable, named for a screen reader, dimmed
/// with its reason instead of removed when it cannot run.
fn well_action(theme: Theme, action: WellAction) -> AnyElement {
    let WellAction {
        key,
        label,
        flash,
        payload,
        handler,
        blocked,
        lit,
    } = action;
    let text = match (lit, flash) {
        (true, Some(flash)) => flash,
        _ => label,
    };
    let reason = blocked;
    let call_key = key.clone();
    div()
        .id(format!("well-action-{key}"))
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .font_family(FONT_SANS)
        .text_size(px(10.5))
        .cursor_pointer()
        .text_color(if reason.is_some() {
            theme.border
        } else if lit {
            theme.success
        } else {
            theme.muted_foreground
        })
        .hover(|style| style.bg(theme.secondary).text_color(theme.foreground))
        .on_click(move |event, window, cx| {
            if reason.is_some() {
                return;
            }
            cx.stop_propagation();
            handler(call_key.clone(), payload.clone(), event, window, cx);
        })
        .child(text)
        .when_some(reason, |el, reason| {
            el.child(
                div()
                    .ml(px(4.))
                    .text_color(theme.border)
                    .child(format!("({reason})")),
            )
        })
        .into_any_element()
}

/// Title and note for one work-log step.
///
/// A file edit is "Edited chat.rs". A command stays "Ran command" with the
/// command as the note. Taking the last path segment of the command treats
/// `>/dev/null` as a file named null.
pub fn tool_heading(message: &Message) -> (String, String) {
    let verb = tool_verb(message.tool_name.as_deref().unwrap_or("tool"));
    let file_path = message
        .tool_presentation
        .as_ref()
        .and_then(|presentation| presentation.file_path.clone());
    let command = message.tool_args.as_deref().and_then(command_from_args);
    let diff = message
        .tool_presentation
        .as_ref()
        .and_then(|presentation| presentation.diff.as_deref())
        .filter(|diff| !diff.trim().is_empty());
    let title = if let Some(path) = file_path.as_deref() {
        let name = path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(path);
        format!("{verb} {name}")
    } else {
        verb
    };
    let note = if let Some(diff) = diff {
        let (added, removed) = diff_stat(diff);
        format!("+{added} −{removed}")
    } else if let Some(command) = command {
        command
    } else if let Some(path) = file_path {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path.as_str());
        if path.as_str() == name {
            String::new()
        } else {
            path
        }
    } else {
        message
            .tool_args
            .as_deref()
            .map(collapse_ws)
            .filter(|text| !text.is_empty())
            .unwrap_or_default()
    };
    (title, note)
}

/// One work-log step: a mark, a title, an optional note, and output when there is some.
pub(in crate::views::chat) fn tool_panel(
    theme: Theme,
    frost: Frost,
    message: &Message,
    opened: bool,
    output_full: bool,
    failed: bool,
    handlers: MessageHandlers,
) -> impl IntoElement {
    let id = message.id.clone();
    let status = message.tool_status;
    // A call that is still running, or that failed, opens itself: those are the two
    // cases where the output is the thing you came for.
    let open = opened || status == Some(ToolStatus::Running) || failed;
    let result = message.tool_result.clone().unwrap_or_default();
    let has_result = !result.trim().is_empty();
    let diff_text = message
        .tool_presentation
        .as_ref()
        .and_then(|p| p.diff.clone())
        .unwrap_or_default();
    let has_diff = !diff_text.trim().is_empty();

    let (title, note) = tool_heading(message);
    let mark = if failed {
        "!"
    } else if status == Some(ToolStatus::Running) {
        "◇"
    } else {
        "✓"
    };
    let mark_color = if failed {
        theme.destructive
    } else if status == Some(ToolStatus::Running) {
        theme.brand
    } else {
        theme.success
    };
    let is_shell_tool = matches!(message.tool_name.as_deref(), Some("bash" | "sandbox"));
    let is_full_host =
        handlers.session_access_mode == ri_sdk::protocol::SessionAccessMode::FullHost;
    let is_sandbox_denial = failed
        && is_shell_tool
        && !is_full_host
        && (result.contains("[ri-cage] command blocked")
            || result.contains("Operation not permitted")
            || result.contains("Permission denied"));
    let header = div()
        .id(format!("tool-head-{id}"))
        .w_full()
        .min_w_0()
        .mt(px(12.))
        .flex()
        .gap(px(6.))
        .child(
            div()
                .w(px(17.))
                .flex_shrink_0()
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .text_color(mark_color)
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .font_family(FONT_SANS)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.))
                                .text_color(theme.foreground)
                                .child(title),
                        )
                        .when(is_shell_tool && is_full_host, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(3.))
                                    .bg(theme.destructive.opacity(0.16))
                                    .border_1()
                                    .border_color(theme.destructive.opacity(0.45))
                                    .font_family(FONT_MONO)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(9.))
                                    .text_color(theme.destructive)
                                    .child("UNRESTRICTED"),
                            )
                        })
                        .child(div().flex().gap_2().flex_shrink_0().when(has_diff, |el| {
                            el.child(
                                div()
                                    .id(format!("review-{id}"))
                                    .font_family(FONT_SANS)
                                    .text_size(px(11.))
                                    .text_color(theme.muted_foreground)
                                    .cursor_pointer()
                                    .hover(|style| style.text_color(theme.foreground))
                                    .on_click({
                                        let cb = handlers.on_review.clone();
                                        move |event, window, cx| cb(event, window, cx)
                                    })
                                    .child("Open diff"),
                            )
                        })),
                )
                .when(!note.is_empty(), |el| {
                    el.child(
                        div()
                            .mt(px(3.))
                            .font_family(FONT_SANS)
                            .text_size(px(12.))
                            .line_height(relative(1.45))
                            .text_color(theme.muted_foreground)
                            .child(drawn_text(&handlers.prose, format!("{id}-note"), note)),
                    )
                }),
        );

    div()
        .id(format!("step-{id}"))
        .flex()
        .flex_col()
        .child(header)
        .when(open && has_result, |el| {
            let well_key = format!("{id}:output");
            let mut actions = Vec::new();
            let copy_key = format!("{well_key}-copy");
            actions.push(WellAction {
                key: copy_key.clone(),
                label: "Copy output",
                flash: Some("Copied"),
                payload: result.clone(),
                handler: handlers.on_copy_code.clone(),
                blocked: None,
                lit: handlers.copied_flash.as_deref() == Some(copy_key.as_str()),
            });
            if failed {
                let blocked = if !handlers.idle {
                    Some("waiting for this run")
                } else if !can_replay(message.tool_name.as_deref()) {
                    Some("not replayable")
                } else {
                    None
                };
                actions.push(WellAction {
                    key: format!("{well_key}-retry"),
                    label: "Retry",
                    flash: None,
                    payload: id.clone(),
                    handler: {
                        let retry = handlers.on_retry_tool.clone();
                        Rc::new(move |_key: String, payload: String, e, w, cx| {
                            retry(payload, e, w, cx)
                        })
                    },
                    blocked,
                    lit: false,
                });
            }
            let status = failed.then(|| match message.duration_ms.filter(|ms| *ms > 0) {
                Some(ms) => format!("Failed · {}", format_work_duration(ms)),
                None => "Failed".to_string(),
            });
            let changed = message
                .tool_presentation
                .as_ref()
                .and_then(|p| p.diff.as_deref())
                .filter(|diff| !diff.trim().is_empty())
                .map(diff_stat);
            let footer = failed.then(|| failure_footer(&result, changed));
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
            let streaming = message.tool_status == Some(ToolStatus::Running);
            el.child(div().mt(px(7.)).child(output_well(
                theme,
                frost,
                OutputWell {
                    key: well_key,
                    is_error: failed,
                    text: result,
                    full: output_full,
                    streaming,
                    spec,
                    status,
                    footer,
                    actions,
                },
                handlers.on_toggle_disclosure.clone(),
                handlers.prose.clone(),
            )))
            .when(is_sandbox_denial, |el| {
                el.child(
                    div()
                        .id(format!("cage-recovery-{id}"))
                        .mt(px(6.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .bg(theme.warning.opacity(0.1))
                        .border_1()
                        .border_color(theme.warning.opacity(0.38))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .font_family(FONT_SANS)
                        .text_size(px(11.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(theme.foreground)
                                .child("Blocked by Workspace Cage."),
                        )
                        .child(
                            div()
                                .id(format!("cage-recovery-custom-{id}"))
                                .flex_shrink_0()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.warning.opacity(0.55))
                                .bg(theme.warning.opacity(0.14))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.warning)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.88))
                                .on_click({
                                    let cb = handlers.on_open_access_custom.clone();
                                    move |e, w, cx| cb(e, w, cx)
                                })
                                .child("Grant specific folders…"),
                        )
                        .when(handlers.allow_unrestricted_host, |el| {
                            el.child(
                                div()
                                    .id(format!("cage-recovery-host-{id}"))
                                    .flex_shrink_0()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(theme.destructive.opacity(0.6))
                                    .bg(theme.destructive.opacity(0.16))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.destructive)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.88))
                                    .on_click({
                                        let cb = handlers.on_open_access_host.clone();
                                        move |e, w, cx| cb(e, w, cx)
                                    })
                                    .child("⚡ Unlock Full Computer…"),
                            )
                        }),
                )
            })
        })
}
