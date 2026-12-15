---
name: errpath
description: >
  Reviews how a Rust change affects error propagation, recovery and panic
  paths with cargo errpath. Use when reviewing a Rust PR or branch, checking a
  change for new unwraps or dropped errors, handling errpath findings or allow
  comments, auditing a crate's panics and dropped errors, or setting up the
  errpath GitHub Action.
---

# errpath

`cargo errpath` compares two git refs and reports what changed about how each function can fail. It reads syntax, so it needs no build.

```bash
cargo install cargo-errpath
```

## Review a change

`review` compares the work tree, uncommitted edits included, with the base. `--head <ref>` reviews a commit instead.

```bash
cargo errpath review                                            # against the base check uses
cargo errpath review --base main                                # markdown
cargo errpath review --base main --format json -o review.json   # for tools
cargo errpath review --base main crates/billing                 # some paths
```

No stdout means failure paths stayed the same. Read the stderr line too: it says what `errpath` compared and what it skipped.

In JSON, read `risk`, `changed`, `newFindings`, `new_allows`, `functions`, `coverage` and `notes`.

The report says what changed, not whether it is a bug. When the user asks whether a change is safe, or wants a review before merge, follow [review.md](references/review.md): treat each item as a lead, check it against the bug kinds in [error-bugs.md](references/error-bugs.md), and close every lead with a finding, a question, or the line that clears it.

## Before you finish

```bash
cargo errpath check
```

Runs `cargo fmt --check`, Clippy with `-D warnings`, errpath, and cargo-deny and cargo-shear when they're installed. Fix every failed step. When `check` passes, the change is formatted, Clippy-clean, and adds no unallowed panics, dropped errors or unrecorded error handlers.

If the project ran `cargo errpath init`, Claude Code hooks already do this: one after each edit, and one before you finish.

## Act on findings

| Rule | Meaning | Action |
| --- | --- | --- |
| `no-panic` | The change added a panic path: `unwrap`, `expect`, `unwrap_err`, `expect_err` or a panic macro | Return the error, or allow it with the invariant that holds |
| `no-swallow` | The change dropped an error: `let _ =`, `.ok();`, or a fallback that ignores it, like `map_or(0, ..)` or `unwrap_or_else(\|_\| 0)` | Propagate it with `?`, or handle it with `if let Err(e) = ..` when the caller shouldn't fail. Otherwise allow it with the reason |
| `no-trace` | The change handles or ignores an error without recording it, so it never reaches traces | Record it in the handler: `tracing::warn!(error = %e, "..")`, or `ctx.record_error(&e)` with autotel. Or hand it to the caller: push it into a report, store it in a field, or return it as the handler's value. Or match only the error you expect: `Err(Error::NotFound) => None`. Otherwise allow it with the reason |
| `no-stuck-flag` | A `?` or `return` leaves between setting a flag, counter, key or lock and undoing it | Check before setting it, or undo it in a guard's `Drop` |
| `no-discard` (possible) | `map_err(\|_\| ..)` throws away the error it converts | Keep the source: `map_err(\|e\| MyError::Io(e))`. Otherwise allow it with the reason |
| `no-catch-all` (possible) | A `_ =>` arm takes a variant the change added to an error enum | Add an arm for the variant, or allow it with why the catch-all fits |
| `bad-allow` | An allow comment has no reason or an unknown rule | Fix the comment |

Treat risk as a prompt to read the surrounding code. High means an error is certainly dropped. Moderate covers new panics, possible drops, a new `?` inside a loop, moved steps, errors handled in place (`if let Err(e) = a() { log(e) }`), and changed conversions, return types, order or jumps. Low covers added or removed steps and exits, `.context` text and `match` arms.

## Allow a finding

Put the comment on the line above or at the end of the line. The reason is required, and reviews still show new allows.

```rust
// errpath: allow(no-swallow) receiver hung up during shutdown
let _ = tx.send(1);

let n = commit().unwrap(); // errpath: allow(no-panic) checked at startup
```

Add an allow only when you can state the reason. Ask the author when you can't.

## Audit a crate

For "where can this crate panic" or "what errors does it drop", list every panic and dropped-error node from the IR, then check each against [error-bugs.md](references/error-bugs.md) as in a review, without the diff:

```bash
cargo errpath ir src | jq -r '.functions[] | . as $f | .. | objects | select((.kind? == "panic" or .kind? == "swallow") and .allowed == null) | "\($f.file):\(.line) \($f.id) \(.kind) \(.name)"'
```

Rank by consequence (request handlers, spawned tasks, persistence, money first) and report every row, with the scope you searched. Change nothing unless asked.

## Draw one function

```bash
cargo errpath diagram src/transfer.rs transfer   # Mermaid
cargo errpath ir src                             # versioned JSON
```

Each `?` becomes a step with an exit to its error. An error handled in place, such as `if let Err(e) = a() { log(e) }`, becomes a handled step that carries on. Error names come from callee signatures anywhere in the same crate, and other steps show the enclosing function's error. A closure stored in a `const` or `static` gets a function of its own, named by the field it fills (`SCENARIOS::build`). Review comments include the changed function's diagram.

## GitHub Action

```yaml
permissions:
  contents: read
  pull-requests: write

steps:
  - uses: actions/checkout@v7
    with:
      fetch-depth: 0
  - uses: jagreehal/errpath@v0.10.0
```

Keep `fail-on` at `never` until the team has read a few weeks of output. `comment-on` sets the lowest risk that gets a PR comment, and defaults to `moderate`.

## Limits

`errpath` sees syntax only: code inside macro calls (it reads functions in item wrappers like `cfg_rt!`), the receiver type of a method call and `impl From` bodies stay out of view. Pair it with tests and Clippy. The README lists each limit.
