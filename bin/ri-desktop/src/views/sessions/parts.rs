use super::*;
use crate::callbacks::ClickHandler;
use chrono::Timelike;

pub(super) struct WorkspaceGroup {
    pub(super) name: String,
    pub(super) path: String,
    pub(super) sessions: Vec<SessionGroup>,
}

/// A parent session and the delegated sessions nested under it.
///
/// A delegated session is a normal session with a `parent_session_id`; the
/// drawer keeps it under the session that delegated it rather than listing it
/// twice in the day buckets.
#[derive(Clone)]
pub(super) struct SessionGroup {
    pub(super) parent: SessionSummaryData,
    pub(super) children: Vec<SessionSummaryData>,
}

impl SessionGroup {
    /// How many children are mid-run, for the collapsed summary line.
    pub(super) fn running_children(&self) -> usize {
        self.children
            .iter()
            .filter(|child| child.run_state.is_running())
            .count()
    }

    /// `3 subagents · 1 running`, or `1 subagent · all idle`. A collapsed group
    /// still reports progress, so nothing happens invisibly.
    pub(super) fn summary(&self) -> String {
        let total = self.children.len();
        let running = self.running_children();
        let noun = if total == 1 { "subagent" } else { "subagents" };
        let activity = match running {
            0 => "all idle".to_string(),
            1 => "1 running".to_string(),
            n => format!("{n} running"),
        };
        format!("{total} {noun} · {activity}")
    }

    /// Whether the group matches a drawer query: the parent or any child.
    fn matches(&self, workspace: Option<&str>, query: &str) -> bool {
        matches_query(&self.parent, workspace, query)
            || self
                .children
                .iter()
                .any(|child| matches_query(child, workspace, query))
    }
}

/// Nest delegated sessions under the parent that delegated them.
///
/// A child nests only when its parent is in the same batch of rows on screen.
/// The parent may be archived, deleted, or filtered out by the workspace filter,
/// and a child must never disappear with it: nesting is a presentation of
/// lineage, not its only record.
/// Count top-level archived sessions (matching `nest_sessions(&archived).len()`)
/// without cloning every `SessionSummaryData` when the section is collapsed.
pub(super) fn count_top_level_archived(sessions: &[SessionSummaryData]) -> usize {
    let archived_ids: std::collections::HashSet<&str> = sessions
        .iter()
        .filter(|s| s.is_archived)
        .map(|s| s.session_id.as_str())
        .collect();
    if archived_ids.is_empty() {
        return 0;
    }
    sessions
        .iter()
        .filter(|s| {
            s.is_archived
                && !s
                    .parent_session_id
                    .as_deref()
                    .is_some_and(|p| p != s.session_id && archived_ids.contains(p))
        })
        .count()
}

pub(super) fn nest_sessions(sessions: &[SessionSummaryData]) -> Vec<SessionGroup> {
    let mut known: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(sessions.len());
    for session in sessions {
        known.insert(session.session_id.as_str());
    }
    let mut children: std::collections::HashMap<&str, Vec<SessionSummaryData>> =
        std::collections::HashMap::new();
    let mut parents: Vec<&SessionSummaryData> = Vec::with_capacity(sessions.len());
    for session in sessions {
        if let Some(parent) = session
            .parent_session_id
            .as_deref()
            .filter(|parent| *parent != session.session_id && known.contains(parent))
        {
            children.entry(parent).or_default().push(session.clone());
        } else {
            parents.push(session);
        }
    }
    parents
        .into_iter()
        .map(|session| SessionGroup {
            parent: session.clone(),
            children: children
                .remove(session.session_id.as_str())
                .unwrap_or_default(),
        })
        .collect()
}

