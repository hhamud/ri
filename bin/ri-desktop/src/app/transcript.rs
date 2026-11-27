use super::*;

const SESSION_INDEX_LRU_CAP: usize = 8;
const DIFF_CACHE_LRU_CAP: usize = 8;
const PREWARM_DIFF_MIN_BYTES: usize = 4 * 1024;
const PREWARM_MD_MAX_MESSAGES: usize = 24;

impl RiApp {
    /// Keep the virtualized transcript in step with the session, and report how
    /// many items it should hold.
    ///
    /// Done here rather than threaded through every place that mutates messages:
    /// a few integer comparisons per frame, and it needs no cooperation from the
    /// reducer, the transport, or history replay.
    pub(super) fn sync_transcript(&mut self, cx: &mut Context<Self>) -> usize {
        let (count, messages_revision, streaming, live, stream_len, reason_len) =
            match self.state.current_session() {
                Some(session) => {
                    let streaming =
                        !session.stream_buffer.is_empty() || !session.reasoning_buffer.is_empty();
                    (
                        session.messages.len(),
                        session.messages_revision,
                        streaming,
                        streaming || session.is_streaming,
                        session.stream_buffer.len(),
                        session.reasoning_buffer.len(),
                    )
                }
                None => (0, 0, false, false, 0, 0),
            };
        // Recomputed only when the session, message count, or messages revision
        // changes: a streaming token delta changes none of these.
        let session_id_now = self.state.active_session_id.clone();
        let session_switched = self.transcript_session != session_id_now;
        if session_switched
            || self.run_index.len() != count
            || self.transcript_messages_revision != messages_revision
        {
            self.refresh_session_indices(session_id_now.as_deref(), messages_revision, count);
            self.schedule_background_prewarm(session_id_now.as_deref(), messages_revision, cx);
        }
        let want = count + usize::from(streaming);
        let session_id = session_id_now;
        let session_changed = session_switched;

        match transcript_sync(session_changed, want, self.transcript.item_count()) {
            TranscriptSync::Reset(want) => {
                self.transcript_session = session_id;
                self.expanded.clear();
                // `reset_with_uniform_height`, not `reset` + `with_uniform_item_height`:
                // the hint only rewrites items that already exist, so applying it to a
                // freshly created empty list applies it to nothing. It has to be set at
                // the moment the items come into being.
                self.transcript
                    .reset_with_uniform_height(want, px(TRANSCRIPT_HEIGHT_HINT));
                self.transcript_extent_px = TRANSCRIPT_HEIGHT_HINT;
                self.transcript.set_follow_mode(FollowMode::Tail);
                self.transcript.scroll_to_end();
                self.transcript_stream_len = stream_len;
                self.transcript_reason_len = reason_len;
                self.transcript_live = live;
                return want;
            }
            TranscriptSync::Append { from, count } => {
                self.transcript.splice(from..from, count);
                // A new tool turns the previous aside into a collapsed member.
                // Its height changes, and splice only measures the new rows.
                self.remeasure_turn(want);
            }
            // A shrink is not a width change: keep the average the transcript
            // had, so the reduced list starts with a plausible extent instead
            // of counting every off-screen row as zero.
            TranscriptSync::Shrink(want) => self
                .transcript
                .reset_with_uniform_height(want, px(self.transcript_extent_px)),
            TranscriptSync::Unchanged => {}
        }

        // Answer tokens only change the height of the final streaming row;
        // reasoning tokens grow on the work-log head, and live-state flips
        // change every member's height in the active turn.
        let stream_changed = stream_len != self.transcript_stream_len;
        let stream_started = self.transcript_stream_len == 0 && stream_len > 0;
        let reason_changed = reason_len != self.transcript_reason_len;
        let live_changed = live != self.transcript_live;
        if want > 0 {
            if reason_changed || live_changed || stream_started {
                self.remeasure_turn(want);
            } else if stream_changed {
                self.transcript.remeasure_items(want - 1..want);
            }
        }
        self.transcript_stream_len = stream_len;
        self.transcript_reason_len = reason_len;
        self.transcript_live = live;
        want
    }

