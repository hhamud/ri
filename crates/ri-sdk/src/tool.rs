//! Tool presentation data shared by the engine, protocol, and clients.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEvidenceRange {
    pub from: usize,
    pub to: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEvidenceSource {
    pub title: String,
    pub publisher: String,
    pub url: String,
    #[serde(
        rename = "publishedAt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEvidenceLocator {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(rename = "textQuote", default, skip_serializing_if = "Option::is_none")]
    pub text_quote: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEvidence {
    pub id: String,
    #[serde(rename = "claimText")]
    pub claim_text: String,
    #[serde(rename = "artifactRange")]
    pub artifact_range: ArtifactEvidenceRange,
    pub source: ArtifactEvidenceSource,
    #[serde(rename = "supportingPassage")]
    pub supporting_passage: String,
    #[serde(
        rename = "sourceLocator",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub source_locator: Option<ArtifactEvidenceLocator>,
}

/// Security-relevant operation performed by a registered tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOperation {
    ReadWorkspace,
    ExternalLookup,
    ExternalFetch,
    Artifact,
    ContainedExecution,
    #[default]
    Unknown,
}

impl ToolOperation {
    /// Classify a tool by its registered name.
    pub fn from_tool_name(tool_name: &str) -> ToolOperation {
        match tool_name {
            "read" | "ls" | "search" | "find" | "grep" | "inspect_pdf" | "extract_pdf"
            | "extract_pdf_images" => ToolOperation::ReadWorkspace,
            "web_search" | "context_7" => ToolOperation::ExternalLookup,
            "artifact" => ToolOperation::Artifact,
            "fetch_webpage" | "fetch_webpages" | "github" | "fastmail" | "browser"
            | "web_panel" => ToolOperation::ExternalFetch,
            "bash" | "sandbox" | "edit" | "write" | "fill_pdf" | "python" => {
                ToolOperation::ContainedExecution
            }
            _ => ToolOperation::Unknown,
        }
    }
}

/// File/diff/evidence metadata attached to a tool call result.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolPresentation {
    pub file_path: Option<String>,
    pub content: Option<String>,
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<ToolOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Vec<ArtifactEvidence>>,
}
