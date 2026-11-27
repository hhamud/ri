//! The model menu's filter and keyboard.
//!
//! The menu is drawn in `views::chat::composer`, from the rows
//! [`filtered_models`] returns. Everything here moves through that same list, so
//! Enter can never pick a model the reader cannot see.

use super::*;
use crate::callbacks::KeyHandled;
use crate::state::SettingsSection;
use crate::views::chat::{filtered_models, model_filter_shown, model_row_item_index};

impl RiApp {
    /// The model chip. Opening puts the caret in the filter when the list is
    /// long enough to have one, and starts the keyboard on the model in use.
    pub(super) fn open_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The filter belongs to one opening; the next one starts from every
        // model. Clearing also resets the state copy through the observer.
        self.model_filter.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::ToggleModelMenu, cx);
        if !self.state.model_menu_open {
            return;
        }
        let rows = filtered_models(&self.state);
        let active = self
            .state
            .current_session()
            .map(|session| session.active_model.clone())
            .unwrap_or_default();
        self.state.model_highlight = rows.iter().position(|row| row.id == active).unwrap_or(0);
        self.scroll_model_menu_highlight();
        if model_filter_shown(&self.state) {
            window.focus(&self.model_filter.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// ↑/↓ move the menu's highlight, not the field's caret.
    pub(super) fn model_highlight_taken(
        &mut self,
        delta: i32,
        cx: &mut Context<Self>,
    ) -> KeyHandled {
        if !self.state.model_menu_open {
            return KeyHandled::Field;
        }
        let rows = filtered_models(&self.state);
        if rows.is_empty() {
            return KeyHandled::Owner;
        }
        let next = (self.state.model_highlight as i32 + delta).clamp(0, rows.len() as i32 - 1);
        self.state.model_highlight = next as usize;
        self.scroll_model_menu_highlight();
        cx.notify();
        KeyHandled::Owner
    }

    /// Keep the highlighted row inside the 312px port. Headers are children of
    /// the port too, so they are counted before the row.
    fn scroll_model_menu_highlight(&mut self) {
        let rows = filtered_models(&self.state);
        if rows.is_empty() {
            return;
        }
        let index = self.state.model_highlight.min(rows.len() - 1);
        self.model_menu_scroll
            .scroll_to_item(model_row_item_index(&rows, index));
    }

    /// Enter picks the highlighted row while the menu is up. Returns whether the
    /// keystroke belonged to the menu, so the composer does not also send.
    pub(super) fn open_highlighted_model(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.state.model_menu_open {
            return false;
        }
        let rows = filtered_models(&self.state);
        let Some(row) = rows.get(self.state.model_highlight.min(rows.len().saturating_sub(1)))
        else {
            // Nothing to pick: the keystroke stays with the menu rather than
            // sending the draft behind it.
            return true;
        };
        let (id, provider) = (row.id.clone(), row.provider.clone());
        self.select_model(id, Some(provider), cx);
        true
    }

    /// Empty the model filter without closing the menu.
    pub(super) fn clear_model_query(&mut self, cx: &mut Context<Self>) {
        self.model_filter.update(cx, |input, cx| input.clear(cx));
        self.dispatch(
            ChatAction::SetModelQuery {
                query: String::new(),
            },
            cx,
        );
        cx.notify();
    }

    /// The menu's footer row: the list can only show what is already set up, so
    /// the way to add a provider sits at its end.
    pub(super) fn open_providers_settings(&mut self, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Settings,
            },
            cx,
        );
        self.dispatch(
            ChatAction::SetSettingsSection {
                section: SettingsSection::Providers,
            },
            cx,
        );
        self.dispatch(ChatAction::CloseMenus, cx);
    }
}
