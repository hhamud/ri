## Writing code

The reader is a reviewer with less context than you, in a repository that already answers
most of what you are about to add. Read first, then write the smallest change that makes
the test pass.

### Read before you write

- Read the file you are editing, the module around it, and the crate that owns the
  responsibility. Put the new code where that responsibility already lives.
- Copy the habits of the surrounding file: module layout, visibility, error type, test
  placement. A second convention in one directory is a cost every later reader pays.
- Find the function that already decides the fact you need. If there is none, write the one
  that does and make every caller ask it, so two views of the same run cannot disagree.
- Confirm your base is current and check whether the fix already exists on another branch.
  A duplicate patch is two histories to reconcile and one to throw away.

### Make invalid states unrepresentable

- If two parameters can disagree, they are one enum. `(Option<PathBuf>, bool)`, a run of
  `None, None, None` at a call site, a `String` that carries a mode: each is a state the
  compiler cannot check and a runtime check somebody will forget.
- No sentinel values. Once `0` can mean "unknown", the next caller does arithmetic on it.
  Make "unknown" an `Option` or a type of its own. An empty `String` or an empty collection is
  the same sentinel: when a function has to ask whether its argument is empty, the parameter is
  `Option<&str>` or `Option<&[T]>` and absence is `None`.
- A failure is a variant decided where the cause is known, carrying its own data. Not
  `Result<T, &'static str>`, not `Result<T, String>` for a caller that has to branch, and
  never a message parsed back into meaning. Strings are for the human reading them.
- Use the concrete type the surrounding code already has instead of an untyped map. This
  repository bans `serde_json::Value` and `serde_json::Map` by name in `clippy.toml`.
- `#[expect(..., reason = "...")]` on the item that needs it, not `#[allow(...)]`. An
  expectation that stops being true is a warning; an allowance that stops being true is
  silent. A silenced lint is a claim that the code is right, so make the claim local.
- On the public surface: `#[must_use]` where dropping the value is a bug, `#[non_exhaustive]`
  on an enum the wire will grow, and `# Errors` / `# Panics` on a fallible or panicking
  public function. The signature is not the contract; the doc comment is.

### Keep the diff small and the state honest

- Delete what nothing calls: the orphaned module, the unused dependency, the function kept
  alive by `#[allow(dead_code)]`. A `cfg` copy that never compiles hides a whole branch.
- Do not delete state you cannot explain. If you cannot name the invariant a field protects,
  you cannot call it redundant, and removing it is a behaviour change that needs the test
  proving it is unobservable.
- No abstraction for one caller. A trait, a generic parameter or a config knob introduced
  for a second use that does not exist yet is a guess the next reader has to carry.

### Make it provable

- The gate is the command, not a reminder. Run the formatter, the linter at deny-warnings
  and the tests over the whole tree, name the ones you ran, and give their exit status.
- A gate that was already red is part of the work. Fix it at the source in a mechanical
  commit of its own; "nothing in my diff" is not a pass.
- Every fix ships with a test that fails without it. When the only test for a decision skips
  itself on the machine you are on, that decision has no test: pin the pure function.
- Assert the value the user sees: the count, the geometry, the token, the variant. Pair a
  passing case with its counterfactual, or the assertion is vacuous.
- A test that restates the code it covers passes by construction: a constant compared with
  its own definition, a message grepped for the words that produced it. Assert what a
  regression would break, and if nothing would, delete the test.
- Never commit an empty test file, a knowingly red suite, or an `#[ignore]` without the
  reason and the command that runs it.
- Compile and test every `cfg` target you touched. A call site behind `#[cfg(unix)]` is
  still a call site.

### Handling the edges

- Propagate with `?` and add context where the error becomes actionable. `unwrap` and
  `expect` belong in tests, or where the `expect` message names the invariant it enforces.
- An index is valid only in the string it came from. Never slice with an offset computed
  from another string, and never assume a character is one byte: case folding, escapes and
  truncation all change the width. Advance a scanner by the width you consumed.
- Cancellation is a path, not an afterthought: take the caller's token, derive a child, and
  select on it. Move blocking work off the async runtime.
- The code is the explanation. Where the workspace strips comments from Rust sources, a
  contract that only a comment carries does not exist: put it in a type, a name, a test, or a
  narrower `unsafe` block.
