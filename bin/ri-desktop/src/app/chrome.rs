use gpui::{
    App, Bounds, InteractiveElement, IntoElement, SharedString, Styled, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, point, px, size,
};
use ri_sdk::config::ProviderCategory;
use ri_sdk::protocol::SessionSummaryData;

use crate::state::{AppState, ContentBlock, ProviderRefreshState, ProviderTab};
use crate::theme::{
    DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, Frost, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
    TRAFFIC_LIGHT_X, TRAFFIC_LIGHT_Y, Theme,
};

pub(super) const TRANSCRIPT_HEIGHT_HINT: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatScroll {
    PageUp,
    PageDown,
    Top,
    End,
}

/// Distance for one page of the transcript. Negative moves toward older
/// messages. A short overlap keeps the edge of the previous page on screen.
/// Before the list has been measured, use a desktop-sized page.
pub(super) fn page_delta(viewport_h: f32, up: bool) -> f32 {
    let page = if viewport_h > 80. {
        (viewport_h - 48.).max(32.)
    } else {
        480.
    };
    if up { -page } else { page }
}

/// What the virtualized transcript should be told when it is reconciled with the
/// session. Extracted from `sync_transcript` so the decisions are testable without
/// a window, since they are the part virtualization can get wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TranscriptSync {
    /// A different session: the indices refer to different messages, so resize
    /// from scratch and return to the tail.
    Reset(usize),
    /// Items were appended; keep every existing measured height.
    Append { from: usize, count: usize },
    /// The history shrank (edited or removed); resize without renumbering.
    Shrink(usize),
    /// Structurally unchanged.
    Unchanged,
}

/// Decide how to reconcile the transcript list with the session.
pub(super) fn worklog_number(id: &str) -> Option<u32> {
    let rest = id.strip_prefix("worklog-")?;
    if rest.is_empty() || rest.contains(':') {
        return None;
    }
    rest.parse().ok()
}

pub(super) fn transcript_sync(session_changed: bool, want: usize, have: usize) -> TranscriptSync {
    if session_changed {
        TranscriptSync::Reset(want)
    } else if want > have {
        TranscriptSync::Append {
            from: have,
            count: want - have,
        }
    } else if want < have {
        TranscriptSync::Shrink(want)
    } else {
        TranscriptSync::Unchanged
    }
}

/// Decide what a `SessionsList` reply should cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SessionListOutcome {
    /// Attach to this session.
    Attach(String),
    /// Create a session, because none exist and this is the launch bootstrap.
    Create,
    /// Leave the active session alone.
    Nothing,
}

/// Decide what to do when the server reports the session list.
///
/// Creating a session eagerly on the first list means the first prompt is echoed
/// locally the moment it is submitted, instead of waiting for a
/// `new_session` -> `Authenticated` round trip first. At the measured ~358 ms
/// round trip that wait was the most visible latency in the app.
///
/// It is deliberately limited to the first list after launch: deleting every
/// session later must leave the drawer empty, matching Electron, rather than
/// immediately spawning a replacement.
pub(super) fn session_list_outcome(
    sessions: &[SessionSummaryData],
    active_session_id: Option<&str>,
    pending_new_session: bool,
    bootstrapped: bool,
) -> SessionListOutcome {
    if active_session_id.is_some() || pending_new_session {
        return SessionListOutcome::Nothing;
    }
    // Archived sessions are never auto-attached: they stay resumable but the
    // fresh launch opens a working session, matching the empty-list path below.
    if let Some(first) = sessions.iter().find(|session| !session.is_archived) {
        return SessionListOutcome::Attach(first.session_id.clone());
    }
    if bootstrapped {
        SessionListOutcome::Nothing
    } else {
        SessionListOutcome::Create
    }
}