    /// What the jump-to-latest pill should say this frame, remembering where
    /// the tail was for the next one.
    ///
    /// Two readings of the list, both already kept for other reasons: the
    /// distance from the bottom, from the scroll offset and its maximum, and
    /// how many items exist. While the viewport sits at the tail the item count
    /// is recorded; everything past that recorded count arrived below the
    /// reader, which is the number the pill shows. That is why it is not the
    /// session's unread total: this counts what appeared below *this* viewport
    /// after the reader left the tail.
    pub(super) fn refresh_jump_pill(&mut self) -> LatestPill {
        let items = self.transcript.item_count();
        let max = f32::from(self.transcript.max_offset_for_scrollbar().y);
        let offset = f32::from(self.transcript.scroll_px_offset_for_scrollbar().y);
        let distance = distance_from_tail(max, offset);
        let pill = latest_pill(distance, items.saturating_sub(self.transcript_tail_items));
        match pill {
            // At the tail - or in a session too short to scroll: the tail is
            // what the reader is looking at, so the count starts over and a
            // dismissal no longer applies.
            LatestPill::Hidden => {
                self.transcript_tail_items = items;
                self.latest_pill_dismissed = false;
            }
            LatestPill::Resting | LatestPill::Waiting(_) if self.latest_pill_dismissed => {
                return LatestPill::Hidden;
            }
            LatestPill::Resting | LatestPill::Waiting(_) => {}
        }
        self.jump_pill = pill;
        pill
    }

    /// Keep the transcript's scroll extent proportional to the panel it is
    /// drawn in when that panel's width changes.
    ///
    /// Item heights are a function of width: narrower panes wrap more, wider
    /// ones less. GPUI invalidates every cached height when the width changes,
    /// but then re-measures only the rows that fit in one viewport, so without
    /// help the rest of the history counts as zero height and the scrollbar
    /// collapses to a handful of screens - the reader can no longer scroll the
    /// transcript they had.
    ///
    /// The width is observed from the laid-out list (`ListFrame::observed_width`)
    /// rather than computed from the window: opening the files, artifact, PDF or
    /// browser pane changes the transcript's width without changing the window.
    /// By the time a new width is visible here, the list has already discarded
    /// its heights for one frame, so the average from before the reflow is kept
    /// and reapplied as a per-item height hint. Rows measured from then on
    /// replace the hint with their real height.
    ///
    /// Height-only resizes need nothing here: GPUI keeps the measured rows and
    /// adjusts the extent by exactly the viewport delta.
    pub(super) fn sync_transcript_width(&mut self) {
        let observed = self.transcript_observed_width.get();
        if observed <= 0. {
            return;
        }
        if self.transcript_pane_width <= 0. {
            // First layout: the reset that filled the list already seeded its
            // extent. Remember the width without disturbing those heights.
            self.transcript_pane_width = observed;
            return;
        }
        if (observed - self.transcript_pane_width).abs() < 0.5 {
            // The extent describes this width. Keep its average current for
            // the next reflow, and leave the list alone.
            if let Some(average) = self.transcript_extent_estimate() {
                self.transcript_extent_px = average;
            }
            return;
        }

        self.transcript_pane_width = observed;
        // The clone shares the list's `Rc`; `with_uniform_item_height` consumes
        // the handle it is called on, so this rewrites the live state without
        // moving it out of the app.
        self.transcript
            .clone()
            .with_uniform_item_height(px(self.transcript_extent_px));
    }

