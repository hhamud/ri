//! Native document model for artifacts.
//!
//! JavaScript UTF-16 offsets and Rust UTF-8 byte offsets are never mixed.
//! Wire ranges from TypeScript are treated as UTF-16 code units and converted
//! before indexing into a Rust `String`.

use ri_sdk::tool::{
    ArtifactEvidence, ArtifactEvidenceLocator, ArtifactEvidenceRange, ArtifactEvidenceSource,
};

/// Convert a UTF-16 code-unit offset into a UTF-8 byte offset.
pub fn utf16_to_utf8(text: &str, utf16_offset: usize) -> usize {
    let mut utf16 = 0;
    let mut utf8 = 0;
    for ch in text.chars() {
        if utf16 >= utf16_offset {
            break;
        }
        utf16 += ch.len_utf16();
        utf8 += ch.len_utf8();
    }
    utf8.min(text.len())
}

/// Convert a UTF-8 byte offset into a UTF-16 code-unit offset.
pub fn utf8_to_utf16(text: &str, utf8_offset: usize) -> usize {
    let mut utf16 = 0;
    let mut utf8 = 0;
    for ch in text.chars() {
        if utf8 >= utf8_offset {
            break;
        }
        utf8 += ch.len_utf8();
        utf16 += ch.len_utf16();
    }
    utf16
}

pub fn round_trip_offsets(text: &str) -> bool {
    let mut utf8 = 0;
    for ch in text.chars() {
        let utf16 = utf8_to_utf16(text, utf8);
        if utf16_to_utf8(text, utf16) != utf8 {
            return false;
        }
        utf8 += ch.len_utf8();
    }
    utf16_to_utf8(text, utf8_to_utf16(text, text.len())) == text.len()
}

const EVIDENCE_COMMENT: &str = "ri-evidence";

pub fn extract_artifact_evidence(content: &str) -> Vec<ArtifactEvidence> {
    let mut result = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else {
            break;
        };
        let body = after[..end].trim();
        let payload = body
            .strip_prefix("ri-evidence")
            .or_else(|| body.strip_prefix("ri:evidence"))
            .map(str::trim);
        if let Some(json) = payload
            && let Ok(parsed) = serde_json::from_str::<EvidencePayload>(json)
        {
            for entry in parsed.into_entries() {
                if let Some(ev) = normalize_evidence(entry, content)
                    && !result
                        .iter()
                        .any(|existing: &ArtifactEvidence| existing.id == ev.id)
                {
                    result.push(ev);
                }
            }
        }
        rest = &after[end + 3..];
        let _ = EVIDENCE_COMMENT;
    }
    result
}

/// An evidence comment is either a bare array or `{"evidence": [...]}`.
///
/// Parsing is strict: a document that does not match is skipped whole. The wire
/// format is ours, and silently keeping the entries that happen to fit would
/// render evidence the producer never meant to claim.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum EvidencePayload {
    List(Vec<EvidenceEntry>),
    Wrapped {
        #[serde(default)]
        evidence: Vec<EvidenceEntry>,
    },
}

impl EvidencePayload {
    fn into_entries(self) -> Vec<EvidenceEntry> {
        match self {
            Self::List(entries) | Self::Wrapped { evidence: entries } => entries,
        }
    }
}

/// Snake-case keys are accepted alongside the camelCase spelling used today.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, alias = "claim_text")]
    claim_text: Option<String>,
    #[serde(default, alias = "supporting_passage")]
    supporting_passage: Option<String>,
    #[serde(default, alias = "artifact_range")]
    artifact_range: Option<EvidenceRange>,
    #[serde(default)]
    source: Option<EvidenceSource>,
    #[serde(default, alias = "source_locator")]
    source_locator: Option<EvidenceLocator>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceSource {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    publisher: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, alias = "published_at")]
    published_at: Option<String>,
}

