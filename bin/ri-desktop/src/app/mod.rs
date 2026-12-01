use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable, FollowMode,
    InteractiveElement, IntoElement, KeyBinding, ListAlignment, ListOffset, ListState,
    ParentElement, PathPromptOptions, ScrollHandle, Styled, Window, div, prelude::*, px,
};

use ri_sdk::config::ThinkingLevel;
use ri_sdk::protocol::{
    AttachmentSpec, ClientMessage, PromptMode, ServerMessage, SessionSummaryData,
    WorkspaceActionPayload, WorkspaceFileActionPayload,
};

use crate::actions::{
    ClosePanel, CycleFrost, ExportSession, InsertNewline, Interrupt, NewSession, OpenFiles,
    OpenLimits, OpenSettings, OpenUsage, QueueFollowUp, Quit, RefreshSkills, SaveSettings,
    SendPrompt, ToggleArtifact, ToggleBrowser, TogglePdf, ToggleSessions, ToggleTheme,
};
use crate::components::{ICON_MD, ProseHost, ProseSelection, TextInput, bind_input_keys};
use crate::platform::config::{BootstrapConfig, resolved_backend};
use crate::platform::credentials::{CredentialStore, MigrationStatus};
use crate::platform::{can_open_in_zed, open_external, open_workspace_in_zed};
use crate::state::{
    AppPage, AppState, BrowserWidth, CeilingTarget, ChatAction, ConnectionStatus,
    ExecutionPanelWidth, FilePreview, NetPosture, SettingsSection, StreamingAccumulators,
    ToastTone, apply_action, handle_server_message,
};
use crate::theme::{
    EXECUTION_PANEL_RESIZE_HANDLE, FILES_COLUMN_WIDTH, FONT_SANS, NARROW_SHELL,
    SESSION_DRAWER_WIDTH, Theme,
};
use crate::transport::{TransportEvent, TransportHandle};
use crate::views::artifact::artifact_workspace;
use crate::views::browser::{
    BrowserHandlers, BrowserPane, PaneDrawing, browser_panel, browser_resize_handle,
};
use crate::views::chat::{
    ComposerHandlers, HeaderHandlers, LatestPill, ListFrame, MessageHandlers, RunContext,
    TranscriptAccessors, chat_header, composer_chrome, context_bar, distance_from_tail,
    execution_panel_resize_handle, host_access_banner, latest_pill, latest_pill_button,
    message_list, run_forced_open, undo_conflict_banner,
};
use crate::views::diff::{DiffHandlers, git_diff_panel};
use crate::views::files::{FilesHandlers, files_page};
use crate::views::pdf::pdf_panel;
use crate::views::providers::{ProviderPanel, native_login_effect};
use crate::views::sessions::{
    DrawerHandlers, delete_all_modal, session_delete_modal, session_drawer,
};
use crate::views::settings::{SettingsHandlers, SettingsInputs, settings_page};
use crate::views::usage::usage_page;

#[derive(Debug, Default)]
struct PendingNewSession {
    known_sessions: std::collections::HashSet<String>,
}

