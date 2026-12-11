# Settings mockups

Static HTML for redesigning ri's settings page and every page under it —
accounts, provider costs, limits, permissions, audit. Three directions, one kit,
the same data in all three.

## Open them

```sh
open docs/mockups/settings/all.html     # tour: rail of every screen, one preview frame
open docs/mockups/settings/full.html    # the three directions in one file
open docs/mockups/settings/index.html   # overview of the three directions
```

`all.html` is the review harness: a rail down the left listing all 32 screens — the
overview, today's four settings sections, A's eight panes, B's eight tabs, C's eleven
sections — and the chosen screen in a frame beside it, so switching between directions
does not lose your place. It is a frame around the same files, not a fifth mockup; each
screen also stands alone.

Every screen has an address, so you can link straight to one from a review comment:
`variant-a.html#pane-costs`, `variant-b.html#tab-notifications`,
`variant-c.html#permissions`. `app.js` reads the fragment on load and on every hash
change. The preview frame needs 1240px for the mock's own 1180px window, so on a narrower
window the frame scrolls sideways rather than rescaling the type.

`full.html` is the same three directions in a single document: the stylesheet, the script
and each page's local rules are inlined, the header carries a switch between A, B and C,
and the URL keeps the choice (`full.html#dir-b`). One file, no siblings, no server — for
handing a review something to open, or for a machine where the folder cannot travel.
`build-full.py` regenerates it; the three pages stay the source.

Everything is local: `app.css` holds the tokens and geometry, `app.js` supplies the
lucide icons the app already ships, the light/Nord switch, section switching, the
account sheet and the scroll-spy. Geist is loaded from
`bin/ri-desktop/assets/fonts` and falls back to the system UI font if the browser
refuses `file://` fonts.

The geometry is the app's: a 1180×760 window with a 46px title bar and a 216px
sidebar. The colours are not — the kit is a redesign, not a port of `theme/mod.rs`.

## The kit

Everything here draws from `app.css`, so a fix at the kit level reaches all six
pages at once. The rules it follows:

- **One accent.** `#5e6ad2` (light) / `#7b85e8` (Nord) marks interaction and nothing
  else: links, focus rings, the primary button, the selected nav item. Every other
  colour is state — `--success`, `--warning`, `--destructive` — and never decoration.
- **Depth without shadows.** A surface ladder (`--bg` → `--subtle` → `--card` →
  `--popover`) plus 1px hairlines carries elevation. The only shadows larger than a
  1px contact ring are the popover/sheet and the window frame.
- **Scale, checked mechanically.** Spacing is a 4px grid. Type sizes are
  `10/11/12/13/15/20/22`, radii are `4/6/8/12/999/50%`, weights are 400/450/500/590,
  and `check.py` fails the build on anything else. Tracking is negative on headings
  (`-0.006em` to `-0.02em`) and positive (`0.05em`) only on uppercase micro labels.
- **Row grammar.** A control row is label left, control right, and `.cctl > .field`
  caps at 300px so a text input does not stretch a card. A card in a half-width
  column stacks instead.
- **Chips carry tint, not borders.** Status pills are tinted text on a 9–12% wash of
  the same hue. Segments are 12px text in a 6px well with a 1px inset ring on the
  selected item. Switches are 30×18 with an inset white thumb.
- **Charts stay on-brand.** The chart ramp is three steps of `--brand`, not the state
  colours, so a spend line does not read as an alert.

## The baseline

`original.html` is settings as it ships today, drawn from `views/settings.rs` and
`views/settings/widgets.rs` at the same geometry and with the same kit, so the three
directions can be compared against the thing they replace rather than against a
paragraph. It is the one page here that is not a proposal: a 180px nav of four sections
(`General`, `Development`, `AI Providers`, `Audit`), eleven cards, per-section drafts, and
`Save and connect`, `Save key`, `Save development settings` and `Save changes` in four
different places. Every user-visible string is one the source renders; the sample data —
paths, model ids, connection names, audit hooks — is invented, because the page needs
something to draw.

## The three directions

- **A · Index** (`variant-a.html`, recommended) — keep subpages, rebuild the index.
  The 216px nav groups settings by subject — connections, spend, behaviour, this
  computer — and every item carries the number needed to decide whether to open it
  (`5` accounts, `$24.22` this month, `1` limit near). Accounts are a list beside a
  detail card; costs, limits, general, notifications, permissions and network, and
  audit are pages — eight of them; one dirty state for the whole page instead of one
  per section.
- **B · Accounts first** (`variant-b.html`) — settings opens on a dashboard: spend,
  what needs attention, the cage posture, and a card per account. An account is an
  object with a sheet (credential, models, rates, windows, removal), and pages are
  drill-ins behind a tab row — eight tabs, General and Notifications included. The only
  direction that treats an account as something with an identity rather than a
  connection name.
