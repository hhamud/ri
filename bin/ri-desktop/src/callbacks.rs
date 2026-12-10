use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, ClickEvent, Window};
use ri_sdk::config::ThinkingLevel;
use ri_sdk::protocol::{CageFsRule, SessionAccessPolicy};

use crate::state::{CompletionPing, FileSort, NetPosture, SettingsSection, UsageTab};

pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
pub type OutsidePress = Rc<dyn Fn(&mut Window, &mut App)>;
pub type StrHandler = Rc<dyn Fn(String, &ClickEvent, &mut Window, &mut App)>;
pub type CopyCodeHandler = Rc<dyn Fn(String, String, &ClickEvent, &mut Window, &mut App)>;
pub type QuedMoveHandler = Rc<dyn Fn(String, i32, &ClickEvent, &mut Window, &mut App)>;
pub type IndexHandler = Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App)>;
pub type HunkHandler = Rc<dyn Fn(String, usize, &ClickEvent, &mut Window, &mut App)>;
pub type StepHandler = Rc<dyn Fn(i64, &ClickEvent, &mut Window, &mut App)>;
pub type UndoFileHandler = Rc<dyn Fn(String, String, &ClickEvent, &mut Window, &mut App)>;
pub type BoolHandler = Rc<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;
pub type CompletionPingHandler = Rc<dyn Fn(CompletionPing, &ClickEvent, &mut Window, &mut App)>;
pub type ModelHandler = Rc<dyn Fn(String, Option<String>, &ClickEvent, &mut Window, &mut App)>;
pub type FileSortHandler = Rc<dyn Fn(FileSort, &ClickEvent, &mut Window, &mut App)>;
pub type ThinkingHandler = Rc<dyn Fn(ThinkingLevel, &ClickEvent, &mut Window, &mut App)>;
pub type NetPostureHandler = Rc<dyn Fn(NetPosture, &ClickEvent, &mut Window, &mut App)>;
pub type UsageTabHandler = Rc<dyn Fn(UsageTab, &ClickEvent, &mut Window, &mut App)>;
pub type SettingsSectionHandler = Rc<dyn Fn(SettingsSection, &ClickEvent, &mut Window, &mut App)>;
pub type CageRuleHandler = Rc<dyn Fn(usize, CageFsRule, &ClickEvent, &mut Window, &mut App)>;
pub type SessionAccessHandler = Rc<dyn Fn(SessionAccessPolicy, &ClickEvent, &mut Window, &mut App)>;
pub type EditHandler = Rc<dyn Fn(String, usize, String, &ClickEvent, &mut Window, &mut App)>;
pub type PathsHandler = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
pub type NavHandler = Rc<dyn Fn(bool, &mut App)>;
/// A rail badge dropped onto a slot: where it came from, where it landed.
pub type RailMoveHandler = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
pub type RailPreviewHandler = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
/// A drag that is still moving: what the browser and drawer edges both take.
pub type DragMoveHandler<T> = Rc<dyn Fn(&gpui::DragMoveEvent<T>, &mut Window, &mut App)>;
pub type VerticalNavHandler = Rc<dyn Fn(i32, &str, &mut App) -> KeyHandled>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyHandled {
    Owner,
    Field,
}
