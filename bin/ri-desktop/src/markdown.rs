//! Markdown parsing for chat messages.
//!
//! There is deliberately **no cache here.** An earlier revision memoized
//! `md_blocks` per message in a content-keyed map with a byte budget and FIFO
//! eviction, because the whole history was re-parsed on every frame. Virtualizing
//! the transcript removed that premise: `list()` asks for roughly the visible
//! window, so per-frame parse is proportional to what is on screen rather than to
//! the transcript.
//!
//! With the window at ~15 messages and parsing at ~9 ns/byte (measured: 0.313 ms
//! for 160 messages / 33.5 KB), a ~30 KB window re-parses in ~0.27 ms against a
//! 16.7 ms frame budget, in which laying out and painting those same messages
//! already costs ~1.5 ms. That is ~1.6% of a frame, which does not justify a byte
//! budget, an eviction policy, an `Rc<str>`-keyed map, and a special case to keep
//! the streaming buffer out of it.
//!
//! Dropping it also removes a cost it caused: holding blocks in an `Rc` forced
//! `markdown_block` to borrow and therefore clone every text run on every frame.
//! Owning the blocks lets the renderer move the payloads into the element tree
//! instead, so this is cheaper in steady state, not merely simpler. `MdBlock` can
//! likewise hold plain `String` rather than a shared string.
//!
//! **Reversal condition:** if per-frame parse ever exceeds ~10% of the frame
//! budget, do not reinstate that design — add a per-index memo (one slot per
//! message, invalidated when its content changes), which needs no hashing, no
//! budget, and no eviction policy.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// A block of rendered markdown. Text keeps blank-line separators inline; code,
/// tables, headings, and list items become their own elements so they can be
/// styled distinctly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Text(String),
    Code {
        lang: String,
        body: String,
    },
    Table {
        cols: usize,
        cells: Vec<String>,
    },
    Heading {
        level: u8,
        text: String,
    },
    /// `ordered` is true for `1.` items. Nested items stay separate blocks;
    /// each extra depth is two leading spaces in `text`.
    ListItem {
        text: String,
        ordered: bool,
    },
}

mod tables;
use tables::{finalize_table_cells, promote_text_tables, tables_in_text};

fn indented_item(depth: usize, raw: &str) -> String {
    let body = raw.trim();
    if depth == 0 || body.is_empty() {
        body.to_string()
    } else {
        let mut out = String::with_capacity(depth * 2 + body.len());
        for _ in 0..depth {
            out.push_str("  ");
        }
        out.push_str(body);
        out
    }
}

fn push_text(blocks: &mut Vec<MdBlock>, current: &mut String) {
    if current.is_empty() {
        return;
    }
    let taken = std::mem::take(current);
    if !taken.as_bytes().contains(&b'|') {
        blocks.push(MdBlock::Text(taken));
    } else {
        blocks.extend(promote_text_tables(&taken));
    }
}

/// A fence with no language, or an explicit markdown fence, is the model
/// wrapping a table. A rust (or other) fence keeps the pipes as source.
fn markdownish_lang(lang: &str) -> bool {
    let lang = lang.trim();
    lang.is_empty()
        || lang.eq_ignore_ascii_case("md")
        || lang.eq_ignore_ascii_case("markdown")
        || lang.eq_ignore_ascii_case("gfm")
}

fn push_code(blocks: &mut Vec<MdBlock>, fenced: bool, lang: String, body: String) {
    if !body.is_empty()
        && (!fenced || markdownish_lang(&lang))
        && body.as_bytes().contains(&b'|')
        && let Some(promoted) = tables_in_text(&body)
    {
        blocks.extend(promoted);
        return;
    }
    blocks.push(MdBlock::Code { lang, body });
}

/// Emit the innermost open list item. `keep` leaves the frame open so a parent
/// item can continue after a nested list or a code block.
fn emit_item(blocks: &mut Vec<MdBlock>, items: &mut Vec<(bool, String)>, keep: bool) {
    let depth = items.len().saturating_sub(1);
    let Some((ordered, text)) = items.last_mut() else {
        return;
    };
    let rendered = indented_item(depth, text);
    let ordered = *ordered;
    text.clear();
    if !keep {
        items.pop();
    }
    if !rendered.is_empty() {
        blocks.push(MdBlock::ListItem {
            text: rendered,
            ordered,
        });
    }
}

