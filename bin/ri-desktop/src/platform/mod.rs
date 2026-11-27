pub mod browser;
pub mod config;
pub mod credentials;
mod error;
pub mod menus;
pub mod notify;
pub mod openai;
pub mod prefs;
pub mod server;
pub mod supergrok;
pub mod zed;

pub use browser::{BrowserHost, BrowserKind, focus_app, open_external};
pub use config::{
    BootstrapConfig, DEFAULT_BACKEND, default_data_dir, load_bootstrap, native_config_dir,
    resolved_backend, resolved_data_dir,
};
pub use credentials::{CredentialStore, MigrationStatus};
pub use error::PlatformError;
pub use menus::install_menus;
pub use prefs::DesktopPrefs;
pub use server::{LocalServer, LocalServerHost};
pub use zed::{can_open_in_zed, open_workspace_in_zed};