    /// The average item height the transcript had before a reflow, or `None`
    /// when there is nothing measured to average yet.
    ///
    /// Taken while the extent still describes the old width, this is the best
    /// estimate available for the new one. It is clamped to a plausible row
    /// height so a not-yet-measured or corrupted extent cannot turn every row
    /// into zero or a whole screen.
    fn transcript_extent_estimate(&self) -> Option<f32> {
        let count = self.transcript.item_count();
        let viewport = self.transcript.viewport_bounds();
        if count == 0 || viewport.size.height <= px(0.) {
            return None;
        }
        let total = self.transcript.max_offset_for_scrollbar().y + viewport.size.height;
        let average = f32::from(total) / count as f32;
        if !average.is_finite() || average <= 0. {
            return None;
        }
        Some(average.clamp(24., 480.))
    }

    pub(super) fn remeasure_turn(&mut self, want: usize) {
        let number = self
            .turn_index
            .last()
            .map(|place| place.number)
            .unwrap_or(0);
        let start = self
            .turn_index
            .iter()
            .position(|place| place.number == number && number > 0)
            .unwrap_or(want.saturating_sub(1));
        if start < want {
            self.transcript.remeasure_items(start..want);
        }
    }

    fn refresh_session_indices(&mut self, sid: Option<&str>, revision: u64, count: usize) {
        if let Some(sid) = sid
            && let Some(pos) = self.session_index_lru.iter().position(|entry| {
                entry.session_id == sid && entry.revision == revision && entry.len == count
            })
            && let Some(entry) = self.session_index_lru.remove(pos)
        {
            self.run_index = Rc::clone(&entry.run_index);
            self.turn_index = Rc::clone(&entry.turn_index);
            self.turn_work = Rc::clone(&entry.turn_work);
            self.execution_plan = entry.execution_plan.as_ref().map(Rc::clone);
            self.transcript_messages_revision = revision;
            self.session_index_lru.push_back(entry);
            return;
        }

        let (run_index, turn_index, turn_work, execution_plan) =
            match self.state.current_session() {
                Some(session) => {
                    let messages = session.messages.as_slice();
                    let runs = Rc::new(crate::views::chat::run_index(messages));
                    let places = Rc::new(crate::views::chat::turn_places(messages));
                    let work = Rc::new(crate::views::chat::turn_work_index(messages, &places));
                    let plan = crate::views::chat::latest_plan(session).map(Rc::new);
                    (runs, places, work, plan)
                }
                None => (
                    Rc::new(crate::views::chat::RunIndex::default()),
                    Rc::new(Vec::new()),
                    Rc::new(crate::views::chat::TurnWorkIndex::default()),
                    None,
                ),
            };

        self.run_index = Rc::clone(&run_index);
        self.turn_index = Rc::clone(&turn_index);
        self.turn_work = Rc::clone(&turn_work);
        self.execution_plan = execution_plan.as_ref().map(Rc::clone);
        self.transcript_messages_revision = revision;

        if let Some(sid) = sid {
            if let Some(old_pos) = self
                .session_index_lru
                .iter()
                .position(|entry| entry.session_id == sid)
            {
                self.session_index_lru.remove(old_pos);
            }
            if self.session_index_lru.len() >= SESSION_INDEX_LRU_CAP {
                self.session_index_lru.pop_front();
            }
            self.session_index_lru.push_back(CachedSessionIndex {
                session_id: sid.to_string(),
                revision,
                len: count,
                run_index,
                turn_index,
                turn_work,
                execution_plan,
            });
        }
    }

    pub(super) fn cache_parsed_diff(
        &mut self,
        sid: String,
        msg_id: String,
        raw_len: usize,
        parsed: crate::views::diff::ParsedChangeset,
    ) -> Rc<crate::views::diff::ParsedChangeset> {
        if let Some(pos) = self
            .diff_cache
            .iter()
            .position(|(s, m, l, _)| s == &sid && m == &msg_id && *l == raw_len)
        {
            if let Some(entry) = self.diff_cache.remove(pos) {
                let rc = Rc::clone(&entry.3);
                self.diff_cache.push_back(entry);
                return rc;
            }
        }
        if self.diff_cache.len() >= DIFF_CACHE_LRU_CAP {
            self.diff_cache.pop_front();
        }
        let rc = Rc::new(parsed);
        self.diff_cache
            .push_back((sid, msg_id, raw_len, Rc::clone(&rc)));
        rc
    }