/// Whether an `Authenticated` frame is the session the app is waiting to open,
/// rather than a report about one it already shows or tracks in the background.
///
/// Only a frame that owes a history replay opens a transcript: the replies to
/// `NewSession` and `AttachSession`. A bare state echo answers a config command
/// — a thinking-level change, say — and names whichever session the connection
/// still holds, which is not necessarily the one on screen. Background sessions
/// also broadcast `Authenticated` with `history_replay_expected: true` when a
/// turn finishes; ignoring sessions that were already known when creation began
/// (or already loaded into `session_states` when no session is active) prevents
/// a running session from stealing `pending_new_session` or yanking the view.
pub(super) fn authenticated_opens_session(
    session_id: &str,
    history_replay_expected: bool,
    pending_new_session: Option<&std::collections::HashSet<String>>,
    active_session_id: Option<&str>,
    already_loaded_session: bool,
) -> bool {
    if !history_replay_expected {
        return false;
    }
    if let Some(known_before_create) = pending_new_session {
        return !known_before_create.contains(session_id);
    }
    active_session_id.is_none() && !already_loaded_session
}

/// Shell-level scrim. Its alpha is 0 at every frost level.
///
/// Glass is the surface alpha alone ([`crate::theme::Frost::alphas`]). A dim
/// under a 70% canvas would composite a second time and the default would no
/// longer read as 70%. The element stays so captures can keep calling it.
pub fn frost_scrim(theme: Theme, frost: Frost) -> impl IntoElement {
    div()
        .id("frost-scrim")
        .absolute()
        .inset_0()
        .bg(theme.scrim(frost))
}

/// The window the app runs in.
///
/// Surfaces are opaque (`Frost::Off`). The window background is opaque too, so
/// the desktop does not show through the canvas the way a blurred visual-effect
/// view would. The titlebar stays transparent only so the sidebar and header
/// paint into that band under the traffic lights.
pub fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(
        None,
        size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
        cx,
    );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        #[cfg(target_os = "macos")]
        window_background: WindowBackgroundAppearance::Opaque,
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("RI")),
            appears_transparent: true,
            traffic_light_position: Some(point(px(TRAFFIC_LIGHT_X), px(TRAFFIC_LIGHT_Y))),
        }),
        ..Default::default()
    }
}

pub fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        std::borrow::Cow::Borrowed(
            include_bytes!("../../assets/fonts/Geist-Variable.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../../assets/fonts/Geist-Italic-Variable.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../../assets/fonts/GeistMono-Variable.ttf").as_slice(),
        ),
    ])?;
    Ok(())
}

pub(super) fn encode_workspace_relative_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            percent_encoding::utf8_percent_encode(seg, percent_encoding::NON_ALPHANUMERIC)
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn build_workspace_file_url(
    backend: &str,
    workspace_id: &str,
    path: &str,
    token: &str,
) -> anyhow::Result<String> {
    let encoded_workspace =
        percent_encoding::utf8_percent_encode(workspace_id, percent_encoding::NON_ALPHANUMERIC);
    let encoded_path = encode_workspace_relative_path(path);
    let raw = format!(
        "{}/files/{encoded_workspace}/{encoded_path}",
        backend.trim_end_matches('/')
    );
    let mut url = url::Url::parse(&raw)?;
    if !token.is_empty() {
        url.query_pairs_mut().append_pair("token", token);
    }
    Ok(url.into())
}

pub(super) fn file_name(path: &str) -> &str {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("download")
}

pub(super) fn unique_download_path(directory: &std::path::Path, name: &str) -> std::path::PathBuf {
    let safe_name = file_name(name);
    let initial = directory.join(safe_name);
    if !initial.exists() {
        return initial;
    }
    let file = std::path::Path::new(safe_name);
    let stem = file
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("download");
    let extension = file.extension().and_then(|value| value.to_str());
    for suffix in 1..10_000 {
        let candidate_name = match extension {
            Some(extension) => format!("{stem} ({suffix}).{extension}"),
            None => format!("{stem} ({suffix})"),
        };
        let candidate = directory.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!("{stem}-{}", uuid::Uuid::new_v4()))
}

