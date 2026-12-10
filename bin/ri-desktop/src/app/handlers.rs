use super::*;
use crate::state::DrawerWidth;
use crate::theme::{DRAWER_MIN_CHAT, DRAWER_MIN_WIDTH};
use crate::views::sessions::DrawerResizeDrag;
use gpui::WeakEntity;

impl RiApp {
    pub(super) fn drawer_handlers(&self, entity: WeakEntity<Self>) -> DrawerHandlers {
        DrawerHandlers {
            on_clear_search: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(
                                ChatAction::SetSessionQuery {
                                    query: String::new(),
                                },
                                cx,
                            )
                        })
                        .ok();
                }
            }),
            on_new: Rc::new({
                let entity = entity.clone();
                move |_, w, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.new_session(&NewSession, w, cx)
                        })
                        .ok();
                }
            }),
            on_new_host: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.new_host_session(cx)
                        })
                        .ok();
                }
            }),
            on_new_menu: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dispatch(ChatAction::ToggleNewMenu, cx))
                        .ok();
                }
            }),
            on_close: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetDrawer { open: false }, cx)
                        })
                        .ok();
                }
            }),
            on_back: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            if let Some(active) = app.state.active_session_id.as_deref() {
                                let sessions = &app.state.sessions;
                                if let Some(index) =
                                    sessions.iter().position(|s| s.session_id == active)
                                {
                                    let previous = (index + sessions.len() - 1) % sessions.len();
                                    let id = sessions[previous].session_id.clone();
                                    app.select_session(id, cx);
                                }
                            }
                        })
                        .ok();
                }
            }),
            on_settings: Rc::new({
                let entity = entity.clone();
                move |_, window, cx| {
                    entity
                        .update(cx, |app, cx| app.open_settings(&OpenSettings, window, cx))
                        .ok();
                }
            }),
            on_select: Rc::new({
                let entity = entity.clone();
                move |id, _, window, cx| {
                    let narrow = f32::from(window.bounds().size.width) <= NARROW_SHELL;
                    entity
                        .update(cx, |app, cx| {
                            app.select_session(id, cx);
                            if narrow {
                                app.dispatch(ChatAction::SetDrawer { open: false }, cx);
                            }
                        })
                        .ok();
                }
            }),
            on_pin: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.pin_session(id, cx)).ok();
                }
            }),
            on_archive: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.archive_session(id, cx))
                        .ok();
                }
            }),
            on_unarchive: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.unarchive_session(id, cx))
                        .ok();
                }
            }),
            on_toggle_archived: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(crate::state::ChatAction::ToggleArchived, cx)
                        })
                        .ok();
                }
            }),
            on_session_menu: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_session_menu(id, cx))
                        .ok();
                }
            }),
            on_ask_delete: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.request_delete_session(id, cx))
                        .ok();
                }
            }),
            on_cancel_delete_session: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dismiss_delete_session(cx))
                        .ok();
                }
            }),
            on_delete: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.delete_session(id, cx)).ok();
                }
            }),
            on_new_in: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.new_session_in(id, cx)).ok();
                }
            }),
            on_ssh: Rc::new({
                let entity = entity.clone();
                move |_, window, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.open_ssh_picker(window, cx)
                        })
                        .ok();
                }
            }),
            on_new_workspace: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.open_dir_picker(cx)
                        })
                        .ok();
                }
            }),
            on_agents: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.edit_agents_md(id, cx)).ok();
                }
            }),
            on_toggle_subagents: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::ToggleSubagentsCollapsed { parent_id: id }, cx)
                        })
                        .ok();
                }
            }),
            on_choose: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::ChooseWorkspace { workspace_id: id }, cx)
                        })
                        .ok();
                }
            }),
            on_show_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetActiveWorkspace { workspace_id: None }, cx)
                        })
                        .ok();
                }
            }),
            on_github: Rc::new({
                let entity = entity.clone();
                move |_, window, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.open_github(window, cx)
                        })
                        .ok();
                }
            }),
            on_manage: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::ToggleWorkspaceManager, cx)
                        })
                        .ok();
                }
            }),
            on_rail_move: Rc::new({
                let entity = entity.clone();
                move |from, to, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::MoveRailSlot { from, to }, cx)
                        })
                        .ok();
                }
            }),
            on_rail_preview: Rc::new({
                let entity = entity.clone();
                move |workspace_id, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            if app.state.rail_preview != workspace_id {
                                app.dispatch(ChatAction::SetRailPreview { workspace_id }, cx);
                            }
                        })
                        .ok();
                }
            }),
            on_drawer_drag: Rc::new({
                let entity = entity.clone();
                move |event: &gpui::DragMoveEvent<DrawerResizeDrag>, window, cx| {
                    // The drawer starts at the window's left edge, so the pointer
                    // is the width the user is asking for.
                    let pointer = f32::from(event.event.position.x);
                    let available = f32::from(window.bounds().size.width);
                    let ceiling = (available - DRAWER_MIN_CHAT).max(DRAWER_MIN_WIDTH);
                    let width = DrawerWidth::new(pointer.min(ceiling));
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetDrawerWidth { width: width.px() }, cx)
                        })
                        .ok();
                }
            }),
            on_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.open_delete_all_confirm(cx))
                        .ok();
                }
            }),
            on_confirm_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.confirm_delete_all(cx)).ok();
                }
            }),
            on_cancel_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.close_delete_all_confirm(cx))
                        .ok();
                }
            }),
            on_press_away: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |app, cx| app.dismiss_popovers(cx)).ok();
                }
            }),
        }
    }

    pub(super) fn header_handlers(&self, entity: WeakEntity<Self>) -> HeaderHandlers {
        HeaderHandlers {
            on_select_session: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.select_session(id, cx)).ok();
                }
            }),
            on_toggle: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_sessions_click(e, w, cx))
                        .ok();
                }
            }),
            on_theme: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_theme_click(e, w, cx))
                        .ok();
                }
            }),
            on_home: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.go_chat_click(e, w, cx))
                        .ok();
                }
            }),
            on_new: Rc::new({
                let entity = entity.clone();
                move |_, w, cx| {
                    entity
                        .update(cx, |app, cx| app.new_session(&NewSession, w, cx))
                        .ok();
                }
            }),
            on_search: Rc::new({
                let entity = entity.clone();
                move |_, window, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.state.header_menu_open = false;
                            app.search_open = true;
                            app.search.update(cx, |input, cx| input.set_text("", cx));
                            window.focus(&app.search.read(cx).focus_handle(cx), cx);
                            cx.notify();
                        })
                        .ok();
                }
            }),
            on_files: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.open_files_click(e, w, cx))
                        .ok();
                }
            }),
            on_settings: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.open_settings_click(e, w, cx))
                        .ok();
                }
            }),
            on_more: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dispatch(ChatAction::ToggleHeaderMenu, cx))
                        .ok();
                }
            }),
            on_export: Rc::new({
                let entity = entity.clone();
                move |_, w, cx| {
                    entity
                        .update(cx, |app, cx| app.export_session(&ExportSession, w, cx))
                        .ok();
                }
            }),
            on_zed: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.open_zed(cx)).ok();
                }
            }),
            on_artifact: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_artifact_panel(cx))
                        .ok();
                }
            }),
            on_pdf: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.toggle_pdf_panel(cx)).ok();
                }
            }),
            on_browser: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_browser_panel(cx))
                        .ok();
                }
            }),
            on_access_menu: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dispatch(ChatAction::ToggleAccessMenu, cx))
                        .ok();
                }
            }),
            on_undo_latest: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.send_undo_turn(None, false, cx))
                        .ok();
                }
            }),
            on_redo_latest: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.send_redo_turn(None, false, cx))
                        .ok();
                }
            }),
            on_open_undo_history: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_undo_history_panel(cx))
                        .ok();
                }
            }),
            on_press_away: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |app, cx| app.dismiss_popovers(cx)).ok();
                }
            }),
        }
    }
}