    /// Pre-warm recent finalized Markdown/code blocks and the session's latest
    /// large diff on Tokio's blocking pool, transferring owned results back to
    /// the UI thread to wrap in `Rc` (zero atomic refcount overhead on paint).
    fn schedule_background_prewarm(
        &mut self,
        sid: Option<&str>,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(sid) = sid else {
            return;
        };
        if self
            .prewarmed_session
            .as_ref()
            .is_some_and(|(s, r)| s == sid && *r == revision)
        {
            return;
        }
        self.prewarmed_session = Some((sid.to_string(), revision));
        let Some(session) = self.state.current_session() else {
            return;
        };

        let mut md_jobs: Vec<(crate::views::chat::MarkdownCacheKey, gpui::SharedString)> =
            Vec::new();
        for msg in session.messages.iter().rev() {
            if md_jobs.len() >= PREWARM_MD_MAX_MESSAGES {
                break;
            }
            if msg.role != crate::state::MessageRole::Assistant {
                continue;
            }
            let content = msg.content.as_str();
            if content.len() < 120
                && !content.as_bytes().contains(&b'`')
                && !content.as_bytes().contains(&b'|')
            {
                continue;
            }
            if crate::views::chat::is_markdown_cached(content) {
                continue;
            }
            md_jobs.push((
                crate::views::chat::markdown_cache_key(content),
                gpui::SharedString::from(content.to_string()),
            ));
        }

        let diff_job = session
            .messages
            .iter()
            .rev()
            .find_map(|m| {
                m.tool_presentation
                    .as_ref()
                    .and_then(|p| p.diff.as_deref())
                    .filter(|d| d.len() >= PREWARM_DIFF_MIN_BYTES)
                    .map(|d| (m.id.as_str(), d))
            })
            .and_then(|(msg_id, raw_diff)| {
                let already_cached = self
                    .diff_cache
                    .iter()
                    .any(|(s, m, l, _)| s == sid && m == msg_id && *l == raw_diff.len());
                let key = (sid.to_string(), msg_id.to_string(), raw_diff.len());
                if already_cached || self.pending_diff_key.as_ref() == Some(&key) {
                    None
                } else {
                    self.pending_diff_key = Some(key.clone());
                    Some((key, raw_diff.to_string()))
                }
            });

        if md_jobs.is_empty() && diff_job.is_none() {
            return;
        }

        let (tx, rx) = async_channel::bounded(1);
        crate::transport::shared_tokio_handle().spawn_blocking(move || {
            let parsed_md: Vec<(
                crate::views::chat::MarkdownCacheKey,
                crate::views::chat::CachedMarkdown,
            )> = md_jobs
                .into_iter()
                .map(|(key, src)| (key, crate::views::chat::parse_cached_markdown(src)))
                .collect();
            let parsed_diff = diff_job.map(|(key, raw)| {
                let parsed = crate::views::diff::parse_unified_diff(&raw);
                (key, parsed)
            });
            let _ = tx.send_blocking((parsed_md, parsed_diff));
        });

        cx.spawn(async move |this, cx| {
            let Ok((parsed_md, parsed_diff)) = rx.recv().await else {
                return;
            };
            this.update(cx, |app, cx| {
                for (key, md) in parsed_md {
                    crate::views::chat::insert_cached_markdown(key, md);
                }
                if let Some((key, parsed)) = parsed_diff {
                    let was_pending = app.pending_diff_key.as_ref() == Some(&key);
                    if was_pending {
                        app.pending_diff_key = None;
                    }
                    app.cache_parsed_diff(key.0, key.1, key.2, parsed);
                    if app.state.diff_open {
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

impl RiApp {
    /// Single zero-clone row accessor for the virtualized list. Reads the app
    /// entity once per visible row, borrows `&Message`, and resolves run,
    /// carried-run, and work-head metadata in O(1) from precomputed tables.
    pub(super) fn transcript_accessors(&self, cx: &Context<Self>) -> TranscriptAccessors {
        let entity = cx.entity();
        let with_row = move |ix: usize,
                             cx: &mut App,
                             render: &mut dyn FnMut(
            crate::views::chat::RowRenderInput<'_>,
        ) -> gpui::AnyElement|
              -> Option<gpui::AnyElement> {
            let app = entity.read(cx);
            let session = app.state.current_session()?;
            let len = session.messages.len();
            let streaming_msg = if ix == len {
                Some(crate::views::chat::streaming_message(session)?)
            } else {
                None
            };
            let message = match streaming_msg.as_ref() {
                Some(msg) => msg,
                None => session.messages.get(ix)?,
            };

            let streaming = session.is_streaming
                || !session.stream_buffer.is_empty()
                || !session.reasoning_buffer.is_empty();
            let has_reason = !session.reasoning_buffer.trim().is_empty();
            let last_number = app.turn_index.last().map(|place| place.number).unwrap_or(0);
            let place = if let Some(mut place) = app.turn_index.get(ix).copied() {
                if streaming && place.number == last_number && last_number > 0 {
                    place.live = true;
                    if ix + 1 == len {
                        place = crate::views::chat::release_stream_tail(place);
                    }
                }
                place
            } else if ix == len && streaming {
                let prev = app.turn_index.last().copied().unwrap_or_default();
                crate::views::chat::streaming_place(prev, has_reason)
            } else {
                crate::views::chat::TurnPlace::default()
            };

            let (expanded, output_full, menu_open, work_open) = if app.expanded.is_empty() {
                (false, false, false, false)
            } else {
                let expanded = app.expanded.contains(&message.id);
                let output_full = app.expanded.contains(&format!("{}:output", message.id));
                let menu_open = app
                    .expanded
                    .contains(&format!("prompt-menu-{}", message.id));
                let work_open = if place.number > 0 {
                    let work_key = format!("worklog-{}", place.number);
                    crate::views::chat::work_log_open(
                        false,
                        app.expanded.contains(&work_key),
                        app.expanded.contains(&format!("{work_key}:closed")),
                    )
                } else {
                    false
                };
                (expanded, output_full, menu_open, work_open)
            };

            let run = app.run_index.meta_at(ix).and_then(|meta| {
                let head_message = session.messages.get(meta.head)?;
                let open = (!app.expanded.is_empty() && app.expanded.contains(&head_message.id))
                    || run_forced_open(head_message);
                Some(RunContext {
                    head: ix == meta.head,
                    len: meta.len,
                    summary: meta.summary,
                    open,
                    files: Rc::clone(&meta.files),
                    excerpt: meta.excerpt.clone(),
                })
            });

            let carried_meta = if message.role == crate::state::MessageRole::Assistant {
                if ix < len {
                    app.run_index.carried_meta_at(ix)
                } else {
                    app.run_index.tail_carried_meta()
                }
            } else {
                None
            };
            let (files, excerpt) = match carried_meta {
                Some(meta) => (Rc::clone(&meta.files), meta.excerpt.clone()),
                None => (Rc::new(Vec::new()), None),
            };

            let work_head = if place.work_head {
                let mut meta = if ix < len {
                    app.turn_work.head_at(ix).cloned().unwrap_or_default()
                } else {
                    crate::views::chat::WorkHeadMeta::default()
                };
                if has_reason && (ix == len || (place.number == last_number && last_number > 0)) {
                    meta.preview = Some(gpui::SharedString::from(session.reasoning_buffer.clone()));
                }
                Some(meta)
            } else {
                None
            };

            Some(render(crate::views::chat::RowRenderInput {
                message,
                expanded,
                output_full,
                menu_open,
                work_open,
                run,
                place,
                files,
                excerpt,
                work_head,
            }))
        };
        TranscriptAccessors {
            with_row: Rc::new(with_row),
        }
    }
}