- **C · One page** (`variant-c.html`) — no navigation. A search field, a minimap that
  follows the scroll, and all eleven sections — General through Advanced — on one page.
  One dirty state, one save bar. This is the direction that fits today's single-page
  render path with the least structural change, at the cost of a long page.

Every page ends with a states strip (blocked save, empty accounts, expired token or
similar) and a three-column caption: what changes, what data it needs, what is still
open.

Card titles carry the icon of the thing they configure — Filesystem, Network, Command
limits, Host access, Startup, Notifications, Sound — and data cards (charts, tables,
account cards, rate sheets) keep a plain title. The rule is the same in all three
directions, so a card does not change its treatment when it changes direction.

The audit row carries what it takes to attribute a decision: which hook made it,
which model and thinking level were running, and which session asked. A and C put that
on a 10px muted strip under the decision, so the target keeps the width it needs — six
columns would have taken it. B moves the same facts into a session group header and
keeps its rows to one line, which is the shape B's premise implies.

## What the mockups assume about data

The screens are drawn against protocol types that exist, with five gaps marked.

1. **Limits are real.** `PlanLimits` / `UsageWindow` carry `used_tokens`,
   `ceiling_tokens`, `clears_at` and `source`, and `views/limits.rs` already edits a
   ceiling per window. The rings, bars and "clears in 1h 12m" in the mockups are
   drawn from those fields.
2. **Accounts are not.** `ProviderSummary` has a connection name, `api_url`,
   `credential_kind`, `oauth_status` and `cached_model_count` — no email, plan or
   organisation. B shows `Claude Max 20×` and an account sheet; that needs the OAuth
   profile stored and sent, or an explicit "account label" the user types.
3. **Costs do not exist yet.** `ModelUsageCost` has `cost: f64`, and
   `summarize_usage` in `bin/ri-server/src/server/dispatch/usage.rs` fills it with
   `0.0` and never adds to it. `views/usage.rs` never reads the field. There is no
   price table in the repository. Every dollar figure in the mockups is what the UI
   would show once one exists; the rates shown ($3.00 in / $0.30 cached / $15.00 out
   per 1M) are placeholders with the right shape.
4. **Audit provenance is half real.** `CageAuditEvent` carries `session_id`, `hook`,
   `denied`, `path`, `pid`, `ts` and `tool`, and `AuditEventData` keeps all seven, so
   naming the session per row is a render change. The model and thinking level are
   not in the event: the honest source is the session itself, whose
   `model_change` and `thinking_level_change` entries are timestamped, so the server
   joins on `(session_id, ts)` to answer "what was running when this was denied".
   Two further gaps sit behind that: `route_event` in
   `bin/ri-server/src/cage/audit_tail.rs` fans an event out only to subscribers of
   its own session id, so a log that spans sessions needs a fan-out or a query RPC;
   and the client keeps the last 500 events in memory, so an audit page with
   filtering, paging and export needs the file or a table behind it, not
   `state.audit_events`.
5. **Tokens for a free model are real; its price is not.** `UsageRecord` carries
   `model`, `provider`, `prompt_tokens`, `completion_tokens`, `cache_hit_tokens`,
   `cache_miss_tokens`, `timestamp` and `session_id`, and `usage_records` is a SQLite
   table, so every request from a local endpoint is already stored per session.
   `summarize_usage` groups by model and by day only, so a per-session total is a
   `GROUP BY session_id` over data that exists — `UsageData` needs a `sessions` list,
   not a new table, because `recent` carries only the last 50 requests and cannot be
   totalled into a month. What stays empty is the cost: a local endpoint has no price
   and `ModelUsageCost.cost` is `0.0`, which is why the mockups print tokens and
   `free` instead of `$0.00`, since a zero reads as "nothing ran". The one wire gap: a
   streamed OpenAI-compatible response includes `usage` only when the server sends it,
   and `ChatCompletionRequest` never sets `stream_options.include_usage`, so Ollama's
   OpenAI-compatible endpoint reports tokens while llama.cpp and vLLM report none.

What is already recorded per request, and would feed a price table unchanged:
prompt, cache-hit, cache-miss and completion tokens (`usage_tracking::UsageRecord`),
the provider and the session id on `UsageLogEntry`, and per-day cache and completion
totals on `DailyUsage`.

## What each direction would cost in code

- **A** — `views/settings.rs` splits into modules per pane; `SettingsSection` grows
  from 4 variants to 8 and the nav grows groups; `AppPage::Usage` and `AppPage::Limits`
  fold into `SettingsSection`, which removes two render arms in `app/render.rs` and
  the "Workspace Shortcuts" card. The provider panel keeps its behaviour and gains a
  detail column. Costs page needs the price table before it is honest.
