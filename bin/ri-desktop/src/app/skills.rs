//! The `/skills` picker's effects: loading files, staging a selection, and
//! writing a starter file.

use super::*;

use crate::callbacks::KeyHandled;
use crate::skills;

/// An open in-app skill editor. The original path anchors the root and lets a
/// rename move the whole skill directory.
pub(super) struct SkillEditor {
    pub original: skills::Skill,
}

impl RiApp {
    /// The checkout backing the chosen workspace. Project skills live beside
    /// the code, so this is the directory `roots` searches first.
    pub(super) fn active_workspace_root(&self) -> Option<std::path::PathBuf> {
        let id = self.state.active_workspace_id.as_ref()?;
        let workspace = self
            .state
            .workspaces
            .iter()
            .find(|workspace| &workspace.id == id)?;
        let root = std::path::PathBuf::from(&workspace.root_dir);
        // A remote gateway can register a checkout this machine does not have.
        // Reading a coincidental local path, or creating one while making a
        // skill, would be worse than falling back to the home folder.
        if root.is_dir() { Some(root) } else { None }
    }

    /// Rescan the skill directories. Cheap enough to do on every open, which is
    /// what makes "write a file, then type `/skills`" work without a restart.
    pub(super) fn reload_skills(&mut self, cx: &mut Context<Self>) {
        let roots = self.skill_roots();
        self.dispatch(
            ChatAction::SkillsLoaded {
                skills: skills::load(&roots),
                roots,
            },
            cx,
        );
    }

    /// Rescan on demand: ctrl-r, or the picker footer's Refresh.
    ///
    /// Opening the picker already scans, but the picker can sit on screen for
    /// as long as a prompt takes to write, and a file written meanwhile is
    /// invisible until Escape and retype. This is the same scan with a report,
    /// so "did my edit land" has an answer that is not "guess".
    pub(super) fn refresh_skills(&mut self, cx: &mut Context<Self>) {
        let roots = self.skill_roots();
        let current = skills::load(&roots);
        let changes = skills::Changes::between(&self.state.skills, &current);
        self.dispatch(
            ChatAction::SkillsLoaded {
                skills: current,
                roots,
            },
            cx,
        );
        // A refresh can remove the highlighted row, which would leave the
        // highlight past the end of the list where Enter finds nothing.
        let draft = self.composer.read(cx).text();
        if let Some(query) = skills::command_query(&draft) {
            let count = skills::filter(&self.state.skills, query).len();
            if count > 0 && self.state.skill_palette.index() >= count {
                self.dispatch(ChatAction::MoveSkillPalette { index: 0 }, cx);
            }
        }
        self.dispatch(
            ChatAction::SetSkillNotice {
                notice: Some(changes.describe()),
            },
            cx,
        );
    }

    /// The global folder, unless a test pointed this app at a temporary one.
    fn skill_roots(&self) -> Vec<std::path::PathBuf> {
        skills::roots(
            self.active_workspace_root().as_deref(),
            self.skills_home.clone().or_else(skills::global_dir),
        )
    }

