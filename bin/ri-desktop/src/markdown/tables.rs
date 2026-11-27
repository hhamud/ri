use std::borrow::Cow;

use pulldown_cmark::{Event, Options, Parser};

use super::*;

/// Normalize flat cell storage to a rectangular `rows * cols` buffer.
/// Uniform rows (the common case) return `cells` untouched with zero copies.
pub(super) fn finalize_table_cells(
    row_lens: &[usize],
    cells: Vec<String>,
) -> (usize, Vec<String>) {
    let cols = row_lens.iter().copied().max().unwrap_or(0);
    if cols == 0 {
        return (0, Vec::new());
    }
    if row_lens.iter().all(|&n| n == cols) {
        return (cols, cells);
    }
    let mut padded = Vec::with_capacity(row_lens.len() * cols);
    let mut iter = cells.into_iter();
    for &len in row_lens {
        for _ in 0..len {
            if let Some(cell) = iter.next() {
                padded.push(cell);
            }
        }
        for _ in len..cols {
            padded.push(String::new());
        }
    }
    (cols, padded)
}

/// Pulldown-cmark only starts a table when the header line begins with `|`,
/// and the separator must have the same column count. Lift the other shapes
/// models actually emit so the transcript does not show the pipe source.
pub(super) fn promote_text_tables(text: &str) -> Vec<MdBlock> {
    let normalized = normalize_collapsed_tables(text);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut saw_table = false;
    let mut index = 0;
    while index < lines.len() {
        if let Some(taken) = take_table(&lines[index..]) {
            flush_prose(&mut blocks, &mut prose, true);
            blocks.push(MdBlock::Table {
                cols: taken.cols,
                cells: taken.cells,
            });
            saw_table = true;
            index += taken.lines;
        } else {
            prose.push(lines[index]);
            index += 1;
        }
    }
    flush_prose(&mut blocks, &mut prose, saw_table);
    if blocks.is_empty() {
        vec![MdBlock::Text(text.to_string())]
    } else {
        blocks
    }
}

pub(super) fn tables_in_text(text: &str) -> Option<Vec<MdBlock>> {
    let blocks = promote_text_tables(text);
    blocks
        .iter()
        .any(|block| matches!(block, MdBlock::Table { .. }))
        .then_some(blocks)
}

fn flush_prose(blocks: &mut Vec<MdBlock>, lines: &mut Vec<&str>, trim_edges: bool) {
    if lines.is_empty() {
        return;
    }
    let text = lines.join("\n");
    lines.clear();
    let text = if trim_edges {
        text.trim_matches(['\n', '\r']).to_string()
    } else {
        text
    };
    if !text.is_empty() {
        blocks.push(MdBlock::Text(text));
    }
}

struct Taken {
    cols: usize,
    cells: Vec<String>,
    lines: usize,
}

fn take_table(lines: &[&str]) -> Option<Taken> {
    if lines.len() < 2 || !is_header_row(lines[0]) || separator_cols(lines[1]).is_none() {
        return None;
    }
    let mut cells = Vec::new();
    let header_len = split_row_into(lines[0], &mut cells);
    if cells.iter().all(|cell| cell.is_empty()) {
        return None;
    }
    let mut row_lens = vec![header_len];
    let mut count = 2;
    while count < lines.len() && is_body_row(lines[count]) {
        row_lens.push(split_row_into(lines[count], &mut cells));
        count += 1;
    }
    let (cols, cells) = finalize_table_cells(&row_lens, cells);
    Some(Taken {
        cols,
        cells,
        lines: count,
    })
}

fn is_header_row(line: &str) -> bool {
    row_has_pipe(line) && separator_cols(line).is_none()
}

fn is_body_row(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && !trimmed.starts_with('#')
        && !trimmed.starts_with("```")
        && row_has_pipe(line)
        && separator_cols(line).is_none()
}

fn row_has_pipe(line: &str) -> bool {
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '|' {
            return true;
        }
    }
    false
}

