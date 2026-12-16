use super::*;
use gpui::WeakEntity;

impl RiApp {
    pub(super) fn message_handlers(&self, entity: WeakEntity<Self>) -> MessageHandlers {
        MessageHandlers {
            on_copy: Rc::new({
                let entity = entity.clone();
                move |content, _, _, cx| {
                    entity.update(cx, |app, cx| app.copy_text(content, cx)).ok();
                }
            }),
            on_copy_code: Rc::new({
                let entity = entity.clone();
                move |block, text, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.copy_code(block, text, cx))
                        .ok();
                }
            }),
            copied_flash: self.state.copied_flash.clone(),
            idle: !self
                .state
                .current_session()
                .is_some_and(|session| session.is_processing),
            on_retry_tool: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.retry_tool(id, cx)).ok();
                }
            }),
            on_fork: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.fork_from(id, cx)).ok();
                }
            }),
            on_edit: Rc::new({
                let entity = entity.clone();
                move |id, index, content, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.edit_message(id, index, content, cx))
                        .ok();
                }
            }),
            on_remove: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.remove_message(id, cx)).ok();
                }
            }),
            prose: Some(ProseHost {
                selection: self.prose.clone(),
                on_begin: Rc::new({
                    let composer = self.composer.clone();
                    move |cx| {
                        composer.update(cx, |input, cx| input.collapse_selection(cx));
                    }
                }),
            }),
            on_toggle_disclosure: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.toggle_disclosure(id, cx))
                        .ok();
                }
            }),
            session_access_mode: self
                .state
                .current_session()
                .map(|s| s.access_policy.mode)
                .unwrap_or_default(),
            allow_unrestricted_host: self.state.cage_policy.allow_unrestricted_host,
            on_open_access_custom: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(
                                ChatAction::OpenAccessMenuWithMode {
                                    mode: ri_sdk::protocol::SessionAccessMode::Custom,
                                },
                                cx,
                            )
                        })
                        .ok();
                }
            }),
            on_open_access_host: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(
                                ChatAction::OpenAccessMenuWithMode {
                                    mode: ri_sdk::protocol::SessionAccessMode::FullHost,
                                },
                                cx,
                            )
                        })
                        .ok();
                }
            }),
        }
    }

    pub(super) fn composer_handlers(&self, entity: WeakEntity<Self>) -> ComposerHandlers {
        ComposerHandlers {
            on_send: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity.update(cx, |app, cx| app.click_send(e, w, cx)).ok();
                }
            }),
            on_stop: Rc::new({
                let entity = entity.clone();
                move |e, w, cx| {
                    entity.update(cx, |app, cx| app.click_stop(e, w, cx)).ok();
                }
            }),
            on_model_menu: Rc::new({
                let entity = entity.clone();
                move |_, w, cx| {
                    entity.update(cx, |app, cx| app.open_model_menu(w, cx)).ok();
                }
            }),
            model_filter: self.model_filter.clone(),
            model_menu_scroll: self.model_menu_scroll.clone(),
            on_clear_model_query: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.clear_model_query(cx)).ok();
                }
            }),
            on_manage_providers: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.open_providers_settings(cx))
                        .ok();
                }
            }),
            on_thinking_menu: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::ToggleThinkingMenu, cx)
                        })
                        .ok();
                }
            }),
            on_select_model: Rc::new({
                let entity = entity.clone();
                move |id, provider, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.select_model(id, provider, cx))
                        .ok();
                }
            }),
            on_attach: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.attach_files(cx)).ok();
                }
            }),
            on_remove_attachment: Rc::new({
                let entity = entity.clone();
                move |name, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::RemoveAttachment { name }, cx)
                        })
                        .ok();
                }
            }),
            on_clear_attach_error: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetAttachError { message: None }, cx)
                        })
                        .ok();
                }
            }),
            on_drop_paths: Rc::new({
                let entity = entity.clone();
                move |paths, _, cx| {
                    entity
                        .update(cx, |app, cx| app.ingest_paths(paths, cx))
                        .ok();
                }
            }),
            on_select_thinking: Rc::new({
                let entity = entity.clone();
                move |level, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.select_thinking(level, cx))
                        .ok();
                }
            }),
            on_remove_qued: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            let Some(session_id) = app.state.active_session_id.clone() else {
                                return;
                            };
                            app.dispatch(ChatAction::RemoveQueued { session_id, id }, cx);
                        })
                        .ok();
                }
            }),
            on_move_qued: Rc::new({
                let entity = entity.clone();
                move |id, delta, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            let Some(session_id) = app.state.active_session_id.clone() else {
                                return;
                            };
                            app.dispatch(
                                ChatAction::MoveQueued {
                                    session_id,
                                    id,
                                    delta,
                                },
                                cx,
                            );
                        })
                        .ok();
                }
            }),
            qued_count: self
                .state
                .current_session()
                .map_or(0, |session| session.queued_prompts.len()),
            on_ster_qued: Rc::new({
                let entity = entity.clone();
                move |id, _, _, cx| {
                    entity.update(cx, |app, cx| app.ster_qued(id, cx)).ok();
                }
            }),
            on_select_skill: Rc::new({
                let entity = entity.clone();
                move |name, _, window, cx| {
                    entity
                        .update(cx, |app, cx| app.select_skill(&name, window, cx))
                        .ok();
                }
            }),
            on_clear_skill: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.dispatch(ChatAction::ClearSkill, cx))
                        .ok();
                }
            }),
            on_new_skill: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.create_skill_file(cx)).ok();
                }
            }),
            on_edit_skill: Rc::new({
                let entity = entity.clone();
                move |name, _, window, cx| {
                    entity
                        .update(cx, |app, cx| app.open_skill_editor(&name, window, cx))
                        .ok();
                }
            }),
            on_import_skill: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.import_skills(cx)).ok();
                }
            }),
            on_refresh_skill: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity.update(cx, |app, cx| app.refresh_skills(cx)).ok();
                }
            }),
            on_select_mention: Rc::new({
                let entity = entity.clone();
                move |index, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.accept_mention(index, cx);
                        })
                        .ok();
                }
            }),
            on_remove_mention: Rc::new({
                let entity = entity.clone();
                move |index, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.remove_mention_token(index, cx);
                        })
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
            on_set_access_draft: Rc::new({
                let entity = entity.clone();
                move |policy, _, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::SetAccessDraft { policy }, cx)
                        })
                        .ok();
                }
            }),
            on_apply_access: Rc::new({
                let entity = entity.clone();
                move |policy, _, _, cx| {
                    entity
                        .update(cx, |app, cx| app.apply_session_access(policy, cx))
                        .ok();
                }
            }),
            on_relock_access: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.relock_session_access(cx))
                        .ok();
                }
            }),
            on_add_access_rule: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| app.add_access_draft_rule(cx))
                        .ok();
                }
            }),
            on_open_dev_settings: Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::CloseMenus, cx);
                            app.dispatch(
                                ChatAction::SetSettingsSection {
                                    section: SettingsSection::Machine,
                                },
                                cx,
                            );
                            app.dispatch(
                                ChatAction::SetPage {
                                    page: AppPage::Settings,
                                },
                                cx,
                            );
                        })
                        .ok();
                }
            }),
            access_rule_path_input: self.access_rule_path_input.clone(),
            on_press_away: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |app, cx| app.dismiss_popovers(cx)).ok();
                }
            }),
        }
    }
}
