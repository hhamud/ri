# Settings mockups

Static HTML for redesigning ri's settings page and the pages under it — accounts,
costs, limits, the cage, audit. One design, one kit, and settings as it ships
today drawn beside it for comparison.

## Open them

```sh
open docs/mockups/settings/index.html    # the design
open docs/mockups/settings/original.html # settings as it ships today
```

Each page links to the other from its header, so a review can move between the
design and the baseline in one click. Both draw the window at
1180×760 with a 46px title bar and a 216px sidebar, where the app's default is
1440×900. `app.css` holds the tokens and the geometry; `app.js` supplies the
lucide icons the app already ships, the light/Nord switch, tab switching, the
account sheet and pane switching for the baseline page, plus a scroll-spy written
for a single-page draft that neither page uses. Geist loads from
`bin/ri-desktop/assets/fonts`, falling back to the system UI font if the browser
refuses `file://` fonts.

## The design

Settings opens on a dashboard: spend this month and today, what needs attention,
spend by day, the cage posture, and one card per account with both usage windows
and a sparkline. An account is an object — provider, plan, credential state, model
count, windows, monthly spend — and the dashboard card, the table row and the
sheet report the same facts. The eight pages are drill-ins behind the tab row:

- **Home** — the dashboard above.
- **Accounts** — one table, a row per account, each row opening the account sheet.
- **Costs** — spend by account, by model and by session, editable rates, balances.
- **Limits** — a card per metered account with a ring, both windows and a ceiling
  field, then a window table with reset times.
- **General** — defaults, startup and updates.
- **Notifications** — run pings, the 80% window warning, sound and quiet hours.
- **Machine** — filesystem, network, command limits and host access, the last
  drawn as the danger card.
- **Audit** — filter, search and export over the retained events.

An account's sheet is one surface with four tabs — Overview, Credential, Models,
Pricing — and removal at the foot, where the note says spend history stays in the
audit log. The page ends with a states strip: a metered account at 100%, a first
run with nothing connected, and a save blocked by a bad value with the message
that stopped it. The closing caption gives what the design changes, the data it
needs and what is still open.

The audit carries what it takes to attribute a decision, in two tiers: a session
group header with the session name, its model, its thinking level, its short id
and an event count, then one line per event with time, decision, path, hook and
pid. Model and thinking level are not on the event, so the header is a server join
rather than a render change.

## The kit

Everything draws from `app.css`, so a fix at the kit level reaches both pages at
once. The tokens are ri's own, copied from `bin/ri-desktop/src/theme/mod.rs`
(`LIGHT` and `NORD`): background `#f3f5f5`, foreground `#172329`, primary and
brand `#176b86`, sidebar `#edf1f2`, border `#d8e0e2`, 4px radii, Geist and Geist
Mono. Nord is `#0e151a` background, `#152027` card, `#77b9cf` brand. The rules it
follows:

- **One accent.** `#176b86` (light) / `#77b9cf` (Nord) marks interaction and
  nothing else: links, focus rings, the primary button, the selected nav item.
  Every other colour is state — `--success`, `--warning`, `--destructive`.
- **Depth without shadows.** A surface ladder (`--bg` → `--subtle` → `--card` →
  `--popover`) plus 1px hairlines carries elevation. The only shadows larger than
  a 1px contact ring are the popover/sheet and the window frame.
- **Scale, checked mechanically.** Spacing is a 4px grid. Type is 13px UI on a
  `10/11/12/13/15/20/22` scale, radii are `4px`, `8px` for the window frame,
  `999px` and `50%`, and `check.py` fails on anything else. Tracking is negative
  on headings (`-0.004em` to `-0.02em`), positive (`0.04em` to `0.06em`) only on
  uppercase micro labels.
- **Row grammar.** A control row is label left, control right, and `.cctl > .field`
  caps a text field at 300px so it does not stretch a card. A half-width card
  stacks instead.
- **Chips carry tint, not borders.** Status chips are tinted text on a 10–12% wash
  of the same hue; segments are 12px text in a 4px well, the selected item lifted
  to the card colour behind a 1px ring; switches are 30×18 with an inset thumb.