pub struct RiApp {
    state: AppState,
    transport: TransportHandle,
    accumulators: StreamingAccumulators,
    composer: Entity<TextInput>,
    browser: crate::platform::browser::embedded::EmbeddedBrowser,
    browser_address: Entity<TextInput>,
    browser_location: Option<(String, String)>,
    /// The transcript span under the pointer. Rows are virtualized, so this
    /// cannot live on the row that paints it.
    prose: Entity<ProseSelection>,
    search: Entity<TextInput>,
    /// The model menu's filter. It lives here rather than in the menu so the
    /// menu can open straight into typing.
    model_filter: Entity<TextInput>,
    /// Where the model menu's port is scrolled, for the keyboard's row.
    model_menu_scroll: ScrollHandle,
    file_search: Entity<TextInput>,
    delete_confirm: Entity<TextInput>,
    /// The Limits page's ceiling editor. One field, reused for whichever window
    /// is open, so there is never a stale draft sitting in an invisible input.
    limit_input: Entity<TextInput>,
    backend_input: Entity<TextInput>,
    token_input: Entity<TextInput>,
    /// Serper key editor in Settings → General → Web search. Cleared on save so
    /// the secret does not sit in a widget after it has been stored.
    serper_key_input: Entity<TextInput>,
    agents_input: Entity<TextInput>,
    skill_name_input: Entity<TextInput>,
    skill_description_input: Entity<TextInput>,
    skill_body_input: Entity<TextInput>,
    /// The open skill editor. Absent means the modal is closed.
    skill_editor: Option<skills::SkillEditor>,
    github_input: Entity<TextInput>,
    /// Step one of the SSH workspace flow: the command that reaches the
    /// machine whose folder is being picked.
    ssh_command_input: Entity<TextInput>,
    cage_net_allowlist_input: Entity<TextInput>,
    cage_net_dns_input: Entity<TextInput>,
    cage_exec_dirs_input: Entity<TextInput>,
    cage_protected_paths_input: Entity<TextInput>,
    cage_pids_input: Entity<TextInput>,
    cage_timeout_input: Entity<TextInput>,
    cage_idle_timeout_input: Entity<TextInput>,
    cage_rule_path_input: Entity<TextInput>,
    access_rule_path_input: Entity<TextInput>,
    provider_panel: Entity<ProviderPanel>,
    bootstrap: BootstrapConfig,
    /// Where device-local preferences are written. Tests point this at a
    /// temporary file so a visual run never edits the person's real settings.
    prefs_path: std::path::PathBuf,
    /// Replaces `~/.agents/skills` when set. Tests use a temporary folder so a
    /// run never reads the person's real skills (or writes one into them).
    skills_home: Option<std::path::PathBuf>,
    creds: CredentialStore,
    migration: MigrationStatus,
    backend: String,
    focus: FocusHandle,
    /// In-flight `NewSession` / `NewSessionInWorkspace` / `NewHostSession`
    /// request, capturing the session IDs that already existed when the request
    /// was sent so background `Authenticated` history broadcasts from running
    /// sessions cannot steal adoption or divert queued prompts.
    pending_new_session: Option<PendingNewSession>,
    /// The repository button is waiting for GitHub approval before opening the field.
    github_repo_after_login: bool,
    github_login_started: bool,
    /// A clone was sent and the next workspace snapshot should open its files.
    pending_github_clone: bool,
    /// An SSH workspace registration was sent and the next snapshot should
    /// confirm it.
    pending_ssh_workspace: bool,
    pending_prompts: std::collections::VecDeque<String>,
    search_open: bool,
    branch_root: Option<String>,
    /// Virtualized transcript. Holds per-item heights, the scroll position, and
    /// the tail-following state, so the whole history is never laid out at once.
    transcript: ListState,
    /// Session the transcript is currently sized for. A change resets the list,
    /// because indices refer to a different session's messages.
    transcript_session: Option<String>,
    /// Streaming buffer length the final item was last measured at, so a token
    /// delta remeasures only that one item.
    transcript_stream_len: usize,
    /// Reasoning buffer length last measured. Thinking grows without changing
    /// the answer buffer, and that growth is on the work-log head, not only
    /// the tail row.
    transcript_reason_len: usize,
    /// Whether the last sync saw a live turn. Opening and closing that turn
    /// changes every member's height, so the list has to be told.
    transcript_live: bool,
    /// Width the transcript's current extent estimate belongs to. GPUI's list
    /// throws away every cached item height when the width changes, so the app
    /// has to restore an estimate for the new width.
    transcript_pane_width: f32,
    /// Average item height to re-seed the list with after a width change, in
    /// pixels. Measured from the extent before the reflow and refined as rows
    /// are rendered again.
    transcript_extent_px: f32,
    /// Width reported by the transcript's most recent prepaint. Shared with the
    /// view because a side panel changes the width without changing the window.
    /// It may be newer than `transcript_pane_width`; the next render applies the
    /// stored estimate to it.
    transcript_observed_width: Rc<Cell<f32>>,
    /// Whether the first `SessionsList` since launch has been seen. Eager session
    /// creation happens once, on that first list, so that deleting every session
    /// later leaves the drawer empty the way Electron does.
    session_bootstrapped: bool,
    /// Which run each message belongs to, recomputed when the transcript's
    /// revision changes and cached in a multi-session LRU for instant switching.
    run_index: Rc<crate::views::chat::RunIndex>,
    /// `SessionState::messages_revision` that `run_index`, `turn_index`,
    /// `turn_work`, and `execution_plan` match.
    transcript_messages_revision: u64,
    /// Turn spine for the current transcript. Recomputed with `run_index`.
    turn_index: Rc<Vec<crate::views::chat::TurnPlace>>,
    /// Precomputed work-head summaries for the current transcript.
    turn_work: Rc<crate::views::chat::TurnWorkIndex>,
    /// Cached latest validated `ExecutionPlan` for the active session.
    execution_plan: Option<Rc<ri_sdk::execution::ExecutionPlan>>,
    /// Small multi-session LRU of derived transcript indices so switching back
    /// to recently viewed chats is an O(1) `Rc` clone.
    session_index_lru: std::collections::VecDeque<CachedSessionIndex>,
    /// Message ids whose reasoning or tool output the reader has opened.
    ///
    /// Disclosure is view state rather than message state: it belongs to this
    /// sitting, not to the transcript, and it is keyed by message id so it
    /// survives the virtualized list recycling rows. Absent means collapsed,
    /// which is the design's default for both — a 40k-char chain of thought
    /// should cost one line until asked for.
    expanded: std::collections::HashSet<String>,
    /// Scroll position of the `/skills` list. The picker keeps the highlighted
    /// row in view, so the handle lives here: the reducer moves the highlight
    /// and this is what turns that into a scroll.
    skill_palette_scroll: ScrollHandle,
    /// Transcript items at the last frame the viewport sat at the tail.
    /// Everything beyond it arrived while the reader was scrolled up, which is
    /// what the jump-to-latest pill counts. Not the session's unread total: a
    /// session switch or a return to the tail clears it.
    transcript_tail_items: usize,
    /// What the pill says this frame. Kept so Escape can tell whether there is
    /// something to dismiss without re-measuring the list.
    jump_pill: LatestPill,
    /// The reader dismissed the pill with Escape. Cleared when they return to
    /// the tail, which is the only place the offer makes sense again.
    latest_pill_dismissed: bool,
    /// Multi-session LRU of parsed diffs keyed by `(session_id, message_id, raw_diff_len)`
    /// so hover/scroll/session-switch frames do not re-run `diffy`.
    diff_cache: std::collections::VecDeque<(
        String,
        String,
        usize,
        Rc<crate::views::diff::ParsedChangeset>,
    )>,
    /// In-flight Tokio blocking parse key for a large diff so we never spawn duplicates.
    pending_diff_key: Option<(String, String, usize)>,
    /// Last `(session_id, messages_revision)` for which Tokio Markdown/diff
    /// background pre-warming was scheduled.
    prewarmed_session: Option<(String, u64)>,
    /// Static UI handler bundles built once lazily so `render()` avoids
    /// allocating ~50–60 `Rc<dyn Fn>` closures every frame.
    cached_handlers: Option<CachedHandlers>,
}

