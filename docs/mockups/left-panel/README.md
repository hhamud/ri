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

1. `finished_at` (or last-viewed-at) per session — variant B's `ready` chip does not wait for
   it: the desktop watches `run_state` go from running to not-running on a session that is not
   on screen, and clears the chip when you open it. A is still blocked, because it draws the
   ring for every workspace at once.
2. `position` (and `pinned`) on the workspace record — the rail keeps its own order in
   `AppState::rail_order`, written by a drag, so a reorderable rail works today; what is
   missing is persistence, because `preferences.json` has no field for it yet.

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
  `hover_hit` are deleted; `same_workspace`, `row_workspace` and `workspace_running` carry the
  rail's facts and are unit tested. The rail's slots come from `AppState::rail_entries`, which
  merges the catalog with the dragged order.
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
empty string stands in for one. A cleared column names each row's workspace, which is the one
thing the merged list cannot say for itself, and the summaries no longer re-adopt the open
session's workspace on the next refresh (`rail_scope_followed`).

The rest of what the page draws is in as well:

- **Search** — the column has its own field (`AppState::drawer_query`, `RiApp::drawer_search`),
  separate from the ⌘K dialog's `session_query`. `session_drawer` used to take a `_search`
  argument and hardcode `String::new()`; it now filters on what you type.
- **The menu** — `MenuRow` carries an optional shortcut and there is a `menu_label`, so the
  menu has its "New" / "Add a workspace" groups and shows `⌘N` and `⌘⇧N` only because
  `bind_app_keys` binds them. It also carries **Manage workspaces…**, which opens the manager.
- **The workspace manager** — `views/sessions/manager.rs`: one row per workspace with its path,
  session count and running count; a row scopes to it and closes the panel, a press outside
  dismisses it, and the scope head's caret opens the same panel.
- **The scope head** — says how many sessions are running when any are, and opens the manager.
- **The ready chip** — `ready_sessions` in the reducer marks sessions that finished off screen.
- **The rail's foot** — a settings button, and every badge shows its name and path on hover.
- **Drag to reorder** — a badge drags onto another slot (`ChatAction::MoveRailSlot`), and
  `AppState::rail_move` pins every slot the drag passed.
- **⌘1–⌘9 / ⌘⇧N** — nine `RailSlot` actions bound in `bind_app_keys`; the digit takes the slot
  in the order the rail draws, and the slot you are already on clears the scope.
- **A draggable edge** — `DrawerWidth` (208–420px, leaving 340px for the conversation) replaces
  the `SESSION_DRAWER_WIDTH` constant in the shell; its drag payload is its own type, so a
  browser or checklist drag cannot resize the drawer on the way past.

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
