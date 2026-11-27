//! The server's only wire protocol: typed JSON-RPC for the desktop, the
//! automation workflows, and the tests.

mod connection;
mod methods;
mod runs;
#[cfg(test)]
mod tests;

use ri_sdk::protocol::rpc::*;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{broadcast, Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

pub(crate) use connection::{handler, schema_handler};

pub(crate) struct Runtime {
    shutdown: CancellationToken,
    slots: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    tasks: Mutex<tokio::task::JoinSet<()>>,
    controls: Mutex<HashMap<RunId, runs::Control>>,
    starts: Mutex<()>,
    events: broadcast::Sender<RunEvent>,
}

impl Runtime {
    pub(crate) async fn new(
        db: &super::db::Database,
        max_connections: usize,
    ) -> anyhow::Result<Self> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS rpc_runs (
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            request_key TEXT, request_json TEXT NOT NULL, state_json TEXT NOT NULL,
            UNIQUE(session_id, request_key))",
        )
        .execute(db.pool())
        .await?;
        // Do not load every historical output into memory during startup.
        sqlx::query(
            "UPDATE rpc_runs SET state_json = ?
            WHERE json_extract(state_json, '$.status') IN ('queued', 'running', 'cancelling')",
        )
        .bind(serde_json::to_string(&RunState::Interrupted)?)
        .execute(db.pool())
        .await?;
        let (events, _) = broadcast::channel(256);
        Ok(Self {
            shutdown: CancellationToken::new(),
            slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            connections: Arc::new(Semaphore::new(max_connections)),
            tasks: Mutex::new(tokio::task::JoinSet::new()),
            controls: Mutex::new(HashMap::new()),
            starts: Mutex::new(()),
            events,
        })
    }

    pub(crate) fn stop(&self) {
        self.shutdown.cancel();
    }

    pub(crate) async fn shutdown(&self) {
        self.stop();
        for control in self.controls.lock().await.values() {
            control.cancel.cancel();
        }
        let mut tasks = self.tasks.lock().await;
        while let Some(result) = tasks.join_next().await {
            if let Err(error) = result {
                log::error!("RPC run task failed: {error}");
            }
        }
    }
}

fn internal(error: impl std::fmt::Display) -> RpcError {
    log::error!("RPC internal error: {error}");
    RpcError::internal()
}

fn encode<T: serde::Serialize>(value: &T) -> Result<Box<serde_json::value::RawValue>, RpcError> {
    serde_json::value::to_raw_value(value).map_err(internal)
}

fn params<M: Method>(raw: Option<&serde_json::value::RawValue>) -> Result<M::Params, RpcError> {
    serde_json::from_str(raw.map_or("{}", |raw| raw.get()))
        .map_err(|error| RpcError::invalid_params(error.to_string()))
}

fn timeout(
    value: Option<u64>,
    default: u64,
    maximum: u64,
) -> Result<std::time::Duration, RpcError> {
    let value = value.unwrap_or(default);
    if value == 0 || value > maximum {
        return Err(RpcError::invalid_params(format!(
            "timeout_secs must be in 1..={maximum}"
        )));
    }
    Ok(std::time::Duration::from_secs(value))
}

#[cfg(test)]
mod timeout_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn deadlines_accept_exactly_the_documented_range(value in any::<u64>(), maximum in 1u64..=3600) {
            let result = timeout(Some(value), 1, maximum);
            prop_assert_eq!(result.is_ok(), (1..=maximum).contains(&value));
            if let Ok(duration) = result { prop_assert_eq!(duration.as_secs(), value); }
        }

        #[test]
        fn valid_deadlines_and_defaults_are_preserved(maximum in 1u64..=3600, seed in any::<u64>()) {
            let value = seed % maximum + 1;
            prop_assert_eq!(timeout(Some(value), 1, maximum).unwrap().as_secs(), value);
            prop_assert_eq!(timeout(None, value, maximum).unwrap().as_secs(), value);
            prop_assert!(timeout(Some(0), value, maximum).is_err());
            prop_assert!(timeout(Some(maximum + 1), value, maximum).is_err());
        }
    }
}
