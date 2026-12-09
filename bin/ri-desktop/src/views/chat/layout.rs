use super::*;

#[derive(Debug, Clone, Copy)]
pub struct TurnMetrics {
    pub gutter: f32,
    pub rail: f32,
    pub gap: f32,
    pub composer_inset: f32,
}

pub fn column_side(width_px: f32) -> f32 {
    if width_px <= 560. { 14. } else { 24. }
}

impl Default for TurnMetrics {
    fn default() -> Self {
        Self {
            gutter: 26.,
            rail: 37.,
            gap: 20.,
            composer_inset: 57.,
        }
    }
}

pub fn turn_metrics(width_px: f32) -> TurnMetrics {
    if width_px <= 560. {
        TurnMetrics {
            gutter: 14.,
            rail: 25.,
            gap: 12.,
            composer_inset: 37.,
        }
    } else if width_px <= 820. {
        TurnMetrics {
            gutter: 24.,
            rail: 37.,
            gap: 20.,
            composer_inset: 57.,
        }
    } else if width_px <= 1050. {
        TurnMetrics {
            gutter: 28.,
            rail: 37.,
            gap: 20.,
            composer_inset: 57.,
        }
    } else {
        TurnMetrics {
            gutter: (width_px * 0.065).clamp(26., 104.),
            rail: 37.,
            gap: 20.,
            composer_inset: 57.,
        }
    }
}

use chrono::{Datelike, FixedOffset, Timelike};
use std::cell::RefCell;
use std::time::{SystemTime, UNIX_EPOCH};

struct CachedLocalTime {
    refreshed_epoch_secs: i64,
    offset: FixedOffset,
    date_key: (i32, u32),
    date_label: String,
}

thread_local! {
    static LOCAL_TIME_CACHE: RefCell<Option<CachedLocalTime>> = const { RefCell::new(None) };
}

fn current_epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub(crate) fn cached_local_offset() -> FixedOffset {
    let now_secs = current_epoch_millis() / 1000;
    LOCAL_TIME_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(entry) = cache.as_ref()
            && (now_secs - entry.refreshed_epoch_secs).abs() < 60
        {
            return entry.offset;
        }
        let now = Local::now();
        let offset = *now.offset();
        let date_key = (now.year(), now.ordinal());
        let date_label = now.format("%A, %-d %B").to_string();
        *cache = Some(CachedLocalTime {
            refreshed_epoch_secs: now_secs,
            offset,
            date_key,
            date_label,
        });
        offset
    })
}

pub(crate) fn cached_local_now() -> DateTime<FixedOffset> {
    let ms = current_epoch_millis();
    let offset = cached_local_offset();
    DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.with_timezone(&offset))
        .unwrap_or_else(|| Local::now().fixed_offset())
}

fn cached_local_date_label() -> String {
    let now = cached_local_now();
    let date_key = (now.year(), now.ordinal());
    LOCAL_TIME_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(entry) = cache.as_mut() {
            if entry.date_key != date_key {
                entry.date_key = date_key;
                entry.date_label = now.format("%A, %-d %B").to_string();
            }
            return entry.date_label.clone();
        }
        now.format("%A, %-d %B").to_string()
    })
}

pub fn session_kicker_for_turns(turns: usize) -> String {
    let when = cached_local_date_label();
    format!("{when} · {turns} turn{}", if turns == 1 { "" } else { "s" })
}

pub fn session_kicker(state: &AppState) -> String {
    let turns = state.current_session().map_or(0, |session| {
        session
            .messages
            .iter()
            .filter(|message| is_user_turn(message))
            .count()
    });
    session_kicker_for_turns(turns)
}

pub(in crate::views::chat) fn clock(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let offset = cached_local_offset();
    DateTime::from_timestamp_millis(ms)
        .map(|dt| {
            let local = dt.with_timezone(&offset);
            format!("{:02}:{:02}", local.hour(), local.minute())
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct RunMeta {
    pub head: usize,
    pub len: usize,
    pub summary: RunSummary,
    pub files: Rc<Vec<FileStat>>,
    pub excerpt: Option<(gpui::SharedString, gpui::SharedString)>,
}

#[derive(Debug, Clone)]
pub struct RunIndex {
    run_ids: Vec<u32>,
    carried_run_ids: Vec<u32>,
    tail_carried_run: u32,
    runs: Vec<RunMeta>,
}

impl Default for RunIndex {
    fn default() -> Self {
        Self {
            run_ids: Vec::new(),
            carried_run_ids: Vec::new(),
            tail_carried_run: u32::MAX,
            runs: Vec::new(),
        }
    }
}

impl RunIndex {
    pub fn len(&self) -> usize {
        self.run_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.run_ids.is_empty()
    }

    pub fn run_at(&self, ix: usize) -> Option<(usize, usize)> {
        let meta = self.meta_at(ix)?;
        Some((meta.head, meta.len))
    }

    pub fn meta_at(&self, ix: usize) -> Option<&RunMeta> {
        let id = *self.run_ids.get(ix)?;
        if id == u32::MAX {
            return None;
        }
        self.runs.get(id as usize)
    }

    pub fn carried_meta_at(&self, ix: usize) -> Option<&RunMeta> {
        let id = *self.carried_run_ids.get(ix)?;
        if id == u32::MAX {
            return None;
        }
        self.runs.get(id as usize)
    }

    pub fn tail_carried_meta(&self) -> Option<&RunMeta> {
        if self.tail_carried_run == u32::MAX {
            return None;
        }
        self.runs.get(self.tail_carried_run as usize)
    }
}

pub fn run_index(messages: &[Message]) -> RunIndex {
    let mut index = RunIndex {
        run_ids: vec![u32::MAX; messages.len()],
        carried_run_ids: vec![u32::MAX; messages.len()],
        tail_carried_run: u32::MAX,
        runs: Vec::new(),
    };
    let mut start: Option<usize> = None;
    let mut active_run: u32 = u32::MAX;
    for ix in 0..=messages.len() {
        let msg = messages.get(ix);
        let is_tool = msg.is_some_and(|message| message.role == MessageRole::Tool);
        if is_tool {
            start.get_or_insert(ix);
            continue;
        }
        if let Some(head) = start.take() {
            let len = ix - head;
            let (summary, files, excerpt) = super::turns::run_stats_and_files(&messages[head..ix]);
            let run_id = index.runs.len() as u32;
            index.runs.push(RunMeta {
                head,
                len,
                summary,
                files: Rc::new(files),
                excerpt,
            });
            for slot in &mut index.run_ids[head..ix] {
                *slot = run_id;
            }
            active_run = run_id;
        }
        if let Some(message) = msg {
            if message.role == MessageRole::User {
                active_run = u32::MAX;
            } else if message.role == MessageRole::Assistant {
                index.carried_run_ids[ix] = active_run;
            }
        }
    }
    index.tail_carried_run = active_run;
    index
}

pub fn work_log_open(auto_open: bool, user_opened: bool, user_closed: bool) -> bool {
    if user_closed {
        false
    } else if user_opened {
        true
    } else {
        auto_open
    }
}

pub fn run_forced_open(message: &Message) -> bool {
    matches!(
        message.tool_status,
        Some(ToolStatus::Running) | Some(ToolStatus::Error)
    )
}

pub fn tool_running(message: &Message) -> bool {
    message.tool_status == Some(ToolStatus::Running)
}
