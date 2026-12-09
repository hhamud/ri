use crate::callbacks::{
    ClickHandler, CopyCodeHandler, EditHandler, ModelHandler, OutsidePress, PathsHandler,
    QuedMoveHandler, SessionAccessHandler, StrHandler, ThinkingHandler,
};
#[cfg(test)]
use std::ops::Range;
use std::rc::Rc;

use chrono::{DateTime, Local};
#[cfg(test)]
use gpui::Hsla;
use gpui::{
    AnyElement, App, ClickEvent, CursorStyle, Entity, FontWeight, InteractiveElement, IntoElement,
    ListState, ParentElement, Render, Role, ScrollHandle, StatefulInteractiveElement, Styled,
    Window, div, linear_color_stop, linear_gradient, prelude::*, px, relative,
};

use crate::components::{
    ICON_SM, ICON_XS, Icon, ProseHost, TextInput, icon_at, selectable_line, selectable_text,
};
use crate::markdown::{MdBlock, md_blocks};
use crate::state::{AppState, Message, MessageRole, SessionState, ToolStatus};
use crate::theme::{
    EXECUTION_PANEL_RESIZE_HANDLE, FONT_MONO, FONT_SANS, Frost, SyntaxPalette, Theme,
};
#[cfg(test)]
use crate::views::diff::{diff_row_numbers, hunk_starts};

#[derive(Clone)]
pub struct HeaderHandlers {
    pub on_toggle: ClickHandler,
    pub on_theme: ClickHandler,
    pub on_home: ClickHandler,
    pub on_new: ClickHandler,
    pub on_files: ClickHandler,
    pub on_search: ClickHandler,
    pub on_settings: ClickHandler,
    pub on_more: ClickHandler,
    pub on_export: ClickHandler,
    pub on_zed: ClickHandler,
    pub on_artifact: ClickHandler,
    pub on_pdf: ClickHandler,
    pub on_browser: ClickHandler,
    pub on_select_session: StrHandler,
    pub on_access_menu: ClickHandler,
    pub on_undo_latest: ClickHandler,
    pub on_redo_latest: ClickHandler,
    pub on_open_undo_history: ClickHandler,
    pub on_press_away: OutsidePress,
}

pub type MessageAction = StrHandler;

#[derive(Clone)]
pub struct MessageHandlers {
    pub on_copy: StrHandler,
    pub on_copy_code: CopyCodeHandler,
    pub copied_flash: Option<String>,
    pub on_retry_tool: StrHandler,
    pub idle: bool,
    pub on_fork: StrHandler,
    pub on_edit: EditHandler,
    pub on_remove: StrHandler,
    pub on_review: ClickHandler,
    pub on_toggle_disclosure: MessageAction,
    pub prose: Option<ProseHost>,
    pub session_access_mode: ri_sdk::protocol::SessionAccessMode,
    pub allow_unrestricted_host: bool,
    pub on_open_access_custom: ClickHandler,
    pub on_open_access_host: ClickHandler,
}

pub type Disclosure = std::collections::HashSet<String>;

#[derive(Clone)]
pub struct ComposerHandlers {
    pub on_send: ClickHandler,
    pub on_stop: ClickHandler,
    pub on_model_menu: ClickHandler,
    pub on_thinking_menu: ClickHandler,
    pub on_select_model: ModelHandler,
    pub model_filter: Entity<TextInput>,
    pub model_menu_scroll: ScrollHandle,
    pub on_clear_model_query: ClickHandler,
    pub on_manage_providers: ClickHandler,
    pub on_select_thinking: ThinkingHandler,
    pub on_attach: ClickHandler,
    pub on_remove_attachment: StrHandler,
    pub on_clear_attach_error: ClickHandler,
    pub on_drop_paths: PathsHandler,
    pub on_ster_qued: StrHandler,
    pub on_remove_qued: StrHandler,
    pub on_move_qued: QuedMoveHandler,
    pub qued_count: usize,
    pub on_select_skill: StrHandler,
    pub on_clear_skill: ClickHandler,
    pub on_new_skill: ClickHandler,
    pub on_edit_skill: StrHandler,
    pub on_import_skill: ClickHandler,
    pub on_refresh_skill: ClickHandler,
    pub on_access_menu: ClickHandler,
    pub on_set_access_draft: SessionAccessHandler,
    pub on_apply_access: SessionAccessHandler,
    pub on_relock_access: ClickHandler,
    pub on_add_access_rule: ClickHandler,
    pub on_open_dev_settings: ClickHandler,
    pub access_rule_path_input: Entity<TextInput>,
    pub on_press_away: OutsidePress,
}

