use std::ops::Range;

use ri_sdk::protocol::{ClientMessage, MentionMatch};

use super::*;

pub const MENTION_DEBOUNCE_MS: u64 = 180;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionToken {
    pub range: Range<usize>,
    pub word: String,
}

pub fn mention_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || c == '.'
}

fn word_bytes_at(draft: &str, start: usize) -> usize {
    draft[start..]
        .chars()
        .take_while(|c| mention_word_char(*c))
        .map(|c| c.len_utf8())
        .sum()
}

pub fn active_mention(draft: &str) -> Option<MentionToken> {
    let mut best = None;
    for (i, ch) in draft.char_indices() {
        if !matches!(ch, '#' | '!' | '@') {
            continue;
        }
        let word_start = i + ch.len_utf8();
        let word_end = word_start + word_bytes_at(draft, word_start);
        if word_end == draft.len() && word_end > word_start {
            best = Some(MentionToken {
                range: i..word_end,
                word: draft[word_start..word_end].to_string(),
            });
        }
    }
    best
}

pub fn completed_mentions(draft: &str) -> Vec<MentionToken> {
    let mut out = Vec::new();
    let mut rest = draft;
    let mut origin = 0usize;
    while let Some(token) = scan_next_mention(rest) {
        out.push(MentionToken {
            range: origin + token.range.start..origin + token.range.end,
            word: token.word,
        });
        let consumed = token.range.end.min(rest.len());
        rest = &rest[consumed..];
        origin += consumed;
    }
    out
}

fn scan_next_mention(text: &str) -> Option<MentionToken> {
    for (i, ch) in text.char_indices() {
        if !matches!(ch, '#' | '!' | '@') {
            continue;
        }
        let word_start = i + ch.len_utf8();
        let word_end = word_start + word_bytes_at(text, word_start);
        if word_end - word_start >= 2 {
            return Some(MentionToken {
                range: i..word_end,
                word: text[word_start..word_end].to_string(),
            });
        }
    }
    None
}

pub fn replace_range(text: &str, range: Range<usize>, with: &str) -> String {
    let mut out = String::with_capacity(text.len() + with.len());
    out.push_str(&text[..range.start]);
    out.push_str(with);
    out.push_str(&text[range.end..]);
    out
}

pub fn mention_segments(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for token in completed_mentions(text) {
        if token.range.start > cursor {
            out.push((text[cursor..token.range.start].to_string(), false));
        }
        out.push((text[token.range.clone()].to_string(), true));
        cursor = token.range.end;
    }
    if cursor < text.len() {
        out.push((text[cursor..].to_string(), false));
    }
    out
}

