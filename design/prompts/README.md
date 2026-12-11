# Prompts → one core prompt and a set of skills

Mockups for replacing the compiled-in prompt bundle with one small always-on prompt plus
skills a session switches on. Open `index.html` and use the tabs.

## The reduction

The session prompt today is nine fragments concatenated in
`bin/ri-server/src/server/session_engine.rs` — 13.5 KB, about 3.4k tokens, in every request
of every turn. Five of those fragments are procedure, not contract, and a session that never
does that work should not pay for them.

| Today | After | Tokens |
| --- | --- | --- |
| `system/00-intro`, `10-file-tools`, `20-bash`, `50-workspaces`, the trigger lines of `40-delegation` | `core.md` — compiled in, always on | 690 |
| `system/40-delegation` | `delegation` skill | 370 |
| `system/60-git-and-review` | `git` skill | 230 |
| `system/70-plan-and-execute` | `plan` skill | 410 |
| `system/80-code` | `code` skill | 1,040 |
| `system/90-writing` | `writing` skill | 720 |
| `session-scope-custom` + `session-scope-full-host` + `credential-guard-on` + `credential-guard-off` | `scope.md`, one templated file | — |

Compiled prompt files go from 20 to 9. Of those nine, seven are machinery that runs as its own
one-shot call (compaction, session title, image description, two nudges, the subagent role) and
only `core.md` and `scope.md` reach the session prompt. Always-on weight drops 13.5 KB → 2.7 KB.

A coding session lands at 1,960 tokens (core + `code` + `git`). A plain session lands at 690.
A review session at 1,180.

## What stays out of the user's reach

`core.md` and `scope.md` are not editable, and the scope note is appended last. They state the
cage, the tool contract and the permissions actually enforced. A prompt that disagrees with the
kernel about what is permitted is how the model ends up confidently doing something it cannot
do. The machinery prompts are view-only for a different reason: a bad compaction summarizer
destroys sessions silently and the transcript will not show why.

## Resolution order

1. server-generated scope note — never editable, always last
2. `core.md`
3. skills enabled for this session, in enable order, filtered by condition (git repo present,
   subagents available)
4. session free-text instructions

The result is a `ResolvedPrompt` with a hash, logged per request. Screen 4 is that hash made
visible: show the layers, show the byte count, and say plainly when an edited skill will only
take effect in the next session because the cached prefix cannot move.

## Screens

1. **New session** — one setup, with the token cost of each choice stated.
2. **Composer** — the skills that are *on*, and the old `/skills` palette turned into switches.
3. **Skills page** — discovery is unchanged: `.agents/skills` in the workspace shadows
   `~/.agents/skills`. "Default on" is what a new coding session starts with, not a lock.
4. **Prompt inspector** — answers "why did it behave that way" without reading source.

## Not decided here

Whether a profile is a named bundle of skills or just a saved set of switches; whether
`delegation`'s call shape stays in core (a skill the model must enable before it can delegate
cannot bootstrap itself); whether subagents inherit the parent's skills or always run core.
