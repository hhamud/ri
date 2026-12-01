//! Server helper functions — session history, providers, profiles.

use ri_sdk::{
    api::ClientBuilder as ApiClientBuilder,
    protocol::{HistoryEntry, ServerMessage, ToolCallInfo},
};
use ri_session::SessionManager;
use std::{path::Path, sync::Arc};
use tokio::sync::mpsc;

use super::types::{ActiveModelState, ActiveProfileState};

pub mod history;
pub mod models;
pub mod providers;

pub(crate) use history::*;
pub(crate) use models::*;
pub(crate) use providers::*;