impl RiApp {
    pub(super) fn sync_mentions(&mut self, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).text();
        if self.mention_suppress.as_deref() == Some(draft.as_str()) {
            if self.mention.take().is_some() {
                cx.notify();
            }
            return;
        }
        match active_mention(&draft) {
            None => {
                if self.mention.take().is_some() {
                    cx.notify();
                }
            }
            Some(token) => {
                let unchanged = match &self.mention {
                    Some(MentionPalette::Open {
                        draft: open, range, ..
                    }) => open == &draft && *range == token.range,
                    Some(MentionPalette::Dismissed { draft: dismissed }) => dismissed == &draft,
                    None => false,
                };
                if unchanged {
                    return;
                }
                self.mention = Some(MentionPalette::Open {
                    draft: draft.clone(),
                    range: token.range,
                    index: 0,
                    matches: Vec::new(),
                    resolved: false,
                });
                self.schedule_mention_request(draft, cx);
                cx.notify();
            }
        }
    }

    fn schedule_mention_request(&mut self, draft: String, cx: &mut Context<Self>) {
        self.mention_request_seq += 1;
        let seq = self.mention_request_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(MENTION_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |app, _| {
                if app.mention_request_seq != seq {
                    return;
                }
                app.mention_in_flight = Some(seq);
                app.transport
                    .send(ClientMessage::ResolveMentions { text: draft });
            });
        })
        .detach();
    }

    pub(super) fn on_mention_matches(
        &mut self,
        matches: Vec<MentionMatch>,
        cx: &mut Context<Self>,
    ) {
        self.mention_in_flight = None;
        if let Some(MentionPalette::Open {
            matches: slot,
            index,
            resolved,
            ..
        }) = &mut self.mention
        {
            *slot = matches;
            *index = 0;
            *resolved = true;
        }
        cx.notify();
    }

    pub(super) fn mention_palette_open(&self) -> bool {
        matches!(self.mention, Some(MentionPalette::Open { .. }))
    }

    pub(super) fn accept_mention_if_open(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.mention_palette_open() {
            return false;
        }
        let index = match &self.mention {
            Some(MentionPalette::Open { index, .. }) => *index,
            _ => return false,
        };
        self.accept_mention(index, cx)
    }

    pub(super) fn accept_mention(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(MentionPalette::Open { range, matches, .. }) = &self.mention else {
            return false;
        };
        let Some(m) = matches.get(index) else {
            return false;
        };
        let raw = m.raw.clone();
        let draft = self.composer.read(cx).text();
        let next = replace_range(&draft, range.clone(), &raw);
        self.mention_suppress = Some(next.clone());
        self.mention = None;
        self.mention_request_seq += 1;
        self.composer
            .update(cx, |input, cx| input.set_text(next, cx));
        true
    }

    pub(super) fn move_mention_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(MentionPalette::Open { index, matches, .. }) = &mut self.mention else {
            return;
        };
        if matches.is_empty() {
            return;
        }
        let current = (*index).min(matches.len() - 1) as i32;
        let next = (current + delta).rem_euclid(matches.len() as i32) as usize;
        *index = next;
        self.mention_palette_scroll.scroll_to_item(next);
        cx.notify();
    }

    pub(super) fn dismiss_mentions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(MentionPalette::Open { draft, .. }) = self.mention.take() else {
            return false;
        };
        self.mention = Some(MentionPalette::Dismissed { draft });
        cx.notify();
        true
    }

    pub(super) fn remove_mention_token(&mut self, index: usize, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).text();
        let tokens = completed_mentions(&draft);
        let Some(token) = tokens.get(index) else {
            return;
        };
        let next = replace_range(&draft, token.range.clone(), "");
        self.mention_suppress = Some(next.clone());
        self.mention = None;
        self.mention_request_seq += 1;
        self.composer
            .update(cx, |input, cx| input.set_text(next, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_mention_tracks_the_trailing_token() {
        assert_eq!(
            active_mention("ship #Ac"),
            Some(MentionToken {
                range: 5..8,
                word: "Ac".into(),
            })
        );
        assert_eq!(
            active_mention("ping @alice.smith-2"),
            Some(MentionToken {
                range: 5..19,
                word: "alice.smith-2".into(),
            })
        );
        assert_eq!(
            active_mention("todo !Fix"),
            Some(MentionToken {
                range: 5..9,
                word: "Fix".into(),
            })
        );
    }

    #[test]
    fn active_mention_ignores_finished_and_short_tokens() {
        assert_eq!(active_mention("do #Acme work"), None);
        assert_eq!(active_mention("plain text"), None);
        assert_eq!(active_mention("hash # only"), None);
        assert_eq!(active_mention(""), None);
    }

    #[test]
    fn completed_mentions_collect_resolvable_tokens() {
        let tokens = completed_mentions("do #Acme and !Fix-the-widget @x");
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].word, "Acme");
        assert_eq!(tokens[1].word, "Fix-the-widget");
    }

    #[test]
    fn replace_range_splices_the_token() {
        assert_eq!(replace_range("hi #Ac", 3..6, "#Acme"), "hi #Acme");
        assert_eq!(replace_range("#A x", 0..2, "#Alicia"), "#Alicia x");
    }

    #[test]
    fn segments_mark_only_mention_tokens() {
        let segments = mention_segments("ship #Acme now");
        assert_eq!(
            segments,
            vec![
                ("ship ".into(), false),
                ("#Acme".into(), true),
                (" now".into(), false),
            ]
        );
        assert!(
            mention_segments("nothing here")
                .iter()
                .all(|(_, hit)| !*hit)
        );
    }
}