pub(super) async fn download_to_path(url: &str, target: &std::path::Path) -> anyhow::Result<()> {
    let response = crate::transport::shared_http_client()
        .get(url)
        .send()
        .await?
        .error_for_status()?;
    let bytes = response.bytes().await?;
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(target, bytes).await?;
    Ok(())
}

pub(super) fn format_file_preview(result: Result<String, super::files::PreviewError>) -> String {
    match result {
        Ok(body) => {
            // Mirror Electron's TextPreview: binary guard + ~20k char slice.
            if body.contains('\u{0}') || body.len() > 200_000 {
                "(binary or too large to preview)".into()
            } else {
                body.chars().take(20_000).collect()
            }
        }
        Err(err) => err.to_string(),
    }
}

/// What a workspace file is, as the row's glyph and preview treatment need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Pdf,
    Code,
    Text,
    Other,
}

impl FileKind {
    /// The glyph a row leads with. The letter or shape carries the type, so the
    /// tile's tint is never the only thing that says it.
    pub fn icon(self) -> crate::components::Icon {
        use crate::components::Icon;
        match self {
            FileKind::Image => Icon::FileImage,
            FileKind::Pdf | FileKind::Text => Icon::FileText,
            FileKind::Code => Icon::FileCode,
            FileKind::Other => Icon::Paperclip,
        }
    }
}

/// The extension, lowercased, or empty when the name has none.
fn file_extension(name: &str) -> String {
    name.rsplit('.')
        .next()
        .filter(|ext| !ext.is_empty() && *ext != name)
        .unwrap_or("")
        .to_ascii_lowercase()
}

const CODE_EXTENSIONS: [&str; 21] = [
    "rs", "ts", "tsx", "js", "jsx", "py", "go", "java", "c", "cpp", "h", "css", "html", "json",
    "toml", "yaml", "yml", "sh", "bash", "sql", "xml",
];

/// Classify a file by mime first, then by the extension its name carries.
pub fn file_kind(name: &str, mime: &str) -> FileKind {
    if mime.starts_with("image/") {
        return FileKind::Image;
    }
    if mime.contains("pdf") {
        return FileKind::Pdf;
    }
    let ext = file_extension(name);
    if ext == "svg" {
        return FileKind::Image;
    }
    if ext == "pdf" {
        return FileKind::Pdf;
    }
    if CODE_EXTENSIONS.contains(&ext.as_str()) {
        return FileKind::Code;
    }
    match ext.as_str() {
        "md" | "mdx" | "txt" | "csv" | "log" => FileKind::Text,
        _ => FileKind::Other,
    }
}

/// Short kind badge for a workspace file, mirroring Electron's
/// image/PDF/text icon treatment (`FilesPage.tsx`).
pub fn file_kind_label(name: &str, mime: &str) -> &'static str {
    match file_kind(name, mime) {
        FileKind::Image => "IMG",
        FileKind::Pdf => "PDF",
        FileKind::Code => "CODE",
        FileKind::Text => {
            if file_extension(name) == "md" || file_extension(name) == "mdx" {
                "MD"
            } else {
                "TEXT"
            }
        }
        FileKind::Other => "FILE",
    }
}

/// The type word a file row leads its metadata with: `PNG`, `PDF`, `MD`, or the
/// kind when the extension says nothing (`FILE`).
pub fn file_type_word(name: &str, mime: &str) -> String {
    let ext = file_extension(name);
    // `jpeg` is spelled `jpg` in the row: the word names the format, not the
    // mime subtype.
    let word = match ext.as_str() {
        "jpeg" => "JPG".to_string(),
        "" => String::new(),
        _ => ext.to_ascii_uppercase(),
    };
    if word.len() > 5 || !word.chars().all(|c| c.is_ascii_alphanumeric()) {
        return file_kind_label(name, mime).to_string();
    }
    if word.is_empty() {
        file_kind_label(name, mime).to_string()
    } else {
        word
    }
}

