use super::*;
use crate::callbacks::KeyHandled;
use crate::state::SettingsSection;
use crate::views::chat::{filtered_models, model_filter_shown, model_row_item_index};

impl RiApp {
    pub(super) fn open_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn scroll_model_menu_highlight(&mut self) {
        let rows = filtered_models(&self.state);
        if rows.is_empty() {
            return;
        }
        let index = self.state.model_highlight.min(rows.len() - 1);
        self.model_menu_scroll
            .scroll_to_item(model_row_item_index(&rows, index));
    }

    pub(super) fn open_highlighted_model(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.state.model_menu_open {
            return false;
        }
        let rows = filtered_models(&self.state);
        let Some(row) = rows.get(self.state.model_highlight.min(rows.len().saturating_sub(1)))
        else {
            return true;
        };
        let (id, provider) = (row.id.clone(), row.provider.clone());
        self.select_model(id, Some(provider), cx);
        true
    }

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
