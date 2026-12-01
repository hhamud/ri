use super::*;

/// What a run of tool calls adds up to.
///
/// This is the information you would otherwise have to read every row to get,
/// which is the whole reason a run collapses: in a 10,000-message session the unit
/// you scan by is the run, not the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunSummary {
    pub actions: usize,
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    pub ms: u64,
}

impl RunSummary {
    /// `6 actions · 2 files changed · +82 −17 · 41s`, minus whatever is zero.
    pub fn line(&self) -> String {
        use std::fmt::Write;
        let mut out = String::with_capacity(64);
        let _ = write!(
            out,
            "{} action{}",
            self.actions,
            if self.actions == 1 { "" } else { "s" }
        );
        if self.files > 0 {
            let _ = write!(
                out,
                "  ·  {} file{} changed",
                self.files,
                if self.files == 1 { "" } else { "s" }
            );
        }
        if self.added > 0 || self.removed > 0 {
            let _ = write!(out, "  ·  {}", count_pair(self.added, self.removed));
        }
        if self.ms > 0 {
            out.push_str("  ·  ");
            write_seconds(&mut out, self.ms);
        }
        out
    }
}

fn write_seconds(out: &mut String, ms: u64) {
    use std::fmt::Write;
    if ms < 1000 {
        let _ = write!(out, "{ms}ms");
    } else {
        let _ = write!(out, "{:.1}s", ms as f64 / 1000.0);
    }
}

/// Work-log duration the way the proposal writes it: `41s`, `2s`, or `840ms`.
pub(in crate::views::chat) fn format_work_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{}s", (ms + 500) / 1000)
    }
}