/// Whether Electron would render an inline text preview for this file
/// (`isPreviewable` in `FilesPage.tsx`: images/PDFs get native views,
/// listed text/code extensions get `TextPreview`).
pub fn is_inline_text_previewable(name: &str, mime: &str) -> bool {
    if mime.starts_with("image/") || mime.contains("pdf") {
        return false;
    }
    matches!(
        name.rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "txt"
            | "md"
            | "mdx"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "py"
            | "go"
            | "java"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "sh"
            | "css"
            | "html"
            | "xml"
            | "csv"
            | "log"
    )
}

/// Placeholder body for kinds without a native GPUI raster/view yet
/// (images, PDFs, non-text binaries). View/Download stay available.
pub fn preview_placeholder_for_kind(name: &str, mime: &str, size: u64) -> Option<String> {
    if is_inline_text_previewable(name, mime) {
        return None;
    }
    let kind = if mime.starts_with("image/") {
        "image"
    } else if mime.contains("pdf") {
        "PDF"
    } else {
        "binary"
    };
    Some(format!(
        "Preview not available for this {kind} file type\n{mime} · {} · use View or Download",
        format_preview_size(size),
    ))
}

pub(super) fn format_preview_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f32 / 1_048_576.0)
    } else if bytes >= 1_024 {
        format!("{:.1} KB", bytes as f32 / 1_024.0)
    } else {
        format!("{bytes} B")
    }
}

pub(super) const ATTACH_MAX_DEPTH: usize = 32;
pub(super) const ATTACH_MAX_FILES: usize = 500;
/// Maximum single-file size accepted for workspace upload.
pub(super) const MAX_UPLOAD_BYTES: u64 = 32 * 1_048_576;

/// The name and workspace-relative path the server stores for an upload.
/// `path: null` always lands in `shared/`.
pub fn upload_attachment_path(name: &str) -> (String, String) {
    let safe = sanitize_upload_name(name);
    let stored = format!("shared/{safe}");
    (safe, stored)
}

pub(super) fn sanitize_upload_name(name: &str) -> String {
    let base = name
        .rsplit('/')
        .next()
        .unwrap_or("file")
        .chars()
        .filter(|c| !c.is_control() && *c != '\\' && *c != ':')
        .take(120)
        .collect::<String>();
    if base.is_empty() || base == "." || base == ".." {
        "file".to_string()
    } else {
        base
    }
}

pub(super) fn collect_files(paths: &[std::path::PathBuf], out: &mut Vec<std::path::PathBuf>) {
    let mut visited = std::collections::HashSet::new();
    collect_files_inner(paths, out, &mut visited, 0);
}

pub(super) fn collect_files_inner(
    paths: &[std::path::PathBuf],
    out: &mut Vec<std::path::PathBuf>,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
) {
    if depth > ATTACH_MAX_DEPTH || out.len() >= ATTACH_MAX_FILES {
        return;
    }
    for path in paths {
        if out.len() >= ATTACH_MAX_FILES {
            return;
        }
        let Ok(canon) = path.canonicalize() else {
            continue;
        };
        if !visited.insert(canon.clone()) {
            continue;
        }
        if canon.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&canon) {
                let children: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
                collect_files_inner(&children, out, visited, depth + 1);
            }
        } else if canon.is_file() {
            out.push(canon);
        }
    }
}

/// Whether to show Electron's "Enter to steer · Tab to queue follow-up"
/// hint: processing, composer non-empty, nothing queued yet.
pub fn composer_steer_hint(state: &AppState, composer_text: &str) -> bool {
    let processing = state.current_session().is_some_and(|s| s.is_processing);
    let queued_empty = state
        .current_session()
        .is_none_or(|s| s.queued_prompts.is_empty());
    processing && !composer_text.trim().is_empty() && queued_empty
}

