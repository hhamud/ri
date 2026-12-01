//! Language-aware cached syntax highlighting adapter for tool outputs (`read`,
//! `write`, `edit`, `bash`, `search`, JSON, and unified diffs).
//!
//! Resolves the target file's programming language from both
//! `tool_presentation.file_path` and `tool_args` JSON (`path`, `file_path`,
//! `target_file`, `filename`), then delegates lexing and UI-thread `Rc` LRU
//! caching to [`crate::syntax`].

use crate::syntax::{CachedHighlight, Language, cached_highlight, resolve_hsla, resolve_styles};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::views::chat) struct OutputHighlightSpec {
    pub(in crate::views::chat) lang: Language,
    pub(in crate::views::chat) diff_lang: Option<Language>,
    pub(in crate::views::chat) strip_gutter: bool,
}

impl OutputHighlightSpec {
    /// Subtle language badge for code/config/diff tool outputs, or `None` for generic logs.
    pub(in crate::views::chat) fn badge(self) -> Option<&'static str> {
        match self.lang {
            Language::Terminal | Language::Plain => None,
            Language::Diff => self.diff_lang.map(Language::label).or(Some("diff")),
            other => Some(other.label()),
        }
    }
}

/// Extract a file path from `tool_presentation.file_path` or `tool_args` JSON
/// (`path`, `file_path`, `target_file`, `filename`) without full JSON DOM allocation.
pub(in crate::views::chat) fn extract_tool_file_path<'a>(
    presentation_path: Option<&'a str>,
    tool_args: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(path) = presentation_path.filter(|p| !p.trim().is_empty()) {
        return Some(path);
    }
    let args = tool_args?;
    for key in [
        "\"file_path\"",
        "\"path\"",
        "\"target_file\"",
        "\"filename\"",
    ] {
        if let Some(pos) = args.find(key) {
            let rest = &args[pos + key.len()..];
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix(':') else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let bytes = rest.as_bytes();
            let mut end = 0usize;
            while end < bytes.len() {
                if bytes[end] == b'\\' && end + 1 < bytes.len() {
                    end += 2;
                    continue;
                }
                if bytes[end] == b'"' {
                    let candidate = &rest[..end];
                    if !candidate.trim().is_empty() {
                        return Some(candidate);
                    }
                    break;
                }
                end += 1;
            }
        }
    }
    None
}

pub(in crate::views::chat) fn detect_output_spec(
    tool_name: Option<&str>,
    presentation_path: Option<&str>,
    tool_args: Option<&str>,
    text: &str,
) -> OutputHighlightSpec {
    let file_path = extract_tool_file_path(presentation_path, tool_args);
    let file_lang = file_path.and_then(Language::from_path);

    if file_lang == Some(Language::Diff) || looks_like_diff(text) {
        let inner = file_lang.filter(|&l| l != Language::Diff);
        return OutputHighlightSpec {
            lang: Language::Diff,
            diff_lang: inner,
            strip_gutter: false,
        };
    }

    if let Some(lang) = file_lang {
        let strip_gutter = matches!(tool_name, Some("read" | "write" | "edit"))
            || crate::syntax::line_number_gutter_end(text.lines().next().unwrap_or("")).is_some();
        return OutputHighlightSpec {
            lang,
            diff_lang: None,
            strip_gutter,
        };
    }

    if looks_like_json(text) {
        return OutputHighlightSpec {
            lang: Language::Json,
            diff_lang: None,
            strip_gutter: false,
        };
    }

    OutputHighlightSpec {
        lang: Language::Terminal,
        diff_lang: None,
        strip_gutter: false,
    }
}

fn looks_like_diff(text: &str) -> bool {
    let mut saw_minus_hdr = false;
    let mut saw_plus_hdr = false;
    for line in text.lines().filter(|l| !l.is_empty()).take(8) {
        if line.starts_with("diff --git ") || line.starts_with("@@ ") {
            return true;
        }
        if line.starts_with("--- ") {
            saw_minus_hdr = true;
        } else if line.starts_with("+++ ") {
            saw_plus_hdr = true;
        }
        if saw_minus_hdr && saw_plus_hdr {
            return true;
        }
    }
    false
}

fn looks_like_json(text: &str) -> bool {
    let trimmed = text.trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let first = bytes[0];
    if first != b'{' && first != b'[' {
        return false;
    }
    let rest = trimmed[1..].trim_start().as_bytes();
    let Some(&second) = rest.first() else {
        return false;
    };
    if first == b'{' {
        matches!(second, b'"' | b'}')
    } else {
        matches!(second, b'{' | b'[' | b'"' | b']')
    }
}

pub(in crate::views::chat) fn cached_tool_output(
    text: &str,
    spec: OutputHighlightSpec,
    streaming: bool,
) -> Rc<CachedHighlight> {
    cached_highlight(
        text,
        spec.lang,
        spec.diff_lang,
        spec.strip_gutter,
        streaming,
    )
}