- **B** — the same split, plus a new `views/settings/accounts.rs` for the grid and the
  sheet, `AppState::settings_account` for the open sheet, and `ProviderSummary` grows
  an account label (and an `account_id` if two accounts can share a provider).
  The home dashboard reuses `LimitsSnapshot::tightest_window` and the usage snapshot
  it already has.
- **C** — `views/settings.rs` becomes a single scroll with anchors; `UsageTab` and the
  Limits page become sections rather than pages; a `settings_query` field on
  `AppState` filters sections. The smallest diff of the three, and the one that keeps
  the existing `SettingsDraft` section logic if the dirty bar stays page-wide.

Whichever direction wins, the audit log asks the same three things of the server: a
fan-out or a query RPC so a page can show more than the session that asked, a join
against the session's `model_change` and `thinking_level_change` entries to fill the
model and thinking level per row, and a store the client can page — `state.audit_events`
is an in-memory `Vec` truncated at 500, which is enough for a strip and not enough for
240 rows with filters, paging and export.

## Known gaps in the mockups

- The charts are hand-written SVG for shape, not data-bound; nothing recomputes them.
- Nord is a palette swap of the same markup, not a second design pass.
- B's sheet is drawn twice (inside the accounts list and standalone, with the same markup
  repeated rather than shared) so it can be read without clicking.
- Keyboard behaviour is what `app.js` does: Escape closes the sheet, the theme switch,
  section switching and the scroll-spy work, nothing else is bound.
- Permissions and network were rendered after review and two layout faults went with it:
  cards in a scrolling pane shrank to their header because they were flex items in a
  fixed-height column (`.pane-body > *` is now `flex: 0 0 auto`), and each card mixed
  left- and right-aligned controls. Rows now share one grammar — label left, control
  right, a text field capped at 300px — and a half-width card stacks them (`B`'s Machine
  tab, in a two-up grid).

## How these were checked

- `python3 docs/mockups/settings/check.py` — tag balance, duplicate ids, one pane per nav
  item, one panel per tab, sheet triggers and closers, `data-spy` resolving to an id,
  every `data-ic` naming an icon that exists in `app.js`, every class in the markup
  defined in `app.css`, and every `page.html#screen` link naming a screen that page has.
  All six pages pass. A planted typo in a class, an icon name, a pane, a tab, an id or a
  page name fails it.
- Two `kit` audits guard the design itself. `audit_scale()` fails any `font-size` off
  `10/11/12/13/15/20/22` or any `border-radius` off `4/6/8/12/999/50%` in `app.css`;
  `audit_contrast()` runs WCAG luminance over 15 foreground/background token pairs in
  both themes, with floors of 4.5:1 for body text, 4.0:1 for secondary text and 3:1 for
  faint text and hairlines. The scale audit is what caught the rework: it found twelve
  off-scale values left over from the previous kit — 7, 9.5, 10.5, 11.5, 12.5, 13.5 and
  14px type, 2, 3, 5, 7 and 10px radii — which is why a hand-written stylesheet needs
  a machine to hold the scale.
- Permissions and network were rendered in a browser after review, with `app.css`
  inlined, which is how the clipped cards and the mixed row alignment were found. Those
  two faults came from the kit, so the fix is in `app.css` and every page inherits it.
- The fragment handling in `app.js` was run in Node against the shipped `app.js` under a
  stub DOM: `#pane-…` reveals that pane and marks its nav item, `#tab-…` clicks the tab,
  a plain id scrolls to its section, and an unknown fragment leaves the page alone. That
  last case failed the first time — `showPane` hides every pane before deciding whether
  one matched, so `#pane-typo` blanked the page — and the fix keys the lookup on the pane
  rather than on the nav item. The harness needs Node and is not in the repository; the
  rail it guards is checked statically by `check.py`.
- The numbers are shared across pages by hand: accounts total $24.22 this month and $2.41
  today, the five model rows sum to the 8.4M input tokens on the tiles, and the account
  shares in the by-account table are those totals divided by $24.22.
- No page has been opened at full fidelity. This build has no display, the embedded
  browser blocks `file://`, a local HTTP server cannot bind a port, and the desktop's
  browser panel did not answer while the rework was made. The layout faults found in
  review were caught on reduced pages rendered with `app.css` inlined and the system
  font; the rework itself rests on the audits above and on reading the cascade, so it
  has not been seen with Geist, in Nord, or at full page height. Open them locally.

## Open questions for the review

- Do `Usage` and `Limits` move inside settings (A, B) or stay peers of it?
- Is an account an identity (email, plan, organisation) or a connection name?
- Where do rates come from: a shipped table, a provider billing endpoint, or a field
  per connection? The mockups assume a shipped table with a per-connection override.
- One dirty state for the page, or per card?
- Does `Files` belong under settings, or stay its own page?
- The "warn at 80% of a window" row needs somewhere to record that it fired; the wire
  has no notification history.
