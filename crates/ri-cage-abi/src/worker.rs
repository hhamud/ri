use rkyv::rancor::Error as RkyvError;
use rkyv::util::AlignedVec;
use rkyv::{Archive, Deserialize as RkyvDeserialize, Serialize as RkyvSerialize};

pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkerRequest {
    pub id: u64,
    #[cfg_attr(feature = "serde", serde(flatten))]
    pub op: WorkerOp,
}

#[derive(Debug, Clone, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReadFileSpec {
    pub path: String,
    #[cfg_attr(feature = "serde", serde(default))]
    pub offset: Option<usize>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EditHunk {
    pub old_string: String,
    pub new_string: String,
    #[cfg_attr(feature = "serde", serde(default))]
    pub replace_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum GrepSearchMode {
    #[default]
    Auto,
    Literal,
    Regex,
    Fuzzy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum GrepCaseMode {
    #[default]
    Smart,
    Sensitive,
    Insensitive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FindMode {
    #[default]
    Files,
    Dirs,
    Stats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum GrepOutputMode {
    #[default]
    Content,
    FilesWithMatches,
    Count,
}

#[derive(Debug, Clone, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "op", rename_all = "snake_case"))]
pub enum WorkerOp {
    Ping,

    Read {
        #[cfg_attr(feature = "serde", serde(default))]
        path: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        offset: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        limit: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        files: Option<Vec<ReadFileSpec>>,
    },

    Write {
        path: String,
        content: String,
    },

    Edit {
        path: String,
        #[cfg_attr(feature = "serde", serde(default))]
        old_string: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        new_string: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        replace_all: bool,
        #[cfg_attr(feature = "serde", serde(default))]
        edits: Option<Vec<EditHunk>>,
    },

    Find {
        #[cfg_attr(feature = "serde", serde(default))]
        query: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        glob: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        regex: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        path: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        paths: Option<Vec<String>>,
        #[cfg_attr(feature = "serde", serde(default))]
        depth: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        mode: Option<FindMode>,
        #[cfg_attr(feature = "serde", serde(default))]
        include_stats: bool,
        #[cfg_attr(feature = "serde", serde(default))]
        max_results: Option<usize>,
    },

    Grep {
        #[cfg_attr(feature = "serde", serde(default))]
        query: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        patterns: Option<Vec<String>>,
        #[cfg_attr(feature = "serde", serde(default))]
        path: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        glob: Option<String>,
        #[cfg_attr(feature = "serde", serde(default))]
        mode: Option<GrepSearchMode>,
        #[cfg_attr(feature = "serde", serde(default))]
        case_mode: Option<GrepCaseMode>,
        #[cfg_attr(feature = "serde", serde(default))]
        context: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        before_context: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        after_context: Option<usize>,
        #[cfg_attr(feature = "serde", serde(default))]
        definitions_only: bool,
        #[cfg_attr(feature = "serde", serde(default))]
        output_mode: Option<GrepOutputMode>,
        #[cfg_attr(feature = "serde", serde(default))]
        max_results: Option<usize>,
    },

    Sync {
        #[cfg_attr(feature = "serde", serde(default))]
        paths: Option<Vec<String>>,
        #[cfg_attr(feature = "serde", serde(default))]
        full: bool,
    },
}

#[derive(Debug, Clone, Default, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkerPresentation {
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub file_path: Option<String>,
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub diff: Option<String>,
}

#[derive(Debug, Clone, Archive, RkyvSerialize, RkyvDeserialize)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkerResponse {
    pub id: u64,
    pub ok: bool,
    pub output: String,
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub error: Option<String>,
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub presentation: Option<WorkerPresentation>,
}

impl WorkerResponse {
    pub fn success(id: u64, output: impl Into<String>) -> Self {
        Self {
            id,
            ok: true,
            output: output.into(),
            error: None,
            presentation: None,
        }
    }

    pub fn success_with_presentation(
        id: u64,
        output: impl Into<String>,
        presentation: WorkerPresentation,
    ) -> Self {
        Self {
            id,
            ok: true,
            output: output.into(),
            error: None,
            presentation: Some(presentation),
        }
    }

    pub fn err(id: u64, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            output: String::new(),
            error: Some(message.into()),
            presentation: None,
        }
    }
}

pub fn encode_request(req: &WorkerRequest) -> Result<AlignedVec, String> {
    let bytes =
        rkyv::to_bytes::<RkyvError>(req).map_err(|e| format!("rkyv encode request: {e}"))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(format!(
            "encoded worker request exceeds frame limit ({} > {MAX_FRAME_BYTES} bytes)",
            bytes.len()
        ));
    }
    Ok(bytes)
}