mod bubble;
mod composer;
mod execution;
mod header;
mod latest;
mod layout;
mod output_highlight;
mod prompt;
mod rich;
mod tools;
mod turns;
mod worklog;
pub use execution::{
    execution_checklist, execution_checklist_with_plan, execution_panel_resize_handle,
    has_execution_plan, latest_plan,
};

#[cfg(test)]
use bubble::line_color_spans;
pub use bubble::message_bubble;
use bubble::{READING_PX, drawn_text};
pub use composer::{composer_chrome, context_bar, queued_arrow};
pub(crate) use composer::{filtered_models, model_filter_shown, model_row_item_index};
pub use header::{chat_header, host_access_banner, undo_conflict_banner};
pub use latest::{LatestPill, distance_from_tail, latest_pill, latest_pill_button};
pub(crate) use layout::cached_local_now;
use layout::clock;
pub use layout::{
    RunIndex, TurnMetrics, column_side, run_forced_open, run_index, session_kicker,
    session_kicker_for_turns, tool_running, turn_metrics, work_log_open,
};
use output_highlight::{
    OutputHighlightSpec, cached_tool_output, detect_output_spec, highlighted_output_body,
};
use prompt::{PromptBand, answer_head, diff_excerpt, files_changed, prompt_band};
#[cfg(test)]
use rich::highlight_line_spans;
pub(crate) use rich::{
    CachedMarkdown, MarkdownCacheKey, insert_cached_markdown, is_markdown_cached,
    markdown_cache_key, parse_cached_markdown,
};
use rich::{cached_markdown, markdown_block_cached};
use tools::{OutputWell, WellAction, output_well, tool_panel};
pub use tools::{tool_heading, tool_target};
#[cfg(test)]
use turns::REASONING_PREVIEW_CHARS;
pub use turns::{
    FileStat, RowState, RunContext, RunSummary, TurnPlace, TurnWorkIndex, WorkHeadMeta, count_pair,
    diff_stat, is_turn_start, micro_label, reasoning_preview, run_files, run_summary, turn_places,
    turn_work_index,
};
use turns::{
    annotation_row, compaction_row, count_sides, format_work_duration, is_user_turn, truncate,
};
use worklog::{
    WorklogHead, narration_step, thinking_step, work_duration_for, work_headline_for, worklog_bar,
};
pub use worklog::{release_stream_tail, show_thinking_body, streaming_place, work_bar_summary};

const STREAMING_MESSAGE_ID: &str = "streaming";

pub fn streaming_message(session: &SessionState) -> Option<Message> {
    if session.stream_buffer.is_empty() && session.reasoning_buffer.is_empty() {
        return None;
    }
    Some(Message {
        id: STREAMING_MESSAGE_ID.into(),
        role: MessageRole::Assistant,
        content: session.stream_buffer.clone(),
        reasoning: if session.reasoning_buffer.is_empty() {
            None
        } else {
            Some(session.reasoning_buffer.clone())
        },
        timestamp: 0,
        content_blocks: None,
        tool_calls: None,
        tool_name: None,
        tool_status: None,
        tool_args: None,
        tool_result: None,
        tool_presentation: None,
        tool_call_id: None,
        usage: None,
        duration_ms: None,
        model_name: None,
        entry_index: None,
        entry_id: None,
        entry_type: None,
        annotation_notes: None,
        artifact_chip: None,
        mode: None,
    })
}

pub struct RowRenderInput<'a> {
    pub message: &'a Message,
    pub expanded: bool,
    pub output_full: bool,
    pub menu_open: bool,
    pub work_open: bool,
    pub run: Option<RunContext>,
    pub place: TurnPlace,
    pub files: Rc<Vec<FileStat>>,
    pub excerpt: Option<(gpui::SharedString, gpui::SharedString)>,
    pub work_head: Option<WorkHeadMeta>,
}

