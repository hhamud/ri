//! Callback signatures shared by view constructors and their `on_*` fields.
//!
//! Every view threads `Rc<dyn Fn(..)>` callbacks down its subtree, and writing the
//! full `&ClickEvent, &mut Window, &mut App` spelling at each site obscures the
//! payload a handler carries. These aliases name the payload; the element and
//! app arguments are implied.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, ClickEvent, Window};
use ri_sdk::config::ThinkingLevel;
use ri_sdk::protocol::{CageFsRule, SessionAccessPolicy};

use crate::state::{CompletionPing, FileSort, NetPosture, SettingsSection, UsageTab};

/// No payload: a plain button.
pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// No payload and no element: a press that was not for a popover, so the app
/// puts the popover away. Escape asks for the same thing without a mouse.
pub type OutsidePress = Rc<dyn Fn(&mut Window, &mut App)>;
/// Carries the row or item id.
pub type StrHandler = Rc<dyn Fn(String, &ClickEvent, &mut Window, &mut App)>;
/// Carries a block id and the text to copy.
pub type CopyCodeHandler = Rc<dyn Fn(String, String, &ClickEvent, &mut Window, &mut App)>;
/// Carries a qued prompt's id and a direction: -1 earlier, +1 later.
pub type QuedMoveHandler = Rc<dyn Fn(String, i32, &ClickEvent, &mut Window, &mut App)>;
/// Carries a row index.
pub type IndexHandler = Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App)>;
/// Carries a diff hunk: the file it belongs to, and its index within that file.
pub type HunkHandler = Rc<dyn Fn(String, usize, &ClickEvent, &mut Window, &mut App)>;
/// Carries an undo step id.
pub type StepHandler = Rc<dyn Fn(i64, &ClickEvent, &mut Window, &mut App)>;
/// Carries `(turn_id, rel_path)` for surgical single-file undo.
pub type UndoFileHandler = Rc<dyn Fn(String, String, &ClickEvent, &mut Window, &mut App)>;
/// Carries a flag.
pub type BoolHandler = Rc<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;
/// Carries the chosen state of the finished-turn ping.
pub type CompletionPingHandler = Rc<dyn Fn(CompletionPing, &ClickEvent, &mut Window, &mut App)>;
/// Carries a model id and its optional variant.
pub type ModelHandler = Rc<dyn Fn(String, Option<String>, &ClickEvent, &mut Window, &mut App)>;
/// Carries the chosen file order.
pub type FileSortHandler = Rc<dyn Fn(FileSort, &ClickEvent, &mut Window, &mut App)>;
/// Carries a reasoning level.
pub type ThinkingHandler = Rc<dyn Fn(ThinkingLevel, &ClickEvent, &mut Window, &mut App)>;
/// Carries the selected network posture.
pub type NetPostureHandler = Rc<dyn Fn(NetPosture, &ClickEvent, &mut Window, &mut App)>;
/// Carries the selected usage tab.
pub type UsageTabHandler = Rc<dyn Fn(UsageTab, &ClickEvent, &mut Window, &mut App)>;
/// Carries the selected settings section.
pub type SettingsSectionHandler = Rc<dyn Fn(SettingsSection, &ClickEvent, &mut Window, &mut App)>;
/// Carries row index and rule for an edit.
pub type CageRuleHandler = Rc<dyn Fn(usize, CageFsRule, &ClickEvent, &mut Window, &mut App)>;
/// Carries a draft or submitted per-session access policy.
pub type SessionAccessHandler =
    Rc<dyn Fn(SessionAccessPolicy, &ClickEvent, &mut Window, &mut App)>;
/// Carries a queued item's id and its edited text.
pub type EditHandler = Rc<dyn Fn(String, usize, String, &ClickEvent, &mut Window, &mut App)>;
/// Carries dropped external paths.
pub type PathsHandler = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
/// Carries a direction, without an element to attach events to.
pub type NavHandler = Rc<dyn Fn(bool, &mut App)>;
/// Offers ↑/↓ and the field's current text to its owner before the caret
/// moves. The text is passed in because reading the field from inside its own
/// update would re-enter it.
pub type VerticalNavHandler = Rc<dyn Fn(i32, &str, &mut App) -> KeyHandled>;

/// Who consumed a key the field would otherwise handle itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyHandled {
    /// The owner (the `/skills` picker) used it.
    Owner,
    /// The field keeps its usual behaviour.
    Field,
}