/// `+a −b` for a unified diff.
///
/// Skips the `+++`/`---` file headers, which are not changes; counting them would
/// report every changed file as gaining and losing a line.
pub fn diff_stat(diff: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// The sides of a change that happened: `(Some("+3"), None)` for a file that
/// only gained lines.
///
/// A zero side is not stated. `+0 −0` reads as "this file changed by no lines",
/// which is either nothing to report or a change the call never measured.
pub fn count_sides(added: usize, removed: usize) -> (Option<String>, Option<String>) {
    (
        (added > 0).then(|| format!("+{added}")),
        (removed > 0).then(|| format!("−{removed}")),
    )
}

/// `+3 −1`, `+3`, `−1`, or nothing — whichever of [`count_sides`] happened.
pub fn count_pair(added: usize, removed: usize) -> String {
    match count_sides(added, removed) {
        (Some(added), Some(removed)) => format!("{added} {removed}"),
        (Some(added), None) => added,
        (None, Some(removed)) => removed,
        (None, None) => String::new(),
    }
}

/// The one file a call changed, if it changed one: `(path, added, removed)`.
///
/// A `read` reports the path it read and no diff. Treating that path as a
/// change drew a "Files changed" panel over a run that read three files and
/// edited none, one row per file with `+0 −0` beside it. A change is a diff
/// with lines on one side or the other; a path on its own states nothing.
pub(in crate::views::chat) fn changed_file(
    presentation: &ri_sdk::tool::ToolPresentation,
) -> Option<(&str, usize, usize)> {
    let path = presentation.file_path.as_deref()?;
    let (added, removed) = presentation
        .diff
        .as_deref()
        .map(diff_stat)
        .unwrap_or((0, 0));
    (added > 0 || removed > 0).then_some((path, added, removed))
}

/// Roll a run's calls into one line.
pub fn run_summary(run: &[Message]) -> RunSummary {
    let mut summary = RunSummary {
        actions: run.len(),
        ..Default::default()
    };
    let mut paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for message in run {
        if let Some(presentation) = message.tool_presentation.as_ref()
            && let Some((path, added, removed)) = changed_file(presentation)
        {
            paths.insert(path);
            summary.added += added;
            summary.removed += removed;
        }
        summary.ms += message.duration_ms.unwrap_or(0);
    }
    summary.files = paths.len();
    summary
}

fn cap_diff_excerpt(diff: &str) -> String {
    let mut capped = String::with_capacity(diff.len().min(1024));
    for (idx, line) in diff.lines().take(40).enumerate() {
        if idx > 0 {
            capped.push('\n');
        }
        capped.push_str(line);
    }
    capped
}

/// Single-pass summary + distinct file stats + capped diff excerpt for a tool run.
pub(in crate::views::chat) fn run_stats_and_files(
    run: &[Message],
) -> (
    RunSummary,
    Vec<FileStat>,
    Option<(gpui::SharedString, gpui::SharedString)>,
) {
    let mut summary = RunSummary {
        actions: run.len(),
        ..Default::default()
    };
    let mut files: Vec<FileStat> = Vec::new();
    let mut by_path: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut excerpt: Option<(gpui::SharedString, gpui::SharedString)> = None;
    for message in run {
        summary.ms += message.duration_ms.unwrap_or(0);
        let Some(presentation) = message.tool_presentation.as_ref() else {
            continue;
        };
        if excerpt.is_none()
            && let Some(diff) = presentation
                .diff
                .as_deref()
                .filter(|diff| !diff.trim().is_empty())
            && let Some(path) = presentation.file_path.as_deref()
        {
            excerpt = Some((path.to_string().into(), cap_diff_excerpt(diff).into()));
        }
        let Some((path, added, removed)) = changed_file(presentation) else {
            continue;
        };
        summary.added += added;
        summary.removed += removed;
        if let Some(&idx) = by_path.get(path) {
            files[idx].added += added;
            files[idx].removed += removed;
        } else {
            let idx = files.len();
            by_path.insert(path, idx);
            files.push(FileStat {
                path: path.to_string(),
                added,
                removed,
            });
        }
    }
    summary.files = files.len();
    (summary, files, excerpt)
}

/// Distinct paths a run changed, plus the first diff capped for the answer panel.
pub fn run_files(run: &[Message]) -> (Vec<FileStat>, Option<(String, String)>) {
    let mut files: Vec<FileStat> = Vec::new();
    let mut by_path: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut excerpt = None;
    for message in run {
        let Some(presentation) = message.tool_presentation.as_ref() else {
            continue;
        };
        if excerpt.is_none()
            && let Some(diff) = presentation
                .diff
                .as_deref()
                .filter(|diff| !diff.trim().is_empty())
            && let Some(path) = presentation.file_path.as_deref()
        {
            excerpt = Some((path.to_string(), cap_diff_excerpt(diff)));
        }
        let Some((path, added, removed)) = changed_file(presentation) else {
            continue;
        };
        if let Some(&idx) = by_path.get(path) {
            files[idx].added += added;
            files[idx].removed += removed;
        } else {
            let idx = files.len();
            by_path.insert(path, idx);
            files.push(FileStat {
                path: path.to_string(),
                added,
                removed,
            });
        }
    }
    (files, excerpt)
}

/// What a row needs to know beyond its own message.
#[derive(Debug, Clone, Default)]
pub struct RowState {
    /// The reader opened this row's disclosure (reasoning, or a tool's output).
    pub expanded: bool,
    /// The reader expanded a long output within its well.
    pub output_full: bool,
    /// A hairline opens each turn: true on a user message that is not the first.
    pub turn_rule: bool,
    /// Set when this message is part of a run of tool calls.
    pub run: Option<RunContext>,
    /// Numbered spine position. Default is an unnumbered row.
    pub place: TurnPlace,
    /// The turn's work log is open.
    pub work_open: bool,
    /// The prompt's overflow menu is open.
    pub menu_open: bool,
    /// Files the preceding tool run changed. Drawn under an assistant answer.
    pub files: Rc<Vec<FileStat>>,
    /// Capped diff from that run.
    pub excerpt: Option<(gpui::SharedString, gpui::SharedString)>,
    /// Session kicker, only on the first row so it scrolls with the transcript.
    pub kicker: Option<String>,
    pub metrics: TurnMetrics,
    /// This row's own reasoning, drawn as a step in its own place so a thought
    /// that followed a tool call appears after it. `None` on a row that
    /// produced no thought.
    pub thinking: Option<String>,
    /// The turn's latest reasoning, for the collapsed bar's one-line preview.
    /// Set on the work-log head only, since the head is the only row with a bar.
    pub work_preview: Option<gpui::SharedString>,
    /// This row draws its own thinking step: the log is open and it has one.
    pub paint_thinking: bool,
    /// A tool in this turn failed, so the summary uses the danger color.
    pub work_error: bool,
    /// A tool in this turn is still running, so the bar spins its ring.
    pub work_running: bool,
    /// Tool totals for a work head that is not itself a tool call.
    pub work_summary: RunSummary,
}

/// Precomputed collapsed work-log header metadata for one turn's `work_head` row.
#[derive(Debug, Clone, Default)]
pub struct WorkHeadMeta {
    pub preview: Option<gpui::SharedString>,
    pub errored: bool,
    pub running: bool,
    pub summary: RunSummary,
}

/// Dense O(1) lookup table from message index to precomputed [`WorkHeadMeta`].
#[derive(Debug, Clone, Default)]
pub struct TurnWorkIndex {
    head_ids: Vec<u32>,
    heads: Vec<WorkHeadMeta>,
}

impl TurnWorkIndex {
    pub fn head_at(&self, ix: usize) -> Option<&WorkHeadMeta> {
        let id = *self.head_ids.get(ix)?;
        if id == u32::MAX {
            return None;
        }
        self.heads.get(id as usize)
    }
}

/// Build [`TurnWorkIndex`] once per `messages_revision` instead of scanning
/// up to 400 messages per frame on every visible `work_head` row.
pub fn turn_work_index(messages: &[Message], places: &[TurnPlace]) -> TurnWorkIndex {
    let mut head_ids = vec![u32::MAX; messages.len()];
    let mut heads = Vec::new();
    let mut paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for ix in 0..messages.len() {
        let place = places[ix];
        if !place.work_head {
            continue;
        }
        let head_is_tool = messages[ix].role == MessageRole::Tool;
        let mut latest: Option<&str> = None;
        let mut errored = false;
        let mut running = false;
        let mut summary = RunSummary::default();
        paths.clear();
        let end = messages.len().min(ix + 401);
        for cursor in ix..end {
            if cursor != ix {
                let here = places[cursor];
                if here.opens || (here.number != place.number && here.number > 0) {
                    break;
                }
            }
            let candidate = &messages[cursor];
            if candidate.tool_status == Some(ToolStatus::Error) {
                errored = true;
            }
            if tool_running(candidate) {
                running = true;
            }
            if let Some(text) = candidate.reasoning.as_deref()
                && !text.trim().is_empty()
            {
                latest = Some(text);
            }
            if !head_is_tool && candidate.role == MessageRole::Tool {
                summary.actions += 1;
                summary.ms += candidate.duration_ms.unwrap_or(0);
                if let Some(pres) = candidate.tool_presentation.as_ref()
                    && let Some((path, added, removed)) = changed_file(pres)
                {
                    paths.insert(path);
                    summary.added += added;
                    summary.removed += removed;
                }
            }
        }
        summary.files = paths.len();
        let id = heads.len() as u32;
        head_ids[ix] = id;
        heads.push(WorkHeadMeta {
            preview: latest.map(|s| gpui::SharedString::from(s.to_string())),
            errored,
            running,
            summary,
        });
    }
    TurnWorkIndex { head_ids, heads }
}

/// One file a run of tool calls changed, summed across every call that named it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileStat {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

/// Where a message sits within a run of consecutive tool calls.
#[derive(Debug, Clone)]
pub struct RunContext {
    /// This message begins the run, so it carries the summary and the lamp.
    pub head: bool,
    pub len: usize,
    pub summary: RunSummary,
    /// The run's head disclosure is open. Each call still renders its own row.
    pub open: bool,
    /// Distinct paths the run edited, in first-seen order.
    pub files: Rc<Vec<FileStat>>,
    /// First diff in the run, capped, for the answer's code panel.
    pub excerpt: Option<(gpui::SharedString, gpui::SharedString)>,
}

/// Where a message sits in the numbered turn spine.
///
/// A turn opens on a user prompt and runs until the next one. The work log is
/// one disclosure for every tool call and thought in that span. Computed once
/// per transcript length, not once per painted row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnPlace {
    /// 1-based. Zero when the message is not inside a user turn.
    pub number: u32,
    /// This row is the user prompt that opens the turn.
    pub opens: bool,
    /// This row draws the work-log summary.
    pub work_head: bool,
    /// This row is the last piece of machinery in the turn.
    pub work_tail: bool,
    /// A call in the turn is still running or failed, so the log stays open.
    pub forced: bool,
    /// The turn's answer is still streaming.
    pub live: bool,
    /// Assistant prose that leads into a later tool call. The answer is the
    /// last prose that no tool follows. Its call is a work-log step; its prose
    /// is not, and stays on the page while the log is closed.
    pub narration: bool,
}