pub(super) fn group_sessions_at(
    state: &AppState,
    sessions: &[SessionGroup],
    query: &str,
    now: DateTime<chrono::FixedOffset>,
) -> Vec<(String, WorkspaceGroup)> {
    let workspace_by_id: std::collections::HashMap<&str, &WorkspaceSummary> = state
        .workspaces
        .iter()
        .map(|w| (w.id.as_str(), w))
        .collect();
    let mut grouped: BTreeMap<String, WorkspaceGroup> = BTreeMap::new();
    for s in sessions {
        let wid_str = if s.parent.workspace_id.is_empty() {
            GENERAL_WORKSPACE
        } else {
            s.parent.workspace_id.as_str()
        };
        let ws = workspace_by_id.get(wid_str).copied();
        let name = ws.map(|w| w.name.as_str()).unwrap_or_else(|| {
            if wid_str == GENERAL_WORKSPACE {
                "General"
            } else {
                wid_str
            }
        });
        if !query.is_empty() && !s.matches(Some(name), query) {
            continue;
        }
        grouped
            .entry(wid_str.to_string())
            .or_insert_with(|| WorkspaceGroup {
                name: name.to_string(),
                path: ws.map(|w| w.root_dir.clone()).unwrap_or_default(),
                sessions: Vec::new(),
            })
            .sessions
            .push(s.clone());
    }
    for w in &state.workspaces {
        if !query.is_empty()
            && !w.name.to_lowercase().contains(query)
            && !w.root_dir.to_lowercase().contains(query)
            && !grouped.contains_key(&w.id)
        {
            continue;
        }
        grouped
            .entry(w.id.clone())
            .or_insert_with(|| WorkspaceGroup {
                name: w.name.clone(),
                path: w.root_dir.clone(),
                sessions: Vec::new(),
            });
    }
    let offset = *now.offset();
    let mut groups: Vec<(String, WorkspaceGroup)> = grouped.into_iter().collect();
    for (_, group) in &mut groups {
        group.sessions.sort_by_cached_key(|session| {
            std::cmp::Reverse(parse_ts_with_offset(&session.parent.created_at, offset))
        });
    }
    groups
}

#[cfg(test)]
pub(super) fn group_by_day(sessions: &[SessionGroup]) -> Vec<(String, Vec<SessionGroup>)> {
    group_by_day_at(sessions, crate::views::chat::cached_local_now())
}

pub(super) fn group_by_day_at(
    sessions: &[SessionGroup],
    now: DateTime<chrono::FixedOffset>,
) -> Vec<(String, Vec<SessionGroup>)> {
    let offset = *now.offset();
    let mut keyed: Vec<(Option<DateTime<chrono::FixedOffset>>, SessionGroup)> = sessions
        .iter()
        .map(|group| {
            (
                parse_ts_with_offset(&group.parent.created_at, offset),
                group.clone(),
            )
        })
        .collect();
    keyed.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
    let today = now.date_naive();
    let mut groups: Vec<(String, Vec<SessionGroup>)> = Vec::new();
    for (ts, session) in keyed {
        let label = day_heading(ts.map(|d| d.date_naive()), today);
        if groups
            .last()
            .is_some_and(|(existing, _)| existing == &label)
        {
            groups.last_mut().unwrap().1.push(session);
        } else {
            groups.push((label, vec![session]));
        }
    }
    groups
}

pub(super) fn matches_query(
    session: &SessionSummaryData,
    workspace: Option<&str>,
    query: &str,
) -> bool {
    if query.is_empty() {
        return true;
    }
    let name = if session.name.is_empty() {
        "untitled"
    } else {
        session.name.as_str()
    };
    name.to_lowercase().contains(query)
        || workspace.is_some_and(|workspace| workspace.to_lowercase().contains(query))
}

/// Whether a session belongs to the drawer's active list, before the query
/// filter: non-archived sessions bound to the chosen workspace ("general"
/// when unset). Archived sessions render in the section below the list.
pub(super) fn session_in_active_list(
    session: &SessionSummaryData,
    chosen_workspace: Option<&str>,
) -> bool {
    !session.is_archived
        && chosen_workspace.is_none_or(|id| session_in_workspace(&session.workspace_id, id))
}

pub(super) fn is_folder(id: &str, path: &str) -> bool {
    id != GENERAL_WORKSPACE && !path.trim().is_empty()
}

pub(super) fn kicker(theme: Theme, text: &'static str) -> impl IntoElement {
    div()
        .mt(px(8.))
        .mb(px(4.))
        .px(px(18.))
        .text_size(px(SECTION_LABEL))
        .text_color(theme.faint)
        .child(text)
}

pub(super) fn day_label(theme: Theme, text: String) -> impl IntoElement {
    div()
        .mt(px(10.))
        .mb(px(4.))
        .px(px(8.))
        .text_size(px(SECTION_LABEL))
        .text_color(theme.faint)
        .child(text)
}

pub(super) fn empty_note(theme: Theme, text: &'static str, id: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .py_8()
        .text_center()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
}

pub(super) fn letter_badge(theme: Theme, ch: char) -> impl IntoElement {
    div()
        .size(px(16.))
        .flex_shrink_0()
        .rounded(px(4.))
        .border_1()
        .border_color(theme.sidebar_border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.muted_foreground)
        .child(ch.to_string())
}

