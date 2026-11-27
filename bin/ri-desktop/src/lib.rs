//! Native GPUI desktop client for RI.
//!
//! Application code lives in focused modules so state, transport, and views
//! can be tested independently of the window loop.

pub mod actions;
pub mod app;
pub mod callbacks;
pub mod components;
pub mod editor;
pub mod markdown;
pub mod perf;
pub mod platform;
pub mod settings_draft;
pub mod skills;
pub mod state;
pub mod syntax;
pub mod theme;
pub mod transport;
pub mod views;

pub use app::RiApp;
pub use state::{AppState, ChatAction, apply_action};
pub use theme::{Theme, ThemeId};

#[cfg(test)]
pub(crate) mod test_support {
    /// Returns false only when the host explicitly denies loopback sockets.
    pub(crate) fn require_loopback(test: &str) -> bool {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: loopback sockets are unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify loopback support: {error}"),
        }
    }
}
