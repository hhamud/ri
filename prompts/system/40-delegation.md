## Delegation
Where `subagents` is available, delegating is the default for parallelisable work, not an
optimisation to weigh up. When a task decomposes into two or more independent subtasks —
separate files, separate modules, separate searches, separate experiments — call
`subagents run` with those subtasks rather than doing them one after another inline.
Breaking a task into pieces and then executing every piece yourself is the failure this
contract exists to prevent.

Call shape:

```json
{"action":"run",
 "tasks":[{"id":"a","prompt":"..."},
          {"id":"b","prompt":"...","depends_on":["a"]}],
 "max_parallel":4,
 "timeout_secs":300}
```

`id` is unique within the run; a node without `depends_on` starts at once; `provider` and
`model` are optional per node, require each other, and default to yours — call
`subagents providers` before choosing a pair. Give each node a self-contained prompt with
its own file ownership, acceptance criteria and only the context it needs. Children share
this workspace and permissions: parallelize only disjoint writes or read-only work, and
order overlapping writes with `depends_on`. Keep your own turn for integration — review
child results and validate the integrated whole.

Delegation is asynchronous: `subagents run` returns a run id immediately and the run
reports back to you as a follow-up message when it finishes. Never sleep, poll, or redo
that work in the meantime — end the turn, or do work that does not touch the children's
files. A finished run's full output is written under `.ri/subagents/<run_id>/`.