pub(super) fn session_dot(theme: Theme, running: bool, selected: bool) -> impl IntoElement {
    let color = if running {
        theme.success
    } else if selected {
        theme.foreground
    } else {
        dot_idle()
    };
    div().size(px(6.)).rounded_full().bg(color).flex_shrink_0()
}

pub(super) fn header_hit(
    id: &'static str,
    theme: Theme,
    on_click: ClickHandler,
    icon: impl IntoElement,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(icon)
}

pub(super) fn hover_hit(
    id: String,
    theme: Theme,
    on_click: ClickHandler,
    label: &'static str,
) -> impl IntoElement {
    div()
        .id(id.clone())
        .debug_selector({
            let selector = id.clone();
            move || selector
        })
        .h(px(16.))
        .px(px(4.))
        .flex_shrink_0()
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(SECTION_LABEL))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.secondary).text_color(theme.foreground))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(label)
}

/// Known workspace display name. An unknown id yields no badge letter.
pub(super) fn workspace_name(
    names: &BTreeMap<String, String>,
    workspace_id: &str,
) -> Option<String> {
    let wid = if workspace_id.is_empty() {
        GENERAL_WORKSPACE
    } else {
        workspace_id
    };
    if let Some(name) = names.get(wid) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    } else if wid == GENERAL_WORKSPACE {
        Some("General".to_string())
    } else {
        None
    }
}

pub(super) fn project_letter(name: &str) -> Option<char> {
    let ch = name.chars().find(|c| !c.is_whitespace())?;
    Some(ch.to_uppercase().next().unwrap_or(ch))
}

pub(super) fn parse_ts_with_offset(
    raw: &str,
    offset: chrono::FixedOffset,
) -> Option<DateTime<chrono::FixedOffset>> {
    if raw.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(raw) {
        return Some(parsed.with_timezone(&offset));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S") {
        return offset.from_local_datetime(&naive).single();
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let naive = date.and_hms_opt(0, 0, 0)?;
        return offset.from_local_datetime(&naive).single();
    }
    None
}

pub(super) fn day_heading(day: Option<NaiveDate>, today: NaiveDate) -> String {
    let Some(day) = day else {
        return "Earlier".to_string();
    };
    if day == today {
        return "Today".to_string();
    }
    if today.pred_opt().is_some_and(|yesterday| day == yesterday) {
        return "Yesterday".to_string();
    }
    let month = MONTHS[day.month0() as usize];
    if day.year() == today.year() {
        format!("{month} {}", day.day())
    } else {
        format!("{month} {} {}", day.day(), day.year())
    }
}

/// Month spellings shared by the relative and absolute forms, so `Oct 14` and
/// `Tue 14 Oct, 09:41` cannot disagree.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn absolute_when_parsed(
    created: DateTime<chrono::FixedOffset>,
    now: DateTime<chrono::FixedOffset>,
) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let day = DAYS[created.weekday().num_days_from_monday() as usize];
    let month = MONTHS[created.month0() as usize];
    let day_of_month = created.day();
    if created.year() == now.year() {
        format!(
            "{day} {day_of_month} {month}, {:02}:{:02}",
            created.hour(),
            created.minute()
        )
    } else {
        format!(
            "{day} {day_of_month} {month} {}, {:02}:{:02}",
            created.year(),
            created.hour(),
            created.minute()
        )
    }
}

/// The absolute form against a caller-supplied "now", so the year rule can be
/// tested without waiting for one.
#[cfg(test)]
pub(super) fn absolute_when_at(created_at: &str, now: DateTime<Local>) -> String {
    let now = now.fixed_offset();
    let Some(created) = parse_ts_with_offset(created_at, *now.offset()) else {
        return String::new();
    };
    absolute_when_parsed(created, now)
}

/// `1 message` / `12 messages`.
#[cfg(test)]
pub(super) fn message_count_label(count: usize) -> String {
    format!("{count} message{}", if count == 1 { "" } else { "s" })
}

/// The one metadata grammar every session row uses: `12 messages · 2h ago`.
///
/// A running session leads with the word its dot stands for, and a row in a
/// list that spans workspaces leads with the workspace it came from. Parent and
/// child rows both come through here, so the order is the same everywhere.
pub(super) fn session_meta(
    theme: Theme,
    id: &str,
    created_at: &str,
    count: usize,
    running: bool,
    workspace: Option<&str>,
    now: DateTime<chrono::FixedOffset>,
) -> impl IntoElement {
    let lead = session_meta_lead(count, running, workspace);
    div()
        .flex()
        .items_center()
        .gap(px(3.))
        .min_w_0()
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(lead),
        )
        .child(session_when(theme, id, created_at, now))
}

