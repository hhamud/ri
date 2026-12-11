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
    ClosePanel, CycleFrost, ExportSession, InsertNewline, Interrupt, NewSession, NewWorkspace,
    OpenFiles, OpenLimits, OpenSettings, OpenUsage, QueueFollowUp, Quit, RailSlot1, RailSlot2,
    RailSlot3, RailSlot4, RailSlot5, RailSlot6, RailSlot7, RailSlot8, RailSlot9, RefreshSkills,
    SaveSettings, SendPrompt, ToggleArtifact, ToggleBrowser, TogglePdf, ToggleSessions,
    ToggleTheme,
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
    EXECUTION_PANEL_RESIZE_HANDLE, FILES_COLUMN_WIDTH, FONT_SANS, NARROW_SHELL, Theme,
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
use crate::views::settings::{
    GeneralInputs, MachineInputs, SettingsHandlers, SettingsInputs, settings_page,
};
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
    prose: Entity<ProseSelection>,
    search: Entity<TextInput>,
    /// The drawer's own filter field. Separate from `search`, which belongs to
    /// the session search dialog: they filter different lists.
    drawer_search: Entity<TextInput>,
    model_filter: Entity<TextInput>,
    model_menu_scroll: ScrollHandle,
    file_search: Entity<TextInput>,
    delete_confirm: Entity<TextInput>,
    limit_input: Entity<TextInput>,
    backend_input: Entity<TextInput>,
    token_input: Entity<TextInput>,
    serper_key_input: Entity<TextInput>,
    agents_input: Entity<TextInput>,
    skill_name_input: Entity<TextInput>,
    skill_description_input: Entity<TextInput>,
    skill_body_input: Entity<TextInput>,
    skill_editor: Option<skills::SkillEditor>,
    github_input: Entity<TextInput>,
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
    prefs_path: std::path::PathBuf,
    skills_home: Option<std::path::PathBuf>,
    creds: CredentialStore,
    migration: MigrationStatus,
    backend: String,
    focus: FocusHandle,
    pending_new_session: Option<PendingNewSession>,
    github_repo_after_login: bool,
    github_login_started: bool,
    pending_github_clone: bool,
    pending_ssh_workspace: bool,
    pending_prompts: std::collections::VecDeque<String>,
    search_open: bool,
    branch_root: Option<String>,
    transcript: ListState,
    transcript_session: Option<String>,
    transcript_stream_len: usize,
    transcript_reason_len: usize,
    transcript_live: bool,
    transcript_pane_width: f32,
    transcript_extent_px: f32,
    transcript_observed_width: Rc<Cell<f32>>,
    session_bootstrapped: bool,
    run_index: Rc<crate::views::chat::RunIndex>,
    transcript_messages_revision: u64,
    turn_index: Rc<Vec<crate::views::chat::TurnPlace>>,
    turn_work: Rc<crate::views::chat::TurnWorkIndex>,
    execution_plan: Option<Rc<ri_sdk::execution::ExecutionPlan>>,
    session_index_lru: std::collections::VecDeque<CachedSessionIndex>,
    expanded: std::collections::HashSet<String>,
    skill_palette_scroll: ScrollHandle,
    transcript_tail_items: usize,
    jump_pill: LatestPill,
    latest_pill_dismissed: bool,
    diff_cache: std::collections::VecDeque<(
        String,
        String,
        usize,
        Rc<crate::views::diff::ParsedChangeset>,
    )>,
    diff_parse: diff_parse::DiffParseWorker,
    diff_pump_running: bool,
    prewarmed_session: Option<(String, u64)>,
    diff_body: Option<Rc<crate::views::diff::DiffBody>>,
    diff_body_key: Option<crate::views::diff::DiffBodyKey>,
    diff_list: ListState,
    diff_file_list: ListState,
    change_count: ChangeCountCache,
    file_list: crate::views::files::FileListMemo,
    files_requested: Option<(String, std::time::Instant)>,
    cached_handlers: Option<CachedHandlers>,
}

/// Memoises the diff panel's "N changes" badge.
///
/// The badge counts the distinct `tool_presentation.file_path` values across
/// every message of the session. Walking every message and building a `HashSet`
/// on each frame is waste: the answer changes only when the session's messages
/// do, and the reducer bumps `messages_revision` for every one of those changes.
/// Semantics are unchanged — distinct paths, across all messages, including the
/// ones the transcript has collapsed.
#[derive(Debug, Default)]
pub struct ChangeCountCache {
    key: Option<(String, usize, u64)>,
    count: usize,
}

