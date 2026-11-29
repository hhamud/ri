use super::*;
use gpui::WeakEntity;

impl RiApp {
    pub(super) fn settings_handlers(&self, entity: WeakEntity<Self>) -> SettingsHandlers {
        SettingsHandlers {
            on_save_connection: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.save_connection(cx)).ok();
                }
            }),
            on_save_serper_key: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.save_serper_key(cx)).ok();
                }
            }),
            on_reconnect: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.reconnect(cx)).ok();
                }
            }),
            on_thinking: Rc::new({
                let entity = entity.clone();
                move |level, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.set_default_thinking(level, cx))
                        .ok();
                }
            }),
            on_default_model: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.set_default_model(id, cx))
                        .ok();
                }
            }),
            on_net_posture: Rc::new({
                let entity = entity.clone();
                move |posture, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.set_net_posture(posture, cx))
                        .ok();
                }
            }),
            on_save_cage_settings: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.save_cage_settings(cx)).ok();
                }
            }),
            on_cage_loopback: Rc::new({
                let entity = entity.clone();
                move |enabled, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.set_cage_loopback(enabled, cx))
                        .ok();
                }
            }),
            on_cage_allow_unrestricted_host: Rc::new({
                let entity = entity.clone();
                move |enabled, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.set_cage_allow_unrestricted_host(enabled, cx)
                        })
                        .ok();
                }
            }),
            on_cage_default_credential_guard: Rc::new({
                let entity = entity.clone();
                move |enabled, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.set_cage_default_credential_guard(enabled, cx)
                        })
                        .ok();
                }
            }),
            on_completion_ping: Rc::new({
                let entity = entity.clone();
                move |ping, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.set_completion_ping(ping, cx))
                        .ok();
                }
            }),
            on_add_cage_rule: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.add_cage_rule(cx)).ok();
                }
            }),
            on_update_cage_rule: Rc::new({
                let entity = entity.clone();
                move |index, rule, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.update_cage_rule(index, rule, cx))
                        .ok();
                }
            }),
            on_remove_cage_rule: Rc::new({
                let entity = entity.clone();
                move |index, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.remove_cage_rule(index, cx))
                        .ok();
                }
            }),
            on_open_usage: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.open_usage_click(e, w, cx))
                        .ok();
                }
            }),
            on_open_limits: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.open_limits_click(e, w, cx))
                        .ok();
                }
            }),
            on_open_files: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.open_files_click(e, w, cx))
                        .ok();
                }
            }),
            on_save_section: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.save_settings_section(cx))
                        .ok();
                }
            }),
            on_discard: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.discard_settings(cx)).ok();
                }
            }),
            on_section: Rc::new({
                let entity = entity.clone();
                move |section, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetSettingsSection { section }, cx)
                        })
                        .ok();
                }
            }),
            on_back: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.go_chat_click(e, w, cx))
                        .ok();
                }
            }),
        }
    }

    pub(super) fn files_handlers(&self, entity: WeakEntity<Self>) -> FilesHandlers {
        FilesHandlers {
            on_press_away: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |app, cx| app.dismiss_popovers(cx)).ok();
                }
            }),
            on_clear_query: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(
                                ChatAction::SetFileQuery {
                                    query: String::new(),
                                },
                                cx,
                            )
                        })
                        .ok();
                }
            }),
            on_open: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity.update(cx, |app, cx| app.preview_file(path, cx)).ok();
                }
            }),
            on_view: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity.update(cx, |app, cx| app.view_file(path, cx)).ok();
                }
            }),
            on_download: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.download_file(path, cx))
                        .ok();
                }
            }),
            on_close_preview: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetFilePreview { preview: None }, cx)
                        })
                        .ok();
                }
            }),
            on_delete: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity.update(cx, |app, cx| app.delete_file(path, cx)).ok();
                }
            }),
            on_ask_delete: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.request_delete_file(path, cx))
                        .ok();
                }
            }),
            on_cancel_delete: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dismiss_delete_file(cx))
                        .ok();
                }
            }),
            on_copy_path: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.copy_file_path(path, cx))
                        .ok();
                }
            }),
            on_file_menu: Rc::new({
                let entity = entity.clone();
                move |path, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_file_menu(path, cx))
                        .ok();
                }
            }),
            on_sort: Rc::new({
                let entity = entity.clone();
                move |sort, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetFileSort { sort }, cx)
                        })
                        .ok();
                }
            }),
            on_sort_menu: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            let open = !app.state.file_sort_menu_open;
                            app.dispatch(ChatAction::SetFileSortMenu { open }, cx)
                        })
                        .ok();
                }
            }),
            on_refresh: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.refresh_files(cx)).ok();
                }
            }),
            on_upload: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.upload_workspace_files(cx))
                        .ok();
                }
            }),
            on_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetFileDeleteAllConfirm { confirm: true }, cx)
                        })
                        .ok();
                }
            }),
            on_confirm_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.delete_all_files(cx)).ok();
                }
            }),
            on_cancel_delete_all: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetFileDeleteAllConfirm { confirm: false }, cx)
                        })
                        .ok();
                }
            }),
            on_back: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity
                        .update(cx, |app, cx| app.go_chat_click(e, w, cx))
                        .ok();
                }
            }),
        }
    }
}
