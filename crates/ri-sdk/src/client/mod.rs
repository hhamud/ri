//! Typed RPC client for the ri server.
//!
//! [`RpcClient`] speaks JSON-RPC over `/v2/rpc`: typed methods, correlated
//! responses, and server-pushed notifications. [`AppChannel`] adds the desktop's
//! application session — ordered commands in, ordered application events out.

pub mod rpc;
pub use rpc::{AppChannel, AppEvent, CommandPermit, RpcClient};