    /// Keep the picker in step with the draft. Called after every composer
    /// change: a command opens the picker (rescanned), a changed command keeps
    /// it open on a fresh filter, and anything else closes it.
    pub(super) fn sync_skill_palette(&mut self, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).text();
        match skills::command_query(&draft) {
            None => {
                if self.state.skill_palette != crate::state::SkillPalette::Closed {
                    self.dispatch(ChatAction::CloseSkillPalette, cx);
                }
            }
            Some(_) => match &self.state.skill_palette {
                crate::state::SkillPalette::Open { draft: open, .. } if open == &draft => {}
                // A different filter is the same picker: re-filter, do not walk
                // the disk again on every keystroke.
                crate::state::SkillPalette::Open { .. } => {
                    self.open_skill_palette(draft, cx);
                }
                crate::state::SkillPalette::Dismissed { draft: dismissed }
                    if dismissed == &draft => {}
                // First open, or a deliberate reopen after Escape: scan now, so
                // a file written since last time is in the list.
                crate::state::SkillPalette::Closed
                | crate::state::SkillPalette::Dismissed { .. } => {
                    self.reload_skills(cx);
                    self.open_skill_palette(draft, cx);
                }
            },
        }
    }

    /// Re-filter the open picker and put the list back at the top. The index
    /// resets with the filter, so the scroll must reset with it.
    fn open_skill_palette(&mut self, draft: String, cx: &mut Context<Self>) {
        self.skill_palette_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        self.dispatch(ChatAction::OpenSkillPalette { draft }, cx);
    }

    /// Enter, Tab, and the Send button all mean "use the highlighted skill"
    /// while the picker is up. Sending `/skills rev` as a prompt would be a
    /// silent mistake, so every submit path asks this first.
    pub(super) fn accept_skill_selection(
        &mut self,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = self.state.skill_palette.query(draft) else {
            return;
        };
        let matches = skills::filter(&self.state.skills, query);
        let index = self.state.skill_palette.index();
        let Some(name) = matches.get(index).map(|skill| skill.name.clone()) else {
            return;
        };
        self.select_skill(&name, window, cx);
    }

    /// Stage a skill and hand the field back for the prompt. The filter text is
    /// consumed: after choosing, what the person types is the request.
    pub(super) fn select_skill(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(skill) = self
            .state
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .cloned()
        else {
            return;
        };
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SelectSkill { skill }, cx);
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    /// ↑/↓ while the picker is up wraps through the filtered rows.
    pub(super) fn move_skill_selection(&mut self, delta: i32, draft: &str, cx: &mut Context<Self>) {
        let Some(query) = self.state.skill_palette.query(draft) else {
            return;
        };
        let count = skills::filter(&self.state.skills, query).len();
        if count == 0 {
            return;
        }
        let current = self.state.skill_palette.index().min(count - 1) as i32;
        let next = (current + delta).rem_euclid(count as i32) as usize;
        // This runs inside the field's own update (the ↑/↓ hook), so it must
        // not go through `dispatch`: that refreshes the composer and would
        // re-enter it. The highlight is applied directly for the same reason.
        self.state = apply_action(
            std::mem::take(&mut self.state),
            ChatAction::MoveSkillPalette { index: next },
        );
        // A list longer than the box has to follow the highlight, otherwise
        // ↑/↓ select rows the person cannot see and the list looks stuck.
        self.skill_palette_scroll.scroll_to_item(next);
        cx.notify();
    }

    /// The field's ↑/↓ hook. Only the open picker consumes them.
    pub(super) fn vertical_nav_taken(
        &mut self,
        delta: i32,
        draft: &str,
        cx: &mut Context<Self>,
    ) -> KeyHandled {
        // A menu opened from the composer is above the field, so its list takes
        // the arrows first. The palette cannot be up at the same time: typing
        // the slash that opens it is not a click on the chip.
        if self.state.model_menu_open {
            return self.model_highlight_taken(delta, cx);
        }
        if self.state.skill_palette.query(draft).is_none() {
            return KeyHandled::Field;
        }
        self.move_skill_selection(delta, draft, cx);
        KeyHandled::Owner
    }

    /// Write a starter skill directory into the project's `.agents/skills`
    /// when there is one, otherwise the global `.agents/skills`, and say where
    /// it went.
    pub(super) fn create_skill_file(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self
            .active_workspace_root()
            .map(|root| root.join(".agents").join("skills"))
            .or_else(|| self.skills_home.clone().or_else(skills::global_dir))
        else {
            self.dispatch(
                ChatAction::SetSkillNotice {
                    notice: Some("No home directory to put skills in".into()),
                },
                cx,
            );
            return;
        };
        match skills::create(&dir, "new-skill") {
            Ok(path) => {
                self.reload_skills(cx);
                self.dispatch(
                    ChatAction::SetSkillNotice {
                        notice: Some(format!(
                            "Created {} — edit it, then reopen /skills to pick it up",
                            path.display()
                        )),
                    },
                    cx,
                );
            }
            Err(error) => self.dispatch(
                ChatAction::SetSkillNotice {
                    notice: Some(format!("Could not create the skill: {error}")),
                },
                cx,
            ),
        }
    }

    /// Copy compatible skills from Claude Code and legacy Codex prompts into
    /// the active root. Existing names are skipped; the picker rescans after.
    pub(super) fn import_skills(&mut self, cx: &mut Context<Self>) {
        let project_root = self.active_workspace_root();
        let Some(target) = project_root
            .as_ref()
            .map(|root| root.join(".agents").join("skills"))
            .or_else(|| self.skills_home.clone().or_else(skills::global_dir))
        else {
            self.dispatch(
                ChatAction::SetSkillNotice {
                    notice: Some("No home directory to import skills into".into()),
                },
                cx,
            );
            return;
        };
        let home = self.skill_import_home();
        let report = skills::import_external(&target, project_root.as_deref(), home.as_deref());
        self.reload_skills(cx);
        let mut notice = format!("Imported {} · skipped {}", report.imported, report.skipped);
        if !report.failed.is_empty() {
            notice.push_str(&format!(" · {} failed", report.failed.len()));
        }
        self.dispatch(
            ChatAction::SetSkillNotice {
                notice: Some(notice),
            },
            cx,
        );
    }

    /// The home directory whose `.claude` and `.codex` folders are import
    /// sources. Tests point `skills_home` at a temporary folder instead.
    fn skill_import_home(&self) -> Option<std::path::PathBuf> {
        let global = self.skills_home.clone().or_else(skills::global_dir)?;
        if global.ends_with(".agents/skills") {
            global
                .parent()
                .and_then(std::path::Path::parent)
                .map(std::path::Path::to_path_buf)
        } else {
            global.parent().map(std::path::Path::to_path_buf)
        }
    }

    /// Open the editor for a named skill. The fields are filled from the file
    /// rather than from the picker row so a stale scan cannot edit the wrong
    /// body.
    pub(super) fn open_skill_editor(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(skill) = self
            .state
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .cloned()
        else {
            return;
        };
        self.skill_name_input
            .update(cx, |input, cx| input.set_text(skill.name.clone(), cx));
        self.skill_description_input.update(cx, |input, cx| {
            input.set_text(skill.description.clone(), cx)
        });
        self.skill_body_input
            .update(cx, |input, cx| input.set_text(skill.body.clone(), cx));
        self.skill_editor = Some(SkillEditor { original: skill });
        window.focus(&self.skill_name_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn close_skill_editor(&mut self, cx: &mut Context<Self>) {
        self.skill_editor = None;
        cx.notify();
    }

    /// Save the editor's fields. A failed save keeps the modal open and reports
    /// the reason, so the typed body is never lost.
    pub(super) fn save_skill_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.skill_editor.as_ref() else {
            return;
        };
        let name = self.skill_name_input.read(cx).text();
        let description = self.skill_description_input.read(cx).text();
        let body = self.skill_body_input.read(cx).text();
        match skills::save(&editor.original, &name, &description, &body) {
            Ok(path) => {
                self.skill_editor = None;
                self.reload_skills(cx);
                self.dispatch(
                    ChatAction::SetSkillNotice {
                        notice: Some(format!("Saved {}", path.display())),
                    },
                    cx,
                );
            }
            Err(error) => self.dispatch(
                ChatAction::SetSkillNotice {
                    notice: Some(format!("Could not save the skill: {error}")),
                },
                cx,
            ),
        }
    }

    /// Take the staged skill for this send. The caller only gets instructions
    /// back; the staged chip is cleared either way, because it applied once.
    pub(super) fn take_selected_skill(&mut self, prompt: &str, cx: &mut Context<Self>) -> String {
        let Some(mut skill) = self.state.selected_skill.take() else {
            return prompt.to_string();
        };
        self.dispatch(ChatAction::ClearSkill, cx);
        // The staged skill carries the body read when the list was scanned, and
        // the file can be edited after that. Re-read so the model gets what the
        // file says now; a file that is gone keeps the copy already in hand.
        if let Some(fresh) = skills::reread(&skill) {
            skill = fresh;
        }
        skills::compose_prompt(&skill, prompt)
    }
}