/// Whether the typed delete-all confirmation matches Electron's gate:
/// the Delete All action only fires once the user types exactly DELETE ALL.
pub fn delete_all_armed(text: &str) -> bool {
    text == "DELETE ALL"
}

/// Whether a provider row belongs on the active tab and matches the search
/// query (Electron's ProviderTable filter: category + name/URL substring).
pub fn provider_visible(
    category: &ProviderCategory,
    tab: ProviderTab,
    name: &str,
    api_url: &str,
    query: &str,
) -> bool {
    let on_tab = match tab {
        ProviderTab::Llm => matches!(category, ProviderCategory::Llm),
        ProviderTab::Misc => matches!(category, ProviderCategory::Misc),
    };
    if !on_tab {
        return false;
    }
    let q = query.trim().to_lowercase();
    q.is_empty() || name.to_lowercase().contains(&q) || api_url.to_lowercase().contains(&q)
}

/// Status badge text for a provider row (Electron's getStatusBadge).
pub fn refresh_badge(state: ProviderRefreshState) -> &'static str {
    match state {
        ProviderRefreshState::Refreshing => "Refreshing",
        ProviderRefreshState::Failed => "Failed",
        ProviderRefreshState::Idle => "Ready",
    }
}

pub(super) fn is_image_name(name: &str) -> bool {
    matches!(
        name.rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
    )
}

pub(super) fn image_content_blocks(
    content: &str,
    attachments: &[(String, String)],
) -> Option<Vec<ContentBlock>> {
    let images: Vec<&str> = attachments
        .iter()
        .filter(|(name, _)| is_image_name(name))
        .map(|(name, _)| name.as_str())
        .collect();
    if images.is_empty() {
        return None;
    }
    let mut blocks = vec![ContentBlock::Text {
        text: content.to_string(),
    }];
    for name in images {
        blocks.push(ContentBlock::ImageUrl {
            url: format!("/files/{name}"),
            detail: None,
            name: Some(name.to_string()),
        });
    }
    Some(blocks)
}

#[cfg(test)]
mod kind_tests {
    use super::{FileKind, file_kind, file_kind_label, file_type_word};

    /// The type word names the format a reader knows: the extension, in the
    /// upper case a file manager uses.
    #[test]
    fn the_type_word_reads_the_extension_it_was_given() {
        assert_eq!(file_type_word("invoice.png", "image/png"), "PNG");
        assert_eq!(file_type_word("photo.jpeg", "image/jpeg"), "JPG");
        assert_eq!(file_type_word("report.pdf", "application/pdf"), "PDF");
        assert_eq!(file_type_word("notes.md", ""), "MD");
        assert_eq!(file_type_word("main.rs", ""), "RS");
        // Nothing to name: fall back to the kind rather than an empty line.
        assert_eq!(file_type_word("LICENSE", ""), "FILE");
        // A double extension names its last part: the archive is a gzip.
        assert_eq!(file_type_word("archive.tar.gz", ""), "GZ");
    }

    /// The glyph decides what the tile draws, and the label still reads the way
    /// the old badge did.
    #[test]
    fn a_file_is_classified_once_for_its_glyph_and_its_label() {
        assert_eq!(file_kind("photo.png", "image/png"), FileKind::Image);
        assert_eq!(file_kind("logo.svg", ""), FileKind::Image);
        assert_eq!(file_kind("report.pdf", ""), FileKind::Pdf);
        assert_eq!(file_kind("main.rs", ""), FileKind::Code);
        assert_eq!(file_kind("notes.md", ""), FileKind::Text);
        assert_eq!(file_kind("LICENSE", ""), FileKind::Other);
        assert_eq!(file_kind_label("photo.png", "image/png"), "IMG");
        assert_eq!(file_kind_label("notes.md", ""), "MD");
        assert_eq!(file_kind_label("main.rs", ""), "CODE");
        assert_eq!(file_kind_label("log.txt", ""), "TEXT");
        assert_eq!(file_kind_label("LICENSE", ""), "FILE");
    }
}