fn separator_cols(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let mut cols = 0usize;
    let mut dashes = 0usize;
    let mut started = false;
    for ch in trimmed.chars() {
        match ch {
            ' ' | '\t' => {}
            '|' => {
                if dashes > 0 {
                    cols += 1;
                    dashes = 0;
                } else if started {
                    return None;
                }
                started = true;
            }
            ch if is_rule_char(ch) => {
                dashes += 1;
                started = true;
            }
            _ => return None,
        }
    }
    if dashes > 0 {
        cols += 1;
    }
    (cols >= 1).then_some(cols)
}

fn is_rule_char(ch: char) -> bool {
    matches!(ch, '-' | ':' | '=' | '–' | '—' | '−')
}

fn split_row_into(line: &str, out: &mut Vec<String>) -> usize {
    let mut trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix('|') {
        trimmed = rest;
    }
    if let Some(rest) = trimmed.strip_suffix('|') {
        trimmed = rest;
    }
    let start = out.len();
    let mut cell = String::new();
    let mut escaped = false;
    for ch in trimmed.chars() {
        if escaped {
            cell.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '|' {
            out.push(inline_plain(&cell));
            cell.clear();
        } else {
            cell.push(ch);
        }
    }
    out.push(inline_plain(&cell));
    out.len() - start
}

fn inline_plain(src: &str) -> String {
    let src = src.trim();
    if src.is_empty() || !src.contains(['*', '_', '`', '[', '~']) {
        return src.to_string();
    }
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let mut out = String::new();
    for event in Parser::new_ext(src, options) {
        match event {
            Event::Text(text) | Event::Code(text) => out.push_str(&text),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    if out.is_empty() { src.to_string() } else { out }
}

/// One physical line that already holds the header, the rule, and the body,
/// joined by `| |` or `||`.
fn normalize_collapsed_tables(text: &str) -> Cow<'_, str> {
    if !text.contains("---") || !text.as_bytes().contains(&b'|') {
        return Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    let mut line_start = 0usize;
    for (index, line) in text.split('\n').enumerate() {
        if let Some(rows) = expand_collapsed(line) {
            let buf = match out.as_mut() {
                Some(buf) => {
                    if index > 0 {
                        buf.push('\n');
                    }
                    buf
                }
                None => out.insert({
                    let mut s = String::with_capacity(text.len() + 32);
                    s.push_str(&text[..line_start]);
                    s
                }),
            };
            for (row_index, row) in rows.iter().enumerate() {
                if row_index > 0 {
                    buf.push('\n');
                }
                buf.push_str(row);
            }
        } else if let Some(buf) = out.as_mut() {
            if index > 0 {
                buf.push('\n');
            }
            buf.push_str(line);
        }
        line_start += line.len() + 1;
    }
    match out {
        Some(owned) => Cow::Owned(owned),
        None => Cow::Borrowed(text),
    }
}

fn expand_collapsed(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.contains("---") || separator_cols(trimmed).is_some() {
        return None;
    }
    let source = if trimmed.contains("||") {
        trimmed.replace("||", "| |")
    } else {
        trimmed.to_string()
    };
    if !has_pipe_gap(&source) {
        return None;
    }
    let mut rows = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = source.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '|' {
            let mut next = index + 1;
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            if next > index + 1 && next < chars.len() && chars[next] == '|' {
                current.push('|');
                let row = current.trim().to_string();
                if !row.is_empty() {
                    rows.push(row);
                }
                current.clear();
                index = next;
                continue;
            }
        }
        current.push(chars[index]);
        index += 1;
    }
    let tail = current.trim().to_string();
    if !tail.is_empty() {
        rows.push(tail);
    }
    if rows.len() < 2 || separator_cols(&rows[1]).is_none() {
        return None;
    }
    if rows.iter().any(|row| !row.contains('|')) {
        return None;
    }
    Some(rows)
}

fn has_pipe_gap(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'|' {
            let mut next = index + 1;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if next > index + 1 && next < bytes.len() && bytes[next] == b'|' {
                return true;
            }
        }
        index += 1;
    }
    false
}
