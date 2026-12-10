# Prompts

Every prompt the agent runs is Markdown, compiled in with `include_str!`; edit it, then rebuild.

## Layout

| File | Used by | Notes |
| --- | --- | --- |
| `system/00-intro.md` | `ri-server::server::session_engine` | First fragment of the session prompt |
| `system/10-file-tools.md` | same | Native file/search tools, no inbox or python |
| `system/20-bash.md` | same | Bash contract |
| `system/40-delegation.md` | same | `subagents` contract |
| `system/50-workspaces.md` | same | Workspace and todo ownership |
| `system/60-git-and-review.md` | same | Branch, push and pull request rules |
| `system/70-plan-and-execute.md` | same | `execution_plan` discipline |
| `system/80-code.md` | same | Code shape, error types, tests that can fail |
| `system/90-writing.md` | same | Prose, headings, reports, commits. Last in the fragment list |
| `session-scope-custom.md` | `ri-server::server::session_engine` | Custom Access addendum, `{permissions}` |
| `session-scope-full-host.md` | same | Full Computer addendum, `{working_dir}`, `{credential_guard}` |
| `credential-guard-on.md` | same | Guard-active sentence for `{credential_guard}` |
| `credential-guard-off.md` | same | Guard-off sentence for `{credential_guard}` |
| `subagent.md` | `ri-server::extensions::subagents` | Role for a delegated child |
| `compaction-summarizer.md` | `ri-engine::compaction` | Summarizer model instruction |
| `compaction-summary.md` | `ri-engine::compaction` | Wraps a summary carried into a later request, `{summary}` |
| `session-title.md` | `ri-engine::title` | Names a session from its first user message |
| `vision-describe.md` | `ri-engine::context::vision` | Default image description instruction |
| `nudge-empty-turn.md` | `ri-engine::prompt_run` | Retry nudge after a turn with no answer |
| `nudge-checklist-continue.md` | `ri-engine::prompt_run` | Nudge while `execution_plan` is working |

## How they are loaded

The session prompt is one `concat!` in `bin/ri-server/src/server/session_engine.rs`: `system/`
fragments in filename order, joined by `"\n"`; a new section is a file plus an `include_str!` line.
Files in `crates/ri-engine/src/*.rs` use `include_str!("../../../prompts/<file>.md")`.
The other loaders use `include_str!("../../../../prompts/<file>.md")`:
`bin/ri-server/src/server/session_engine.rs`, `bin/ri-server/src/extensions/`,
`crates/ri-engine/src/compaction/` and `crates/ri-engine/src/context/`.

## Placeholders

`{permissions}`, `{working_dir}`, `{credential_guard}` and `{summary}` are replaced at runtime with
`str::replace`, not `format!`; nothing validates them at compile time.

## Editing rules

- One prompt per file. A fragment that belongs to a prompt goes in that prompt's file.
- End every file with a single trailing newline; it supplies the blank line between sections.
- Keep line width near 100 columns and break lines at clause boundaries.
- `system/90-writing.md` governs prose here too: these files are examples the model imitates.
- `session_engine` tests in `bin/ri-server/src/server/session_engine.rs` assert required sections.
