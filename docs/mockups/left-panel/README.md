# Left panel mockups

Static HTML for redesigning ri's session drawer (`bin/ri-desktop/src/views/sessions`).
No Rust is changed and nothing here is compiled; the pages exist so a direction can be
chosen before the drawer is rewritten.

## Open them

```sh
open docs/mockups/left-panel/index.html
```

Everything is local: `app.css` holds the tokens and geometry, `app.js` supplies the lucide
icons the app already ships, the light/Nord switch, dropdowns, collapsible sections and the
drawer resize handle. Geist is loaded from `bin/ri-desktop/assets/fonts` and falls back to
the system UI font if the browser refuses `file://` fonts.

## The three directions

- **A · Live sections** (`variant-a.html`, recommended) — one list grouped by workspace at
  all times. The mode switch is replaced by a workspace picker; sections with a running
  session open themselves; collapsed headers keep a running dot; the `＋` in the header is
  the only creation menu and holds session, full-computer session, new workspace, GitHub,
  SSH and "manage workspaces".
- **B · Workspace rail** (`variant-b.html`) — a 46px rail of workspace badges, so every
  workspace and its activity is visible without scrolling, and the column beside it keeps
  today's day grouping for the selected workspace. Costs width and needs a badge alphabet
  that does not collide (`acme-web` / `acme-api` both start with `A`).
- **C · Small patch** (`variant-c.html`) — today's two-mode panel with four targeted fixes:
  one creation dropdown, running dots and counts on section headers, sticky headers, ready
  markers.

## What the mockups assume about data

The running signals all read from what `SessionSummaryData` already carries (`run_state`,
`workspace_id`, `is_pinned`, `parent_session_id`). Two additions are needed for the rest:

1. `finished_at` (or last-viewed-at) per session — without it the `ready` ring in A and C
   cannot distinguish "finished while you were elsewhere" from "idle since Tuesday".
2. `position` (and `pinned`) on the workspace record — a reorderable list or rail needs a
   stored order; `WorkspaceSummary` has counts and timestamps but no order.

The workspace kind (folder, chat-only, SSH, GitHub) is currently inferred with
`is_folder(id, path)` in `views/sessions/parts.rs`; the picker in A wants it named.

## If A is the pick, the shape of the change

- `state/model.rs` — replace `PROJECTS_LIST_KEY` with `scope: Option<String>` on `AppState`
  (`None` = all workspaces). The day grouping then keys off `scope.is_some()` instead of a
  sentinel inside `collapsed_workspaces`.
- `views/sessions/parts.rs` — `group_sessions_at` stays; `group_by_day_at` becomes the
  scoped-only path. Add `running_count(workspace)` next to the existing count.
- `views/sessions/rows.rs` — `workspace_card`, `projects_button`, `new_workspace_row`,
  `ssh_row`, `github_row` collapse into the workspace picker and the creation menu. Section
  headers grow a running dot and a per-section `+`.
- `views/sessions/mod.rs` — `session_drawer` loses the `projects_view` branch, gains the
  picker, the running pill and the creation menu; `DrawerHandlers` keeps `on_new`,
  `on_new_in`, `on_new_workspace`, `on_ssh`, `on_github`, `on_choose`.
- Tests that will move: `app/tests/workspace_choice_tests.rs`,
  `app/tests/session_workspace_tests.rs`, `app/tests/drawer_new_session_tests.rs`, and the
  `PROJECTS_LIST_KEY` assertions in the reducer under `state/reducer/shell.rs`.