- **Charts stay on-brand.** The chart ramp is three steps of `--brand`, not the
  state colours, so a spend line does not read as an alert.

The kit's one contrast exception is written down in `check.py`: ri's light
`--warning` (`#b4832e`) measures 3.37:1 on the card, so it is held to the 3.0
non-text floor rather than recoloured, because darkening it would stop the mockup
matching the app.

## The baseline

`original.html` is settings as it ships today, drawn from `views/settings.rs` and
`views/settings/widgets.rs` at the same geometry and with the same kit, so the
design is measured against the thing it replaces rather than against a paragraph.
It is the one page here that is not a proposal: a 180px nav of four sections
(`General`, `Development`, `AI Providers`, `Audit`), eleven cards, per-section
drafts, and `Save and connect`, `Save key`, `Save development settings` and `Save
changes` in four different places. Every user-visible string is one the source
renders; the sample data — paths, model ids, connection names, audit hooks — is
invented, because the page needs something to draw.

## What the mockups assume about data

The screens are drawn against protocol types that exist, with five gaps marked.

1. **Limits are real.** `PlanLimits` / `UsageWindow` carry `used_tokens`,
   `ceiling_tokens`, `clears_at` and `source`, and `views/limits.rs` already edits a
   ceiling per window. The rings, bars and "clears in 1h 12m" come from those fields.
2. **Accounts are not.** `ProviderSummary` has `name`, `api_url`, `category`,
   `credential_kind`, `oauth_status` and `cached_model_count` — no email, plan or
   organisation. The dashboard shows `Claude Max 20×` and the sheet names a plan,
   so either the OAuth profile gets stored and sent, or the user types an account
   label.
3. **Costs do not exist yet.** `ModelUsageCost` has `cost: f64`;
   `summarize_usage` in `bin/ri-server/src/server/dispatch/usage.rs` fills it with
   `0.0` and never adds to it, and `views/usage.rs` never reads the field. There is
   no price table in the repository. Every dollar figure is what the UI would show
   once one exists; the rates ($3.00 in / $0.30 cached / $15.00 out per 1M) are
   placeholders with the right shape.
4. **Audit provenance is half real.** `AuditEventData` carries `session_id`,
   `hook`, `denied`, `path`, `pid`, `ts` and `tool`, so grouping by session is a
   render change. Model and thinking level are not in the event: the session's own
   `model_change` and `thinking_level_change` entries are timestamped, so the
   server joins on `(session_id, ts)` to answer "what was running when this was
   denied". Two gaps sit behind that: `route_event` in
   `bin/ri-server/src/cage/audit_tail.rs` fans an event out only to subscribers of
   its own session id, so a log that spans sessions needs a fan-out or a query RPC;
   and the client keeps the last 500 events in memory, so filtering, paging and
   export need the file or a table behind them, not `state.audit_events`.
5. **Tokens for a free model are real; its price is not.** `UsageRecord` carries
   `model`, `provider`, `prompt_tokens`, `completion_tokens`, `cache_hit_tokens`,
   `cache_miss_tokens`, `timestamp` and `session_id`, and `usage_records` is a
   SQLite table, so a local endpoint's requests are already stored per session.
   `summarize_usage` groups by model and by day only, so a per-session total is a
   `GROUP BY session_id` over data that exists: `UsageData` needs a `sessions`
   list, not a new table, because `recent` carries only the last 50 requests and
   cannot be totalled into a month. The cost stays empty, since a local endpoint
   has no price and `ModelUsageCost.cost` is `0.0`, which is why the page prints
   tokens and `free` instead of `$0.00` — a zero reads as "nothing ran". The one
   wire gap: a streamed OpenAI-compatible response includes `usage` only when the
   server sends it, and `ChatCompletionRequest` never sets
   `stream_options.include_usage`, so Ollama's OpenAI-compatible endpoint reports
   tokens while llama.cpp and vLLM report none.

What is already recorded per request, and would feed a price table unchanged:
prompt, cache-hit, cache-miss and completion tokens (`usage_tracking::UsageRecord`),
the provider and session id on `UsageLogEntry`, and per-day totals on `DailyUsage`.