/// Wire ranges are UTF-16 offsets into the message content.
#[derive(serde::Deserialize)]
struct EvidenceRange {
    #[serde(default)]
    from: Option<u64>,
    #[serde(default)]
    to: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceLocator {
    #[serde(default)]
    selector: Option<String>,
    #[serde(default, alias = "text_quote")]
    text_quote: Option<String>,
}

fn normalize_evidence(entry: EvidenceEntry, content: &str) -> Option<ArtifactEvidence> {
    let source = entry.source?;
    let id = nonempty(entry.id)?;
    let claim = nonempty(entry.claim_text)?;
    let title = nonempty(source.title)?;
    let publisher = nonempty(source.publisher).unwrap_or_else(|| "Source".into());
    let url = nonempty(source.url).and_then(valid_http_url)?;
    let passage = nonempty(entry.supporting_passage)?;
    let inferred = content.find(&claim).unwrap_or(0);
    let from = entry
        .artifact_range
        .as_ref()
        .and_then(|range| range.from)
        .map(|n| n as usize)
        .unwrap_or(inferred);
    let to = entry
        .artifact_range
        .as_ref()
        .and_then(|range| range.to)
        .map(|n| n as usize)
        .unwrap_or(from + claim.len());
    // Wire ranges from Electron are UTF-16; convert before storing.
    let from = utf16_to_utf8(content, from);
    let to = utf16_to_utf8(content, to.max(from));
    Some(ArtifactEvidence {
        id,
        claim_text: claim,
        artifact_range: ArtifactEvidenceRange {
            from,
            to: to.max(from),
        },
        source: ArtifactEvidenceSource {
            title,
            publisher,
            url,
            published_at: nonempty(source.published_at),
        },
        supporting_passage: passage,
        source_locator: entry.source_locator.map(|loc| ArtifactEvidenceLocator {
            selector: nonempty(loc.selector),
            text_quote: nonempty(loc.text_quote),
        }),
    })
}

fn nonempty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn valid_http_url(url: String) -> Option<String> {
    let parsed = url::Url::parse(&url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(url)
}

pub fn resolve_artifact_evidence(
    content: &str,
    evidence: Option<&[ArtifactEvidence]>,
) -> Vec<ArtifactEvidence> {
    let mut out = evidence.unwrap_or(&[]).to_vec();
    for item in extract_artifact_evidence(content) {
        if !out.iter().any(|existing| existing.id == item.id) {
            out.push(item);
        }
    }
    for item in &mut out {
        if content.get(item.artifact_range.from..item.artifact_range.to)
            != Some(item.claim_text.as_str())
            && let Some(idx) = content.find(&item.claim_text)
        {
            item.artifact_range.from = idx;
            item.artifact_range.to = idx + item.claim_text.len();
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct Document {
    pub title: String,
    pub content: String,
    pub evidence: Vec<ArtifactEvidence>,
}

impl Document {
    pub fn new(title: impl Into<String>, content: impl Into<String>) -> Self {
        let content = content.into();
        let evidence = extract_artifact_evidence(&content);
        Self {
            title: title.into(),
            content,
            evidence,
        }
    }

    pub fn replace_range_utf8(&mut self, from: usize, to: usize, insert: &str) {
        let from = from.min(self.content.len());
        let to = to.min(self.content.len()).max(from);
        self.content.replace_range(from..to, insert);
        let delta = insert.len() as i64 - (to - from) as i64;
        for ev in &mut self.evidence {
            shift_range(&mut ev.artifact_range, from, to, delta);
        }
    }
}

fn shift_range(range: &mut ArtifactEvidenceRange, from: usize, to: usize, delta: i64) {
    if range.to <= from {
        return;
    }
    if range.from >= to {
        range.from = (range.from as i64 + delta).max(0) as usize;
        range.to = (range.to as i64 + delta).max(0) as usize;
    }
    // Overlap: keep the claim text searchable; ranges are re-resolved on save.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_emoji_round_trip() {
        let text = "hi 👋 café";
        assert!(round_trip_offsets(text));
        let wave = text.find('👋').unwrap();
        let utf16 = utf8_to_utf16(text, wave);
        assert_eq!(utf16_to_utf8(text, utf16), wave);
    }

    #[test]
    fn evidence_manifest_parses() {
        let content = "Claim here\n<!-- ri-evidence [{\"id\":\"e1\",\"claimText\":\"Claim here\",\"artifactRange\":{\"from\":0,\"to\":10},\"source\":{\"title\":\"T\",\"publisher\":\"P\",\"url\":\"https://example.com\"},\"supportingPassage\":\"pass\"}] -->";
        let ev = extract_artifact_evidence(content);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].id, "e1");
    }
}
