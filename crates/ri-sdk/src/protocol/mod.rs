//! Protocol types for ri — client/server messages, RPC, and workspace wire types.

pub mod client;
pub mod github;
pub mod rpc;
pub mod server;
pub mod shared;
pub mod undo;
pub mod workspace;

pub use client::{AttachmentSpec, ClientMessage, PromptMode, ProviderCredentialUpdate};
pub use github::{
    github_clone_url, github_marker, github_origin_matches, parse_github_marker, parse_github_spec,
    GithubRepo,
};
pub use server::{PanelActionKind, ServerMessage};
pub use shared::*;
pub use undo::*;
pub use workspace::*;