/// Render a cached highlighted tool output body, preserving per-line
/// cross-line text selection and natural line wrapping.
pub(in crate::views::chat) fn highlighted_output_body(
    theme: Theme,
    prose: &Option<ProseHost>,
    id: impl Into<gpui::SharedString>,
    cached: &CachedHighlight,
) -> AnyElement {
    let palette = SyntaxPalette::for_theme(&theme);
    let body_str = cached.source.as_ref();
    let line_count = cached.line_ranges.len();

    match prose {
        Some(host) => {
            let block_id: gpui::SharedString = id.into();
            if line_count == 1 {
                let &(l_start, l_end) = &cached.line_ranges[0];
                let line_spans = cached.line_spans(0);
                let el = selectable_line(
                    block_id,
                    cached.source.clone(),
                    l_start as usize,
                    body_str[l_start as usize..l_end as usize].to_string(),
                    host.clone(),
                );
                return if line_spans.is_empty() {
                    el.into_any_element()
                } else {
                    el.color_spans(resolve_hsla(line_spans, palette))
                        .into_any_element()
                };
            }

            let mut rows = Vec::with_capacity(line_count);
            for (index, &(l_start, l_end)) in cached.line_ranges.iter().enumerate() {
                let l_start = l_start as usize;
                let l_end = l_end as usize;
                let line = &body_str[l_start..l_end];
                let line_spans = cached.line_spans(index);
                let mut el = selectable_line(
                    block_id.clone(),
                    cached.source.clone(),
                    l_start,
                    line.to_string(),
                    host.clone(),
                );
                if !line_spans.is_empty() {
                    el = el.color_spans(resolve_hsla(line_spans, palette));
                }
                rows.push(el.into_any_element());
            }
            div().flex().flex_col().children(rows).into_any_element()
        }
        None => {
            let mut rows = Vec::with_capacity(line_count);
            for (index, &(l_start, l_end)) in cached.line_ranges.iter().enumerate() {
                let line = &body_str[l_start as usize..l_end as usize];
                let line_spans = cached.line_spans(index);
                if line_spans.is_empty() {
                    rows.push(div().child(line.to_string()).into_any_element());
                } else {
                    rows.push(
                        gpui::StyledText::new(line.to_string())
                            .with_highlights(resolve_styles(line_spans, palette))
                            .into_any_element(),
                    );
                }
            }
            div().flex().flex_col().children(rows).into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_file_path_from_tool_args_when_presentation_is_absent() {
        assert_eq!(
            extract_tool_file_path(
                None,
                Some(r#"{"path": "src/views/chat/rich.rs", "offset": 1}"#)
            ),
            Some("src/views/chat/rich.rs")
        );
        assert_eq!(
            extract_tool_file_path(Some("Cargo.toml"), Some(r#"{"path": "other.py"}"#)),
            Some("Cargo.toml")
        );
    }

    #[test]
    fn detects_exact_language_for_read_edit_diff_json_and_terminal() {
        let rust_read = detect_output_spec(
            Some("read"),
            None,
            Some(r#"{"file_path":"src/main.rs"}"#),
            "  1 | #[derive(Debug)]\n  2 | pub fn main() {}",
        );
        assert_eq!(rust_read.lang, Language::Rust);
        assert!(rust_read.strip_gutter);
        assert_eq!(rust_read.badge(), Some("rust"));

        let rust_diff = detect_output_spec(
            Some("edit"),
            Some("src/main.rs"),
            None,
            "@@ -1,2 +1,2 @@\n-let x: i32 = 1;\n+let x: usize = 2;",
        );
        assert_eq!(rust_diff.lang, Language::Diff);
        assert_eq!(rust_diff.diff_lang, Some(Language::Rust));
        assert_eq!(rust_diff.badge(), Some("rust"));

        let ts_read = detect_output_spec(
            Some("read"),
            Some("web/App.tsx"),
            None,
            "export function App(): JSX.Element { return <div />; }",
        );
        assert_eq!(ts_read.lang, Language::TypeScript);
        assert_eq!(ts_read.badge(), Some("ts"));

        let json_out = detect_output_spec(
            Some("web_fetch"),
            None,
            None,
            "{\n  \"ok\": true,\n  \"count\": 3\n}",
        );
        assert_eq!(json_out.lang, Language::Json);

        let bash_out = detect_output_spec(
            Some("bash"),
            None,
            Some(r#"{"command":"cargo test"}"#),
            "[ri-cage] command blocked",
        );
        assert_eq!(bash_out.lang, Language::Terminal);
        assert_eq!(bash_out.badge(), None);
    }

    #[test]
    fn tool_output_cache_reuses_rc_and_isolates_streaming() {
        let spec = OutputHighlightSpec {
            lang: Language::Rust,
            diff_lang: None,
            strip_gutter: true,
        };
        let a = cached_tool_output("  1 | pub fn hi() {}", spec, false);
        let b = cached_tool_output("  1 | pub fn hi() {}", spec, false);
        assert!(Rc::ptr_eq(&a, &b));

        let live1 = cached_tool_output("  1 | pub fn hi()", spec, true);
        let live2 = cached_tool_output("  1 | pub fn hi()", spec, true);
        assert!(Rc::ptr_eq(&live1, &live2));
    }
}