impl TurnPlace {
    /// A row the closed work log hides. Machinery folds away — a tool call, or
    /// a row that says nothing of its own. Prose does not: a turn that keeps
    /// working must not erase what it already said on its way to the call.
    pub fn folds_into_log(&self, role: MessageRole, has_prose: bool) -> bool {
        !self.work_head && (role == MessageRole::Tool || !has_prose)
    }
}

/// One pass over the messages, marking which turn each belongs to.
pub fn turn_places(messages: &[Message]) -> Vec<TurnPlace> {
    let mut places = vec![TurnPlace::default(); messages.len()];
    let mut number = 0u32;
    let mut index = 0;
    while index < messages.len() {
        if !is_user_turn(&messages[index]) {
            index += 1;
            continue;
        }
        number += 1;
        places[index].number = number;
        places[index].opens = true;
        let start = index + 1;
        let mut end = start;
        while end < messages.len() && !is_user_turn(&messages[end]) {
            end += 1;
        }
        // Compute the last tool call in the turn once so narration checks are
        // O(1) instead of rescanning the remainder of the turn per message.
        let last_tool = (start..end)
            .rev()
            .find(|&i| messages[i].role == MessageRole::Tool);
        let mut head = None;
        let mut tail = None;
        let mut forced = false;
        for cursor in start..end {
            places[cursor].number = number;
            let message = &messages[cursor];
            let narration = last_tool.is_some_and(|lt| cursor < lt)
                && message.role == MessageRole::Assistant
                && !message.content.trim().is_empty();
            places[cursor].narration = narration;
            if is_work(message) || narration {
                if head.is_none() {
                    head = Some(cursor);
                }
                tail = Some(cursor);
            }
            if message.role == MessageRole::Tool && run_forced_open(message) {
                forced = true;
            }
        }
        if let Some(head) = head {
            places[head].work_head = true;
        }
        if let Some(tail) = tail {
            places[tail].work_tail = true;
        }
        if forced {
            for cursor in start..end {
                if is_work(&messages[cursor]) || places[cursor].narration {
                    places[cursor].forced = true;
                }
            }
        }
        index = end;
    }
    places
}