struct CachedSessionIndex {
    session_id: String,
    revision: u64,
    len: usize,
    run_index: Rc<crate::views::chat::RunIndex>,
    turn_index: Rc<Vec<crate::views::chat::TurnPlace>>,
    turn_work: Rc<crate::views::chat::TurnWorkIndex>,
    execution_plan: Option<Rc<ri_sdk::execution::ExecutionPlan>>,
}

struct CachedHandlers {
    drawer: DrawerHandlers,
    header: HeaderHandlers,
    messages_base: MessageHandlers,
    composer_base: ComposerHandlers,
    settings: SettingsHandlers,
    files: FilesHandlers,
    limits: crate::views::limits::LimitsHandlers,
    open_parent: crate::callbacks::StrHandler,
    execution_toggle: crate::callbacks::ClickHandler,
    execution_resume: crate::callbacks::ClickHandler,
}

/// Keeps each test window's preference file separate: sharing one path would
/// let one test's Off leak into another's startup.
#[cfg(feature = "visual-capture")]
#[allow(dead_code)] // Only reached from the test windows below.
static PREFERENCE_FILE_SEQUENCE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl RiApp {
    pub fn new(
        cx: &mut Context<Self>,
        transport: TransportHandle,
        bootstrap: BootstrapConfig,
    ) -> Self {
        let creds = CredentialStore::for_backend(&resolved_backend(&bootstrap));
        let migration = creds.migration_status();
        Self::assemble(
            cx,
            transport,
            bootstrap,
            creds,
            migration,
            crate::platform::prefs::prefs_path(),
            None,
        )
    }

    /// Same app as [`Self::new`] without reading the Keychain or a saved token.
    #[cfg(all(test, feature = "visual-capture"))]
    pub(crate) fn new_offline(
        cx: &mut Context<Self>,
        transport: TransportHandle,
        bootstrap: BootstrapConfig,
    ) -> Self {
        Self::assemble(
            cx,
            transport,
            bootstrap,
            CredentialStore::default(),
            MigrationStatus::Unavailable,
            std::env::temp_dir().join(format!(
                "ri-test-preferences-{}-{}.json",
                std::process::id(),
                PREFERENCE_FILE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )),
            Some(std::env::temp_dir().join(format!(
                "ri-test-skills-{}-{}",
                std::process::id(),
                PREFERENCE_FILE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))),
        )
    }

    fn assemble(
        cx: &mut Context<Self>,
        transport: TransportHandle,
        bootstrap: BootstrapConfig,
        creds: CredentialStore,
        migration: MigrationStatus,
        prefs_path: std::path::PathBuf,
        skills_home: Option<std::path::PathBuf>,
    ) -> Self {
        let backend = resolved_backend(&bootstrap);
        let theme = Theme::get(AppState::default().theme);
        let composer =
            cx.new(|cx| TextInput::new(cx, "Connecting...", theme, "composer-input").plain());
        let search = cx
            .new(|cx| TextInput::new(cx, "Search sessions...", theme, "session-search").compact());
        let model_filter =
            cx.new(|cx| TextInput::new(cx, "Filter models...", theme, "model-filter").compact());
        let file_search =
            cx.new(|cx| TextInput::new(cx, "Search files...", theme, "file-search").compact());
        let delete_confirm =
            cx.new(|cx| TextInput::new(cx, "DELETE ALL", theme, "delete-confirm").compact());
        let limit_input =
            cx.new(|cx| TextInput::new(cx, "1.5m tokens", theme, "limits-ceiling").compact());
        let backend_input = cx.new(|cx| {
            let mut input =
                TextInput::new(cx, "http://127.0.0.1:7360", theme, "backend-input").compact();
            input.set_text(backend.clone(), cx);
            input
        });
        let token_input =
            cx.new(|cx| TextInput::new(cx, "Auth token", theme, "token-input").compact());
        let serper_key_input =
            cx.new(|cx| TextInput::new(cx, "Serper API key", theme, "serper-key-input").compact());
        let agents_input = cx.new(|cx| TextInput::new(cx, "agents.md", theme, "agents-md"));
        let skill_name_input =
            cx.new(|cx| TextInput::new(cx, "skill-name", theme, "skill-name").compact());
        let skill_description_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "When should this skill be used?",
                theme,
                "skill-description",
            )
            .compact()
        });
        let skill_body_input =
            cx.new(|cx| TextInput::new(cx, "Skill instructions", theme, "skill-body").plain());
        let github_input = cx.new(|cx| {
            TextInput::new(cx, "Search your repositories", theme, "github-spec").compact()
        });
        let ssh_command_input =
            cx.new(|cx| TextInput::new(cx, "ssh me@build-box", theme, "ssh-command").compact());
        let cage_net_allowlist_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "10.0.0.0/8, 192.168.1.0/24",
                theme,
                "cage-net-allowlist",
            )
            .compact()
        });
        let cage_net_dns_input =
            cx.new(|cx| TextInput::new(cx, "127.0.0.53", theme, "cage-net-dns").compact());
        let cage_exec_dirs_input = cx.new(|cx| {
            TextInput::new(cx, "/usr, /bin, /opt/toolchain", theme, "cage-exec-dirs").compact()
        });
        let cage_protected_paths_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "/srv/secrets, /home/me/.ssh",
                theme,
                "cage-protected-paths",
            )
            .compact()
        });
        let cage_pids_input =
            cx.new(|cx| TextInput::new(cx, "256", theme, "cage-pids-max").compact());
        let cage_timeout_input =
            cx.new(|cx| TextInput::new(cx, "120", theme, "cage-timeout").compact());
        let cage_idle_timeout_input =
            cx.new(|cx| TextInput::new(cx, "30", theme, "cage-idle-timeout").compact());
        let cage_rule_path_input =
            cx.new(|cx| TextInput::new(cx, "/srv/data", theme, "cage-rule-path").compact());
        let access_rule_path_input = cx.new(|cx| {
            TextInput::new(cx, "~/Desktop or /opt/data", theme, "access-rule-path").compact()
        });
        let provider_transport = transport.clone();
        let provider_panel = cx.new(|cx| {
            ProviderPanel::new(
                cx,
                Rc::new(move |message| provider_transport.send(message)),
                native_login_effect(),
            )
        });
        let prose = cx.new(|_cx| ProseSelection::default());
        let app = cx.entity();
        composer.update(cx, |input, _| {
            let nav_app = app.clone();
            input.track_prose(prose.clone());
            // Home and End are bound on the field, and that binding wins while
            // the composer is focused. Hand them to the transcript.
            input.scroll_transcript_on_home_end(Rc::new(move |to_end, cx| {
                app.update(cx, |this, cx| {
                    this.scroll_transcript(
                        if to_end {
                            ChatScroll::End
                        } else {
                            ChatScroll::Top
                        },
                        cx,
                    );
                });
            }));
            // ↑/↓ belong to the /skills picker while it is open; the field
            // moves the caret otherwise.
            input.offer_vertical_nav(Rc::new(move |delta, draft, cx| {
                nav_app.update(cx, |this, cx| this.vertical_nav_taken(delta, draft, cx))
            }));
        });
        let search_nav_app = cx.entity();
        search.update(cx, |input, _| {
            input.offer_vertical_nav(Rc::new(move |delta, _draft, cx| {
                search_nav_app.update(cx, |this, cx| this.search_highlight_taken(delta, cx))
            }));
        });
        // The model menu's filter owns the arrows while it is open: they move
        // the menu's highlight, not the caret in a one-line field.
        let model_nav_app = cx.entity();
        model_filter.update(cx, |input, _| {
            input.offer_vertical_nav(Rc::new(move |delta, _draft, cx| {
                model_nav_app.update(cx, |this, cx| this.model_highlight_taken(delta, cx))
            }));
        });
        let browser_address = cx.new(|cx| {
            TextInput::new(cx, "https://example.com", theme, "browser-address").compact()
        });
        // A missing or unreadable file is a first launch: the defaults apply.
        let prefs = crate::platform::DesktopPrefs::load_from(&prefs_path).unwrap_or_default();
        let this = Self {
            browser: Default::default(),
            browser_address,
            browser_location: None,
            state: AppState {
                completion_ping: prefs.completion_ping,
                ..AppState::default()
            },
            transport: transport.clone(),
            accumulators: StreamingAccumulators::default(),
            composer,
            prose,
            search,
            model_filter,
            model_menu_scroll: ScrollHandle::new(),
            file_search,
            delete_confirm,
            limit_input,
            backend_input,
            token_input,
            serper_key_input,
            agents_input,
            skill_name_input,
            skill_description_input,
            skill_body_input,
            skill_editor: None,
            github_input,
            ssh_command_input,
            cage_net_allowlist_input,
            cage_net_dns_input,
            cage_exec_dirs_input,
            cage_protected_paths_input,
            cage_pids_input,
            cage_timeout_input,
            cage_idle_timeout_input,
            cage_rule_path_input,
            access_rule_path_input,
            provider_panel,
            bootstrap,
            prefs_path,
            skills_home,
            creds,
            migration,
            backend,
            focus: cx.focus_handle(),
            pending_new_session: None,
            github_repo_after_login: false,
            github_login_started: false,
            pending_github_clone: false,
            pending_ssh_workspace: false,
            pending_prompts: std::collections::VecDeque::new(),
            search_open: false,
            branch_root: None,
            // Empty, and deliberately without a height hint: `with_uniform_item_height`
            // only rewrites items that already exist, so on a zero-length list it
            // applies to nothing. The hint is applied by `reset_with_uniform_height`
            // when the transcript is actually populated. Bottom alignment matches a
            // chat transcript.
            transcript: ListState::new(0, ListAlignment::Bottom, px(800.)),
            transcript_session: None,
            transcript_stream_len: 0,
            transcript_reason_len: 0,
            transcript_live: false,
            transcript_pane_width: 0.,
            transcript_extent_px: TRANSCRIPT_HEIGHT_HINT,
            transcript_observed_width: Rc::new(Cell::new(0.)),
            session_bootstrapped: false,
            expanded: std::collections::HashSet::new(),
            run_index: Rc::new(crate::views::chat::RunIndex::default()),
            transcript_messages_revision: 0,
            turn_index: Rc::new(Vec::new()),
            turn_work: Rc::new(crate::views::chat::TurnWorkIndex::default()),
            execution_plan: None,
            session_index_lru: std::collections::VecDeque::new(),
            skill_palette_scroll: ScrollHandle::new(),
            transcript_tail_items: 0,
            jump_pill: LatestPill::Hidden,
            latest_pill_dismissed: false,
            diff_cache: std::collections::VecDeque::new(),
            pending_diff_key: None,
            prewarmed_session: None,
            cached_handlers: None,
        };
        cx.observe(&this.search, |app, input, cx| {
            app.state.session_query = input.read(cx).text();
            cx.notify();
        })
        .detach();
        // The field is the source of truth for the filter, and the reducer's
        // `SetModelQuery` would reset the highlight on every keystroke anyway.
        cx.observe(&this.model_filter, |app, input, cx| {
            let query = input.read(cx).text();
            if query != app.state.model_query {
                app.state.model_query = query;
                app.state.model_highlight = 0;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&this.composer, |this, _, cx| {
            this.sync_skill_palette(cx);
            cx.notify();
        })
        .detach();
        this.transport.connect(None);
        this.pump_events(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
                // Native WebKit callbacks can only queue results; they are
                // drained here, on the GPUI thread, and written to the socket.
                let delivered = this.update(cx, |app, cx| app.poll_browser(cx));
                if delivered.is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }
}

impl RiApp {
    pub(super) fn has_pending_new_session(&self) -> bool {
        self.pending_new_session.is_some()
    }

    pub(super) fn begin_pending_new_session(&mut self) {
        let mut known_sessions: std::collections::HashSet<String> = self
            .state
            .sessions
            .iter()
            .map(|session| session.session_id.clone())
            .collect();
        known_sessions.extend(self.state.session_states.keys().cloned());
        if let Some(active) = &self.state.active_session_id {
            known_sessions.insert(active.clone());
        }
        self.pending_new_session = Some(PendingNewSession { known_sessions });
    }
}

mod composer_handlers;
mod edit;
mod events;
mod files;
mod handlers;
mod model_menu;
mod nav;
mod overlays;
mod page_handlers;
mod prefs;
mod prompt;
mod render;
mod skills;
mod transcript;

impl Focusable for RiApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// Declared in `crate::actions`; re-exported so the UI keeps `app::<Action>` paths.
pub use crate::actions::{
    CopyTranscript, OpenSearch, PasteToComposer, ScrollPageDown, ScrollPageUp, ScrollToBottom,
    ScrollToTop, ToggleChecklist,
};

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([
        // TextInput's own copy and paste win while a field is focused. These
        // cover a transcript span when focus is on the shell.
        KeyBinding::new("cmd-c", CopyTranscript, Some("RiApp")),
        KeyBinding::new("ctrl-c", CopyTranscript, Some("RiApp")),
        KeyBinding::new("cmd-v", PasteToComposer, Some("RiApp")),
        KeyBinding::new("ctrl-v", PasteToComposer, Some("RiApp")),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-n", NewSession, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-shift-f", OpenFiles, None),
        KeyBinding::new("cmd-u", OpenUsage, None),
        KeyBinding::new("cmd-shift-u", OpenLimits, None),
        KeyBinding::new("cmd-b", ToggleSessions, None),
        KeyBinding::new("cmd-shift-t", ToggleTheme, None),
        KeyBinding::new("cmd-shift-b", CycleFrost, None),
        KeyBinding::new("escape", ClosePanel, None),
        KeyBinding::new("cmd-.", Interrupt, None),
        KeyBinding::new("enter", SendPrompt, Some("RiApp")),
        KeyBinding::new("tab", QueueFollowUp, Some("RiApp")),
        KeyBinding::new("shift-enter", InsertNewline, Some("RiApp")),
        KeyBinding::new("ctrl-b", ToggleBrowser, Some("RiApp")),
        // The skill picker stays open while a prompt is written, so a file
        // edited on disk needs a rescan that does not cost the draft.
        KeyBinding::new("ctrl-r", RefreshSkills, Some("RiApp")),
        // The checklist's own control says this key in its tooltip.
        KeyBinding::new("alt-c", ToggleChecklist, Some("RiApp")),
        // The dialog's footer names this key, so it has to be bound.
        KeyBinding::new("cmd-f", OpenSearch, Some("RiApp")),
        KeyBinding::new("cmd-e", ExportSession, None),
        // Saves the section on screen. Global so it works from inside a field,
        // where the reader is when a draft is unsaved.
        KeyBinding::new("cmd-s", SaveSettings, None),
        KeyBinding::new("cmd-shift-a", ToggleArtifact, None),
        KeyBinding::new("cmd-shift-p", TogglePdf, None),
        KeyBinding::new("pageup", ScrollPageUp, Some("RiApp")),
        KeyBinding::new("pagedown", ScrollPageDown, Some("RiApp")),
        KeyBinding::new("home", ScrollToTop, Some("RiApp")),
        KeyBinding::new("end", ScrollToBottom, Some("RiApp")),
    ]);
    bind_input_keys(cx);
}