pub fn encode_response(resp: &WorkerResponse) -> Result<AlignedVec, String> {
    let bytes =
        rkyv::to_bytes::<RkyvError>(resp).map_err(|e| format!("rkyv encode response: {e}"))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(format!(
            "encoded worker response exceeds frame limit ({} > {MAX_FRAME_BYTES} bytes)",
            bytes.len()
        ));
    }
    Ok(bytes)
}

pub fn alloc_aligned_frame(len: usize) -> Result<AlignedVec, String> {
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!(
            "invalid worker frame length {len} (expected 1..={MAX_FRAME_BYTES})"
        ));
    }
    let mut buf = AlignedVec::<16>::with_capacity(len);
    buf.resize(len, 0);
    Ok(buf)
}

pub struct ArchivedRequestFrame {
    buf: AlignedVec,
}

impl ArchivedRequestFrame {
    pub fn from_aligned_vec(buf: AlignedVec) -> Result<Self, String> {
        rkyv::access::<ArchivedWorkerRequest, RkyvError>(&buf)
            .map_err(|e| format!("invalid rkyv worker request: {e}"))?;
        Ok(Self { buf })
    }

    pub fn archived(&self) -> &ArchivedWorkerRequest {
        unsafe { rkyv::access_unchecked::<ArchivedWorkerRequest>(&self.buf) }
    }

    pub fn id(&self) -> u64 {
        self.archived().id.to_native()
    }

    pub fn to_owned_request(&self) -> Result<WorkerRequest, String> {
        rkyv::deserialize::<WorkerRequest, RkyvError>(self.archived())
            .map_err(|e| format!("rkyv deserialize worker request: {e}"))
    }
}

pub struct ArchivedResponseFrame {
    buf: AlignedVec,
}

impl ArchivedResponseFrame {
    pub fn from_aligned_vec(buf: AlignedVec) -> Result<Self, String> {
        rkyv::access::<ArchivedWorkerResponse, RkyvError>(&buf)
            .map_err(|e| format!("invalid rkyv worker response: {e}"))?;
        Ok(Self { buf })
    }

    pub fn from_response(resp: &WorkerResponse) -> Result<Self, String> {
        let buf = encode_response(resp)?;
        Self::from_aligned_vec(buf)
    }

    pub fn err(id: u64, message: impl Into<String>) -> Self {
        let resp = WorkerResponse::err(id, message);
        let buf = rkyv::to_bytes::<RkyvError>(&resp)
            .expect("encoding a small error WorkerResponse cannot fail");
        Self::from_aligned_vec(buf).expect("self-encoded WorkerResponse must validate")
    }

    pub fn archived(&self) -> &ArchivedWorkerResponse {
        unsafe { rkyv::access_unchecked::<ArchivedWorkerResponse>(&self.buf) }
    }

    pub fn id(&self) -> u64 {
        self.archived().id.to_native()
    }

    pub fn to_owned_response(&self) -> Result<WorkerResponse, String> {
        rkyv::deserialize::<WorkerResponse, RkyvError>(self.archived())
            .map_err(|e| format!("rkyv deserialize worker response: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rkyv_round_trip_request_and_response() {
        let req = WorkerRequest {
            id: 42,
            op: WorkerOp::Read {
                path: Some("src/main.rs".into()),
                offset: Some(10),
                limit: Some(250),
                files: Some(vec![ReadFileSpec {
                    path: "Cargo.toml".into(),
                    offset: None,
                    limit: Some(50),
                }]),
            },
        };
        let bytes = encode_request(&req).unwrap();
        let frame = ArchivedRequestFrame::from_aligned_vec(bytes).unwrap();
        assert_eq!(frame.id(), 42);
        let owned = frame.to_owned_request().unwrap();
        assert_eq!(owned.id, 42);

        let resp = WorkerResponse::success_with_presentation(
            42,
            "fn main() {\n    println!(\"hello \\\"world\\\"\");\n}\n",
            WorkerPresentation {
                file_path: Some("src/main.rs".into()),
                diff: Some("+hello\n".into()),
            },
        );
        let resp_bytes = encode_response(&resp).unwrap();
        let resp_frame = ArchivedResponseFrame::from_aligned_vec(resp_bytes).unwrap();
        assert_eq!(resp_frame.id(), 42);
        let archived = resp_frame.archived();
        assert!(archived.ok);
        assert_eq!(archived.output.as_str(), resp.output);
        assert_eq!(
            archived
                .presentation
                .as_ref()
                .and_then(|p| p.file_path.as_deref()),
            Some("src/main.rs")
        );
    }

    #[test]
    fn corrupt_frame_rejected_by_bytecheck() {
        let mut bad = AlignedVec::<16>::new();
        bad.extend_from_slice(&[0xff; 32]);
        assert!(ArchivedResponseFrame::from_aligned_vec(bad).is_err());
    }
}
