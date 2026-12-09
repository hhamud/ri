use serde::{Deserialize, Serialize};

pub use ri_cage_abi::CONTROL_SOCKET_ENV;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Provision {
        session_id: String,
        uid: u32,
        gid: u32,
        policy_toml: String,
        timeout_secs: u64,
    },
    DeProvision {
        session_id: String,
    },
    Spawn {
        session_id: String,
        command: String,
        timeout_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<String>,
    },
    WorkerCall {
        session_id: String,
        cwd: String,
        worker_bin: String,
        request: ri_cage_abi::worker::WorkerRequest,
        #[serde(default)]
        timeout_secs: u64,
    },
    Kill {
        session_id: String,
    },
    PushPolicy {
        session_id: String,
        policy_toml: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Ok {
        detail: String,
    },
    Error {
        message: String,
    },
    Status {
        sessions: Vec<SessionStatus>,
    },
    Spawn {
        exit_code: Option<i32>,
        stdout: String,
        stderr: String,
        killed: bool,
    },
    WorkerResult {
        response: ri_cage_abi::worker::WorkerResponse,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStatus {
    pub session_id: String,
    pub cgroup: String,
    pub cgroup_id: u64,
    pub pids: Vec<u32>,
    pub policy: Option<crate::policy::compile::CompiledPolicy>,
}