/// Height hint for transcript items that have not been measured yet.
///
/// A chat transcript has no uniform height, so this is an estimate that only sizes
/// the scrollbar and the scroll extent until real heights replace it. It is applied
/// to the whole batch by `reset_with_uniform_height`, which is the only place it can
/// take effect: `ListState::splice` hardcodes `size_hint: None` (`list.rs`,
/// `splice_focusable`), so items appended one at a time carry no hint. Those are
/// appended at the tail, which is visible, so they are measured as soon as drawn.
mod chrome;
use chrome::{
    ChatScroll, MAX_UPLOAD_BYTES, SessionListOutcome, TRANSCRIPT_HEIGHT_HINT, TranscriptSync,
    authenticated_opens_session, build_workspace_file_url, collect_files, download_to_path,
    encode_workspace_relative_path, file_name, format_file_preview, image_content_blocks,
    page_delta, session_list_outcome, transcript_sync, unique_download_path, worklog_number,
};
pub use chrome::{
    FileKind, composer_steer_hint, delete_all_armed, file_kind, file_kind_label, file_type_word,
    frost_scrim, is_inline_text_previewable, load_fonts, preview_placeholder_for_kind,
    provider_visible, refresh_badge, upload_attachment_path, window_options,
};

#[cfg(test)]
mod multi_session_tests;
#[cfg(test)]
mod tests;
