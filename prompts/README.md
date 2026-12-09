# Prompts

Every prompt the agent runs on lives here as plain Markdown and is compiled in with
`include_str!`, so editing behaviour means editing a `.md` file and rebuilding, not
patching a Rust string literal with `\` continuations and escaped quotes.

## Layout

| File | Used by | Notes |
| --- | --- | --- |
| `system/00-intro.md` | `ri-server::server::session_engine` | First section of the session system prompt |
| `system/10-file-tools.md` | same | Native file/search tools and the "no inbox / no python" note |
| `system/20-bash.md` | same | The bash contract |
| `system/40-delegation.md` | same | The `subagents` contract |
| `system/50-workspaces.md` | same | Workspace and todo ownership |
| `system/60-git-and-review.md` | same | Branch, push and pull request rules |
| `system/70-plan-and-execute.md` | same | `execution_plan` discipline |
| `system/90-writing.md` | same | How to write prose, headings, reports, commits. Last on purpose: the model reads the style rules closest to the turn it is about to write |
| `session-scope-custom.md` | `ri-server::server::session_engine` | Custom Access addendum, `{permissions}` placeholder |
| `session-scope-full-host.md` | same | Full Computer addendum, `{working_dir}`, `{credential_guard}` |
| `credential-guard-on.md` | same | Guard-active sentence for `{credential_guard}` |
| `credential-guard-off.md` | same | Guard-off sentence for `{credential_guard}` |
| `subagent.md` | `ri-server::extensions::subagents` | Role instructions prepended for a delegated child |
| `compaction-summarizer.md` | `ri-engine::compaction` | System instruction for the summarizer model |
| `compaction-summary.md` | `ri-engine::compaction` | Wraps a summary carried into a later request, `{summary}` placeholder |
| `vision-describe.md` | `ri-engine::context::vision` | Default image description instruction |
| `nudge-empty-turn.md` | `ri-engine::prompt_run` | Retry nudge when a turn produced no answer |
| `nudge-checklist-continue.md` | `ri-engine::prompt_run` | Nudge while an `execution_plan` is still working |

## How they are loaded

The session system prompt is assembled from the `system/` fragments in filename order by
one `concat!` in `bin/ri-server/src/server/session_engine.rs`. Adding a section means
adding a file and one `include_str!` line; the file order in that `concat!` is the order
the model reads.

Every source file that loads a prompt sits below the repository root, so the include paths
go up out of the package and back in:
`include_str!("../../../prompts/<file>.md")` from `crates/ri-engine/src/*.rs` and
`include_str!("../../../../prompts/<file>.md")` from
`bin/ri-server/src/server/session_engine.rs`, `bin/ri-server/src/extensions/`,
`crates/ri-engine/src/compaction/` and `crates/ri-engine/src/context/`.

## Placeholders

`{permissions}`, `{working_dir}`, `{credential_guard}` and `{summary}` are substituted at
runtime with a plain `str::replace`, not `format!`, so Markdown braces need no escaping.
Keep placeholder names exact; nothing validates them at compile time.

## Editing rules

- Keep one prompt per file. A fragment that is not its own prompt belongs in the file of
  the prompt it is part of.
- End every file with a single trailing newline. The fragments are joined with `"\n"`, so
  the blank line between sections comes from the trailing newline, not from the joiner.
- The shipped prompt is copied verbatim, so keep line width near 100 columns and avoid hard
  wrapping mid-sentence where a reflow would change meaning.
- `system/90-writing.md` governs the model's prose. Prose added to any of these files is an
  example the model will imitate, so it should follow that guide too.
- Tests in `bin/ri-server/src/server/session_engine.rs` assert that the assembled prompt
  keeps its required sections. Change a heading or delete a contract sentence and those
  tests should fail, which is the point.