pub(in crate::views::chat) fn is_user_turn(message: &Message) -> bool {
    message.role == MessageRole::User
        && message.entry_type != Some(ri_sdk::message::EntryKind::Annotation)
}

fn is_work(message: &Message) -> bool {
    message.role == MessageRole::Tool
        || message
            .reasoning
            .as_ref()
            .is_some_and(|reasoning| !reasoning.trim().is_empty())
}

/// A micro-label: the one typographic device used throughout for machine-adjacent
/// text. Mono, uppercase, tracked, dimmed.
pub fn micro_label(theme: Theme, text: &str) -> impl IntoElement {
    div()
        .font_family(FONT_MONO)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(9.5))
        .text_color(theme.muted_foreground)
        .child(text.to_uppercase())
}

/// A turn opens at a user message, except the very first. An annotation is a user
/// message in the model but not a turn in the conversation, so it gets no rule -
/// drawing one would cut the transcript at a place where nothing was said.
pub fn is_turn_start(ix: usize, message: &Message) -> bool {
    ix > 0
        && message.role == MessageRole::User
        && message.entry_type != Some(ri_sdk::message::EntryKind::Annotation)
}

/// The annotation row: a wand in a small well of chrome, "Revised", and a count
/// pill on the accent. Mono and uppercase like every other machine-adjacent
/// label, but on a fill so the count reads as a badge rather than as text.
pub(in crate::views::chat) fn annotation_row(
    theme: Theme,
    frost: Frost,
    count: usize,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .my_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded_md()
                .bg(theme.surface_chrome(frost))
                .child(icon_at(Icon::Wand2, ICON_SM).text_color(theme.muted_foreground)),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Revised"),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(9.5))
                .bg(theme.accent)
                .text_color(theme.muted_foreground)
                .rounded_full()
                .px(px(7.))
                .py(px(3.5))
                .child(format!(
                    "{} CHANGE{}",
                    count,
                    if count == 1 { "" } else { "S" }
                )),
        )
}

