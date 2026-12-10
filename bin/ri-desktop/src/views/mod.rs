pub mod artifact;
pub mod browser;
pub mod chat;
pub mod diff;
pub mod files;
pub mod limits;
pub mod pdf;
pub mod sessions;
pub mod settings;
pub mod usage;

pub mod providers;

use crate::theme::{Frost, Theme};

#[derive(Debug, Clone, Copy)]
pub struct Chrome {
    pub theme: Theme,
    pub frost: Frost,
}