type RowRenderer = Rc<
    dyn Fn(usize, &mut App, &mut dyn FnMut(RowRenderInput<'_>) -> AnyElement) -> Option<AnyElement>,
>;

pub struct TranscriptAccessors {
    pub with_row: RowRenderer,
}

pub struct ListFrame {
    pub frost: Frost,
    pub width_px: f32,
    pub kicker: String,
    pub observed_width: std::rc::Rc<std::cell::Cell<f32>>,
    pub view: gpui::EntityId,
}

pub fn message_list(
    theme: Theme,
    handlers: MessageHandlers,
    list: ListState,
    item_count: usize,
    accessors: TranscriptAccessors,
    frame: ListFrame,
) -> AnyElement {
    let ListFrame {
        frost,
        width_px,
        kicker,
        observed_width,
        view,
    } = frame;
    if item_count == 0 {
        return div()
            .id("message-list-empty")
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .font_family(FONT_SANS)
            .child("Send a prompt to start this session.")
            .into_any_element();
    }
    let metrics = turn_metrics(width_px);
    div()
        .on_children_prepainted(move |children, _window, cx| {
            let Some(list) = children.first() else {
                return;
            };
            let width = f32::from(list.size.width);
            if width > 0. && (width - observed_width.get()).abs() >= 0.5 {
                observed_width.set(width);
                cx.notify(view);
            }
        })
        .id("message-list")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            gpui::list(list, move |ix, _window, cx| {
                let mut build = |input: RowRenderInput<'_>| {
                    let message = input.message;
                    let turn_rule = is_turn_start(ix, message);
                    let thinking = if input.place.number > 0 && input.work_open {
                        message
                            .reasoning
                            .as_ref()
                            .filter(|text| !text.trim().is_empty())
                            .cloned()
                    } else {
                        None
                    };
                    let paint_thinking = input.place.number > 0
                        && show_thinking_body(input.work_open, thinking.is_some());
                    let (work_preview, work_error, work_running, work_summary) =
                        match input.work_head {
                            Some(meta) => (meta.preview, meta.errored, meta.running, meta.summary),
                            None => (None, false, false, RunSummary::default()),
                        };
                    message_bubble(
                        theme,
                        frost,
                        message,
                        handlers.clone(),
                        RowState {
                            expanded: input.expanded,
                            output_full: input.output_full,
                            turn_rule,
                            run: input.run,
                            place: input.place,
                            work_open: input.work_open,
                            menu_open: input.menu_open,
                            files: input.files,
                            excerpt: input.excerpt,
                            kicker: if ix == 0 { Some(kicker.clone()) } else { None },
                            metrics,
                            thinking,
                            work_preview,
                            paint_thinking,
                            work_error,
                            work_running,
                            work_summary,
                        },
                    )
                    .into_any_element()
                };
                (accessors.with_row)(ix, cx, &mut build).unwrap_or_else(|| div().into_any_element())
            })
            .flex_1()
            .min_h_0()
            .px(px(column_side(width_px)))
            .pt(px(if width_px <= 560. { 25. } else { 36. }))
            .pb(px(54.)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests;

pub fn delegation_banner(theme: Theme, state: &AppState, on_parent: StrHandler) -> AnyElement {
    let Some(parent) = state.active_subagent_parent() else {
        return div().into_any_element();
    };
    let parent_id = parent.session_id.clone();
    let parent_name = parent.name.clone();
    div()
        .id("delegation-banner")
        .debug_selector(|| "delegation-banner".into())
        .mx(px(24.))
        .mt(px(12.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.subtle)
        .flex()
        .items_start()
        .gap(px(8.))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .child(
            icon_at(Icon::GitBranch, ICON_SM)
                .text_color(theme.brand)
                .flex_shrink_0(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Delegated by"),
                        )
                        .child(
                            div()
                                .id("delegation-parent")
                                .debug_selector(|| "delegation-parent".into())
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(theme.brand)
                                .cursor_pointer()
                                .on_click(move |event, window, cx| {
                                    on_parent(parent_id.clone(), event, window, cx)
                                })
                                .child(parent_name),
                        ),
                )
                .child(div().child(
                    "Separate conversation in the same workspace, with the same write access as the main session.",
                )),
        )
        .into_any_element()
}

pub fn connection_retry_status(theme: Theme, state: &AppState) -> AnyElement {
    let Some(status) = state
        .current_session()
        .and_then(|s| s.connection_retry.as_ref())
    else {
        return div().into_any_element();
    };
    div()
        .id("connection-retry-status")
        .px_4()
        .py_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(format!(
            "Reconnecting… attempt {} of {} · {} · retry delay {}s",
            status.attempt,
            status.max_attempts,
            status.reason,
            status.delay_ms / 1000
        ))
        .into_any_element()
}