impl ChangeCountCache {
    pub fn count(&mut self, state: &AppState) -> usize {
        let Some(session) = state.current_session() else {
            self.key = None;
            self.count = 0;
            return 0;
        };
        let key = (
            state.active_session_id.clone().unwrap_or_default(),
            session.messages.len(),
            session.messages_revision,
        );
        if self.key.as_ref() != Some(&key) {
            self.count = Self::compute(state);
            self.key = Some(key);
        }
        self.count
    }

    /// Forget the memo; the next `count` recomputes the walk.
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    fn compute(state: &AppState) -> usize {
        let Some(session) = state.current_session() else {
            return 0;
        };
        let mut paths = std::collections::HashSet::new();
        for message in &session.messages {
            if let Some(path) = message
                .tool_presentation
                .as_ref()
                .and_then(|presentation| presentation.file_path.as_ref())
            {
                paths.insert(path.as_str());
            }
        }
        paths.len()
    }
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

#[cfg(feature = "visual-capture")]
#[allow(dead_code)]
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
        let model_nav_app = cx.entity();
        model_filter.update(cx, |input, _| {
            input.offer_vertical_nav(Rc::new(move |delta, _draft, cx| {
                model_nav_app.update(cx, |this, cx| this.model_highlight_taken(delta, cx))
            }));
        });
        let browser_address = cx.new(|cx| {
            TextInput::new(cx, "https://example.com", theme, "browser-address").compact()
        });
        let prefs = crate::platform::DesktopPrefs::load_from(&prefs_path).unwrap_or_default();
        let drawer_search =
            cx.new(|cx| TextInput::new(cx, "Search sessions…", theme, "drawer-search").compact());
        let mut this = Self {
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
            drawer_search,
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
            diff_parse: diff_parse::DiffParseWorker::start(),
            diff_pump_running: false,
            prewarmed_session: None,
            diff_body: None,
            diff_body_key: None,
            diff_list: ListState::new(0, ListAlignment::Top, px(240.)),
            diff_file_list: ListState::new(0, ListAlignment::Top, px(240.)),
            change_count: ChangeCountCache::default(),
            file_list: crate::views::files::FileListMemo::default(),
            files_requested: None,
            cached_handlers: None,
        };
        cx.observe(&this.search, |app, input, cx| {
            app.state.session_query = input.read(cx).text();
            cx.notify();
        })
        .detach();
        cx.observe(&this.drawer_search, |app, input, cx| {
            let query = input.read(cx).text();
            if query != app.state.drawer_query {
                app.dispatch(ChatAction::SetDrawerQuery { query }, cx);
            }
        })
        .detach();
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
        let policy = this.state.cage_policy.clone();
        this.fill_cage_inputs(&policy, cx);
        this.transport.connect(None);
        this.pump_events(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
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
mod diff_parse;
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

pub use crate::actions::{
    CopyTranscript, OpenSearch, PasteToComposer, ScrollPageDown, ScrollPageUp, ScrollToBottom,
    ScrollToTop, ToggleChecklist,
};

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([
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
        KeyBinding::new("cmd-shift-n", NewWorkspace, None),
        // The rail's slots, in the order they are drawn.
        KeyBinding::new("cmd-1", RailSlot1, None),
        KeyBinding::new("cmd-2", RailSlot2, None),
        KeyBinding::new("cmd-3", RailSlot3, None),
        KeyBinding::new("cmd-4", RailSlot4, None),
        KeyBinding::new("cmd-5", RailSlot5, None),
        KeyBinding::new("cmd-6", RailSlot6, None),
        KeyBinding::new("cmd-7", RailSlot7, None),
        KeyBinding::new("cmd-8", RailSlot8, None),
        KeyBinding::new("cmd-9", RailSlot9, None),
        KeyBinding::new("escape", ClosePanel, None),
        KeyBinding::new("cmd-.", Interrupt, None),
        KeyBinding::new("enter", SendPrompt, Some("RiApp")),
        KeyBinding::new("tab", QueueFollowUp, Some("RiApp")),
        KeyBinding::new("shift-enter", InsertNewline, Some("RiApp")),
        KeyBinding::new("ctrl-b", ToggleBrowser, Some("RiApp")),
        KeyBinding::new("ctrl-r", RefreshSkills, Some("RiApp")),
        KeyBinding::new("alt-c", ToggleChecklist, Some("RiApp")),
        KeyBinding::new("cmd-f", OpenSearch, Some("RiApp")),
        KeyBinding::new("cmd-e", ExportSession, None),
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