/// The compaction divider: the fold the engine made by itself, stated in one
/// line between two hairlines.
///
/// It is a fact about context, not a turn: no prose mark, no copy control, and
/// nothing to click. The label and the numbers are the whole row, so a
/// transcript that starts mid-conversation explains itself without looking like
/// something the model said.
pub(in crate::views::chat) fn compaction_row(
    theme: Theme,
    frost: Frost,
    content: String,
    id: String,
    prose: Option<ProseHost>,
) -> impl IntoElement {
    div()
        .id(format!("compaction-{id}"))
        .debug_selector({
            let selector = format!("compaction-divider-{id}");
            move || selector.clone()
        })
        .w_full()
        .my(px(14.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().flex_1().h(px(1.)).bg(theme.border))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded_full()
                .bg(theme.surface_chrome(frost))
                .px(px(9.))
                .py(px(4.))
                .child(
                    icon_at(Icon::Archive, ICON_SM)
                        .text_color(theme.muted_foreground)
                        .flex_shrink_0(),
                )
                .child(div().flex_shrink_0().child(micro_label(theme, "Context")))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(FONT_SANS)
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(drawn_text(&prose, format!("{id}-compacted"), content)),
                ),
        )
        .child(div().flex_1().h(px(1.)).bg(theme.border))
}

/// One line of reasoning, whitespace-collapsed and bounded.
///
/// Streams tokens directly into a single bounded `String` so a 30 KB chain of
/// thought stops after `REASONING_PREVIEW_CHARS` chars without allocating an
/// intermediate word `Vec` or full joined copy.
pub fn reasoning_preview(reasoning: &str) -> String {
    let mut out = String::with_capacity(REASONING_PREVIEW_CHARS);
    let mut chars = 0usize;
    for word in reasoning.split_whitespace() {
        if chars >= REASONING_PREVIEW_CHARS {
            break;
        }
        if chars > 0 {
            out.push(' ');
            chars += 1;
            if chars >= REASONING_PREVIEW_CHARS {
                break;
            }
        }
        for ch in word.chars() {
            if chars >= REASONING_PREVIEW_CHARS {
                break;
            }
            out.push(ch);
            chars += 1;
        }
    }
    out
}

/// Cap on the collapsed preview. Short enough to read at a glance in a list of
/// them, long enough to recognise which chain it is.
pub(in crate::views::chat) const REASONING_PREVIEW_CHARS: usize = 120;

pub(in crate::views::chat) fn truncate(s: &str, max: usize) -> String {
    let Some((end, _)) = s.char_indices().nth(max) else {
        return s.to_string();
    };
    format!("{}…", &s[..end])
}