/// The half of the metadata grammar before the time: the workspace when the
/// list spans workspaces, the word `Running` while the session is mid-run, and
/// the message count.
pub(super) fn session_meta_lead(count: usize, running: bool, workspace: Option<&str>) -> String {
    use std::fmt::Write;
    let mut lead = String::with_capacity(32);
    if let Some(name) = workspace.map(str::trim).filter(|name| !name.is_empty()) {
        lead.push_str(name);
        lead.push_str(" · ");
    }
    if running {
        lead.push_str("Running · ");
    }
    let _ = write!(lead, "{count} message{}", if count == 1 { "" } else { "s" });
    lead
}

/// The relative time, with the absolute time a hover asks for.
///
/// The dotted underline is the affordance and the tooltip is the answer. The
/// tooltip is a sibling rather than a wrapper, so the row never reflows and the
/// label keeps its ellipsis.
pub(super) fn session_when(
    theme: Theme,
    id: &str,
    created_at: &str,
    now: DateTime<chrono::FixedOffset>,
) -> impl IntoElement {
    let (relative, absolute) = match parse_ts_with_offset(created_at, *now.offset()) {
        Some(created) => (
            relative_when_parsed(created, now),
            absolute_when_parsed(created, now),
        ),
        None => (String::new(), String::new()),
    };
    let selector = format!("when-{id}");
    div()
        .id(selector.clone())
        .debug_selector(move || selector)
        .relative()
        .group("session-when")
        .flex_shrink_0()
        .when(!relative.is_empty(), {
            let absolute = absolute.is_empty();
            move |el| {
                el.child(
                    div()
                        .border_b_1()
                        .border_dashed()
                        .border_color(gpui::rgba(0x00000000))
                        .hover(|style| style.border_color(theme.faint))
                        // Nothing to hover for when the stamp did not parse.
                        .when(absolute, |el| el.cursor_default())
                        .child(relative),
                )
            }
        })
        .when(!absolute.is_empty(), move |el| {
            el.child(
                div()
                    .id(format!("when-tip-{id}"))
                    .absolute()
                    .left_0()
                    .bottom(px(15.))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .text_color(theme.foreground)
                    .whitespace_nowrap()
                    .opacity(0.)
                    .group_hover("session-when", |style| style.opacity(1.))
                    .child(absolute),
            )
        })
}

fn relative_when_parsed(
    created: DateTime<chrono::FixedOffset>,
    now: DateTime<chrono::FixedOffset>,
) -> String {
    let minutes = now.signed_duration_since(created).num_minutes();
    if minutes < 1 {
        return "now".to_string();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    if created.date_naive() == now.date_naive() {
        return format!("{}h", (minutes / 60).max(1));
    }
    if now
        .date_naive()
        .pred_opt()
        .is_some_and(|yesterday| created.date_naive() == yesterday)
    {
        return "yday".to_string();
    }
    format!("{} {}", MONTHS[created.month0() as usize], created.day())
}

pub(crate) fn relative_when(created_at: &str) -> String {
    let now = crate::views::chat::cached_local_now();
    let Some(created) = parse_ts_with_offset(created_at, *now.offset()) else {
        return String::new();
    };
    relative_when_parsed(created, now)
}

/// A hairline between the active list and the archived section.
pub(super) fn drawer_rule(theme: Theme) -> impl IntoElement {
    div()
        .mx(px(6.))
        .my(px(9.))
        .h(px(1.))
        .bg(theme.sidebar_border)
}

/// The drawer's `Archived` section header: chevron, label, count. Clicking it
/// toggles the section, exactly like a workspace group.
pub(super) fn archived_section_header(
    theme: Theme,
    open: bool,
    count: usize,
    on_toggle: ClickHandler,
) -> impl IntoElement {
    div()
        .id("archived-section")
        .debug_selector(|| "archived-section".to_string())
        .mx(px(6.))
        .px(px(4.))
        .py(px(4.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent))
        .on_click(move |event, window, cx| on_toggle(event, window, cx))
        .child(
            div()
                .w(px(10.))
                .text_size(px(9.))
                .text_color(theme.faint)
                .child(if open { "▾" } else { "▸" }),
        )
        .child(
            div()
                .text_size(px(SECTION_LABEL))
                .text_color(theme.muted_foreground)
                .child("Archived"),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_size(px(10.))
                .text_color(theme.faint)
                .child(count.to_string()),
        )
}