/// Parse markdown into renderable blocks.
///
/// UTF-8 throughout; the caller is responsible for any UTF-16 conversion at the
/// protocol boundary (see `crate::editor`).
pub fn md_blocks(src: &str) -> Vec<MdBlock> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);
    let parser = Parser::new_ext(src, options);
    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut current = String::new();
    let mut code_lang = String::new();
    let mut in_code = false;
    let mut code_fenced = false;
    let mut table_cells: Vec<String> = Vec::new();
    let mut table_row_lens: Vec<usize> = Vec::new();
    let mut row_cell_count = 0usize;
    let mut cell = String::new();
    let mut in_table = false;
    let mut in_cell = false;
    let mut heading: Option<u8> = None;
    let mut heading_text = String::new();
    // Outermost list first. `true` means an ordered (`1.`) list.
    let mut list_ordered: Vec<bool> = Vec::new();
    // Innermost item last: `(ordered, text)`.
    let mut items: Vec<(bool, String)> = Vec::new();

    for event in parser {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                push_text(&mut blocks, &mut current);
                emit_item(&mut blocks, &mut items, true);
                in_code = true;
                code_fenced = matches!(kind, CodeBlockKind::Fenced(_));
                code_lang = match kind {
                    CodeBlockKind::Fenced(lang) => lang.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
            }
            Event::End(TagEnd::CodeBlock) => {
                push_code(
                    &mut blocks,
                    code_fenced,
                    std::mem::take(&mut code_lang),
                    std::mem::take(&mut current),
                );
                in_code = false;
            }
            Event::Start(Tag::Table(_)) => {
                push_text(&mut blocks, &mut current);
                in_table = true;
                table_cells.clear();
                table_row_lens.clear();
            }
            Event::End(TagEnd::Table) => {
                in_table = false;
                if !table_row_lens.is_empty() {
                    let (cols, cells) =
                        finalize_table_cells(&table_row_lens, std::mem::take(&mut table_cells));
                    table_row_lens.clear();
                    if cols > 0 {
                        blocks.push(MdBlock::Table { cols, cells });
                    }
                }
            }
            Event::Start(Tag::TableRow | Tag::TableHead) => {
                row_cell_count = 0;
            }
            Event::End(TagEnd::TableRow | TagEnd::TableHead) => {
                if row_cell_count > 0 {
                    table_row_lens.push(row_cell_count);
                    row_cell_count = 0;
                }
            }
            Event::Start(Tag::TableCell) => {
                in_cell = true;
                cell.clear();
            }
            Event::End(TagEnd::TableCell) => {
                in_cell = false;
                table_cells.push(std::mem::take(&mut cell));
                row_cell_count += 1;
            }
            Event::Start(Tag::Heading { level, .. }) if !in_code && !in_table => {
                push_text(&mut blocks, &mut current);
                heading = Some(level as u8);
                heading_text.clear();
            }
            Event::End(TagEnd::Heading(level)) if heading.is_some() => {
                blocks.push(MdBlock::Heading {
                    level: level as u8,
                    text: std::mem::take(&mut heading_text).trim().to_string(),
                });
                heading = None;
            }
            Event::Start(Tag::List(start)) if !in_code && !in_table => {
                // Finish the parent item's prose before its nested list so the
                // child items are siblings in the block list, not swallowed text.
                emit_item(&mut blocks, &mut items, true);
                push_text(&mut blocks, &mut current);
                list_ordered.push(start.is_some());
            }
            Event::End(TagEnd::List(_)) => {
                list_ordered.pop();
            }
            Event::Start(Tag::Item) if !in_code && !in_table => {
                push_text(&mut blocks, &mut current);
                items.push((list_ordered.last().copied().unwrap_or(false), String::new()));
            }
            Event::End(TagEnd::Item) if heading.is_none() && !in_code => {
                emit_item(&mut blocks, &mut items, false);
            }
            Event::Text(t) | Event::Code(t) => {
                if in_cell {
                    cell.push_str(&t);
                } else if heading.is_some() {
                    heading_text.push_str(&t);
                } else if !in_code && let Some((_, text)) = items.last_mut() {
                    text.push_str(&t);
                } else {
                    current.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if in_cell {
                    cell.push(' ');
                } else if heading.is_some() {
                    heading_text.push(' ');
                } else if !in_code && let Some((_, text)) = items.last_mut() {
                    text.push('\n');
                } else {
                    current.push('\n');
                }
            }
            Event::End(TagEnd::Paragraph)
                if !in_table && !in_code && heading.is_none() && items.is_empty() =>
            {
                current.push_str("\n\n");
            }
            _ => {}
        }
    }
    if !current.is_empty() {
        if in_code {
            push_code(&mut blocks, code_fenced, code_lang, current);
        } else if !current.as_bytes().contains(&b'|') {
            blocks.push(MdBlock::Text(current));
        } else {
            blocks.extend(promote_text_tables(&current));
        }
    }
    if blocks.is_empty() {
        blocks.push(MdBlock::Text(src.to_string()));
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_code_and_tables() {
        let blocks =
            md_blocks("hello\n\n```rust\nlet x = 1;\n```\n\n| a | b |\n| - | - |\n| 1 | 2 |\n");
        assert!(matches!(blocks[0], MdBlock::Text(ref t) if t.contains("hello")));
        assert!(matches!(
            blocks[1],
            MdBlock::Code { ref lang, ref body } if lang == "rust" && body.contains("let x = 1;")
        ));
        assert!(matches!(
            blocks[2],
            MdBlock::Table { cols: 2, ref cells }
                if cells.len() == 4 && cells[0] == "a" && cells[1] == "b"
        ));
    }

    #[test]
    fn pipe_tables_without_a_leading_bar_render() {
        let blocks = md_blocks("Here is a table:\na | b\n---|---\n1 | 2\n");
        assert!(
            matches!(&blocks[0], MdBlock::Text(text) if text.contains("Here is a table:")),
            "{blocks:?}"
        );
        assert_eq!(
            blocks[1],
            MdBlock::Table {
                cols: 2,
                cells: vec!["a".into(), "b".into(), "1".into(), "2".into()],
            }
        );
    }

    #[test]
    fn a_mismatched_separator_still_renders() {
        let blocks = md_blocks("| a | b |\n| --- | --- | --- |\n| 1 | 2 |\n");
        assert!(
            matches!(
                &blocks[0],
                MdBlock::Table { cols: 2, cells } if cells == &["a", "b", "1", "2"]
            ),
            "{blocks:?}"
        );
    }

    #[test]
    fn a_table_collapsed_onto_one_line_renders() {
        let blocks = md_blocks("| a | b | | --- | --- | | 1 | 2 |\n");
        assert!(
            matches!(
                &blocks[0],
                MdBlock::Table { cols: 2, cells }
                    if cells.len() == 4 && cells[0] == "a" && cells[3] == "2"
            ),
            "{blocks:?}"
        );
        let joined = md_blocks("| a | b || --- | --- || 1 | 2 |\n");
        assert!(
            matches!(&joined[0], MdBlock::Table { cols: 2, cells } if &cells[..2] == ["a", "b"]),
            "{joined:?}"
        );
    }

    #[test]
    fn an_unlabeled_fence_that_is_only_a_table_renders() {
        let blocks = md_blocks("```\n| a | b |\n| --- | --- |\n| 1 | 2 |\n```\n");
        assert!(
            matches!(&blocks[0], MdBlock::Table { cols: 2, cells } if &cells[..2] == ["a", "b"]),
            "{blocks:?}"
        );
        let indented = md_blocks("    | a | b |\n    | --- | --- |\n    | 1 | 2 |\n");
        assert!(
            matches!(&indented[0], MdBlock::Table { .. }),
            "{indented:?}"
        );
        let source = md_blocks("```rust\n| a | b |\n| --- | --- |\n| 1 | 2 |\n```\n");
        assert!(
            matches!(&source[0], MdBlock::Code { lang, .. } if lang == "rust"),
            "{source:?}"
        );
    }

    #[test]
    fn promoted_table_cells_drop_inline_markers() {
        let blocks = md_blocks("**Name** | `role`\n---|---\nAda | eng\n");
        assert_eq!(
            blocks[0],
            MdBlock::Table {
                cols: 2,
                cells: vec!["Name".into(), "role".into(), "Ada".into(), "eng".into()],
            }
        );
    }

    #[test]
    fn a_pipe_in_prose_is_not_a_table() {
        let blocks = md_blocks("Use a | b in prose.\n");
        assert!(matches!(&blocks[0], MdBlock::Text(text) if text.contains("a | b")));
        assert!(
            blocks
                .iter()
                .all(|block| !matches!(block, MdBlock::Table { .. }))
        );
    }

    #[test]
    fn empty_input_still_yields_a_block() {
        assert_eq!(md_blocks(""), vec![MdBlock::Text(String::new())]);
    }

    /// Paragraph breaks stay in text. List items are their own blocks.
    #[test]
    fn lists_and_paragraph_breaks_survive() {
        let blocks = md_blocks("one\n\ntwo\n\n- a\n- b\n");
        let MdBlock::Text(text) = &blocks[0] else {
            panic!("expected text, got {blocks:?}");
        };
        assert!(
            text.contains("one\n\ntwo\n\n"),
            "paragraph break lost: {text:?}"
        );
        assert_eq!(
            &blocks[1..],
            &[
                MdBlock::ListItem {
                    text: "a".into(),
                    ordered: false,
                },
                MdBlock::ListItem {
                    text: "b".into(),
                    ordered: false,
                },
            ]
        );
    }

    #[test]
    fn headings_are_separate_blocks() {
        let blocks = md_blocks("# Title\n\n## Sub\n\nbody\n");
        assert_eq!(
            blocks[0],
            MdBlock::Heading {
                level: 1,
                text: "Title".into(),
            }
        );
        assert_eq!(
            blocks[1],
            MdBlock::Heading {
                level: 2,
                text: "Sub".into(),
            }
        );
        let MdBlock::Text(text) = &blocks[2] else {
            panic!("expected body text, got {blocks:?}");
        };
        assert!(text.starts_with("body"), "{text:?}");
    }

    #[test]
    fn ordered_and_nested_lists() {
        let blocks = md_blocks("1. first\n2. second\n\n- parent\n  - child\n    - deep\n");
        assert_eq!(
            &blocks[..2],
            &[
                MdBlock::ListItem {
                    text: "first".into(),
                    ordered: true,
                },
                MdBlock::ListItem {
                    text: "second".into(),
                    ordered: true,
                },
            ]
        );
        assert_eq!(
            &blocks[2..],
            &[
                MdBlock::ListItem {
                    text: "parent".into(),
                    ordered: false,
                },
                MdBlock::ListItem {
                    text: "  child".into(),
                    ordered: false,
                },
                MdBlock::ListItem {
                    text: "    deep".into(),
                    ordered: false,
                },
            ]
        );
    }

    /// Parse cost versus history size, so the "parse is a rounding error once
    /// virtualized" claim can be re-checked rather than believed. Only the
    /// visible window is parsed per frame, so the useful number is ns/byte.
    /// Run with: `cargo test -p ri-desktop --release perf_report -- --nocapture`
    #[test]
    fn perf_report() {
        use std::time::Instant;

        let make = |count: usize| -> Vec<String> {
            (0..count)
                .map(|i| {
                    let mut m = format!(
                        "Message {i} with prose that wraps across lines and has **bold** text.\n\n"
                    );
                    m.push_str(
                        "- first bullet item\n- second bullet item\n- third bullet item\n\n",
                    );
                    if i % 5 == 0 {
                        m.push_str("```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n");
                    }
                    m.push_str(
                        "Closing paragraph with a [link](https://example.com) and `inline code`.\n",
                    );
                    m
                })
                .collect()
        };

        println!(
            "\n  markdown parse cost (no cache; virtualization parses only the visible window)"
        );
        println!(
            "  {:>7}  {:>8}  {:>12}  {:>12}",
            "msgs", "KB", "parse ms", "ns/byte"
        );
        for count in [160usize, 2_560, 10_240] {
            let history = make(count);
            let bytes: usize = history.iter().map(String::len).sum();

            let t = Instant::now();
            for _ in 0..10 {
                for m in &history {
                    std::hint::black_box(md_blocks(m));
                }
            }
            let parse_ms = t.elapsed().as_secs_f64() * 1000.0 / 10.0;
            println!(
                "  {count:>7}  {:>8.1}  {parse_ms:>12.3}  {:>12.2}",
                bytes as f64 / 1024.0,
                parse_ms * 1_000_000.0 / bytes as f64
            );
        }
        println!();
    }
}