## What it would cost in code

`views/settings.rs` splits into a module per tab, the way `views/chat/` and
`views/providers/` already split, with `widgets.rs` following it. The accounts grid
and its sheet want a new `views/settings/accounts.rs`, and `AppState` needs state
for the open sheet — which account, and which of its four tabs. `ProviderSummary`
grows an account label, plus an `account_id` if two accounts can share a provider.
The dashboard reuses `LimitsSnapshot::tightest_window` and the usage snapshot the
client already holds, so Home is assembly rather than new queries. Costs and Limits
stay peers of settings or fold in as tabs; either way the price table has to exist
before the dollar figures are honest.

Two protocol changes carry the rest:

- **Tokens by session.** `UsageData` grows a `sessions` list, a `GROUP BY
  session_id` in `summarize_usage` over records that are already stored per
  session.
- **Audit.** The log asks three things of the server: a fan-out or a query RPC so
  a page can show more than the session that asked, a join against the session's
  `model_change` and `thinking_level_change` entries to fill the model and
  thinking level per group, and a store the client can page — `state.audit_events`
  is an in-memory `Vec` truncated at 500, enough for a strip and not for 240 rows
  with filters, paging and export.

## Known gaps in the mockups

- The charts are hand-written SVG for shape, not data-bound; nothing recomputes
  them.
- Nord is a palette swap of the same markup, not a second design pass.
- The account sheet is drawn twice — open inside the window and again on its own
  — with the same markup repeated rather than shared, so it can be read without
  clicking.
- Keyboard behaviour is what `app.js` does: Escape closes the sheet, theme
  switching and tab switching work, nothing else is bound.
- Rows in the two-up Machine grid stack, with the control under the label, since
  a 240px label column leaves too little for the control beside it. Cards in a
  scrolling pane once shrank to their header as flex items in a fixed-height
  column; `.pane-body > *` is now `flex: 0 0 auto`, in `app.css`, so both pages
  inherit it.

## How these were checked

- `python3 docs/mockups/settings/check.py` — tag balance, duplicate ids, one pane
  per nav item, one panel per tab, sheet triggers and closers, `data-spy`
  resolving to an id, every `data-ic` naming an icon that exists in `app.js`,
  every class in the markup defined in `app.css`, and every `page.html#fragment`
  link naming a screen that page has. It exits 0 and reports `index.html` at 1091
  lines with 8 tab panels, `original.html` at 575 lines with 4 panes. A planted
  typo in a class, an icon name, a pane, a tab, an id or a page name fails it.
- Two `kit` audits guard the design itself. `audit_scale()` fails any `font-size`
  off `10/11/12/13/15/20/22` or any `border-radius` off `4px/8px/999px/50%` in
  `app.css`; `audit_contrast()` runs WCAG luminance over 15 foreground/background
  token pairs in both themes, with floors of 4.5:1 for body text, 4.0:1 for text
  on a tint, and 3.0:1 for faint text and the warning pair described above.
- The numbers are shared by hand: the account rows sum to $24.22 for the month and
  $2.41 for today, the six model rows sum to the 9.3M in / 0.73M out on the tiles,
  the by-account shares are those totals divided by $24.22, and the four session
  rows come to $21.50 of the month with 0.94M tokens free.
- No page has been opened at full fidelity here: this environment has no display,
  the embedded browser blocks `file://`, and a local server cannot bind a port.
  The checks above are static, so the layout has not been seen with Geist, in
  Nord, or at full window height. Open them locally.

## Open questions for the review

- Do `Usage` and `Limits` move inside settings, or stay peers of it?
- Is an account an identity (email, plan, organisation) or a connection name?
- Where do rates come from: a shipped table, a provider billing endpoint, or a
  field per connection? The mockup assumes a shipped table with a per-connection
  override.
- One dirty state for the page, or per card?
- Does `Files` belong under settings, or stay its own page?
- Is the per-plan ceiling a limit ri enforces before the provider does, or a
  number it only displays?
- The "warn at 80% of a window" row needs somewhere to record that it fired; the
  wire has no notification history.
