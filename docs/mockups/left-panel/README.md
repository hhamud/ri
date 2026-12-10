# Left panel mockups

Static HTML for redesigning ri's session drawer (`bin/ri-desktop/src/views/sessions`).
Variant B was chosen and is implemented in the app; the pages stay as the design record and as
the comparison for the two directions that were not taken.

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
- **B · Workspace rail** (`variant-b.html`) — what shipped. A 46px rail of workspace badges, so
  every workspace and its activity is visible without scrolling, and the column beside it
  keeps today's day grouping for the selected workspace. Costs width; badges carry two
  letters (`AW`, `AA`) so workspaces that share an initial stay apart.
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

The workspace kind (folder, chat-only, SSH, GitHub) used to be inferred with
`is_folder(id, path)` in `views/sessions/parts.rs`; the rail does not need that distinction,
so the helper is gone and the badge, name and path carry the same information.

## What variant B became

- `views/sessions/rows.rs` — `workspace_rail` and `rail_badge` replace `projects_button` and
  the whole `workspace_block`; `workspace_card` is now a column header (badge, name, path,
  count, hover `＋` for a session in that workspace); `drawer_header` grew the `＋`/caret
  control and `creation_menu`.
- `views/sessions/mod.rs` — the `projects_view` branch is gone, day grouping is unconditional,
  and the drawer is rail + column inside a `click_away` so the menu dismisses.
- `views/sessions/parts.rs` — `group_sessions_at`, `WorkspaceGroup`, `kicker`, `is_folder` and
  `hover_hit` are deleted; `same_workspace`, `workspace_entries` and `workspace_running` carry
  the rail's facts and are unit tested.
- `state/` — `PROJECTS_LIST_KEY`, `AppState::collapsed_workspaces` and
  `ChatAction::ToggleWorkspaceCollapsed` are gone; `AppState::new_menu_open` and
  `ChatAction::ToggleNewMenu` replace them.

The rail shows one badge per workspace and appends `General` when the catalog has no
workspace for it. A badge carries the initials of up to two name segments, so `acme-web`
reads `AW` and `acme-api` reads `AA`; a single-segment name keeps one letter (`ri` → `R`), and
the tooltip and accessible label carry the full name. The 16px chips on session rows still
use the first letter alone, which is enough where the name sits beside them.

The rail is also the only way out of a scope: clicking the badge that is already selected
dispatches `SetActiveWorkspace { workspace_id: None }`, and the column returns to every
workspace, day-grouped — the view the old `PROJECTS_LIST_KEY` toggle gave you. `None` and
`Some(id)` are the two meanings of the action, so no badge has to carry an "all" slot and no
empty string stands in for one.

## If A had been the pick, the shape of the change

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
