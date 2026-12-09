# Error-path bug kinds, evidence, and the lead ledger

[review.md](review.md) uses this file. It defines the kinds of error-path bug
to check, how to find the lines that are missing, the evidence a finding
needs, and how each lead is closed.

`cargo errpath` finds the syntax: a new `unwrap`, a `let _ =`, a removed `?`, a
handler that records nothing, a `?` between setting a flag, counter, key or
lock and undoing it (`no-stuck-flag`), `map_err(|_| ..)` (`no-discard`), and a
new error variant landing in a `_ =>` arm (`no-catch-all`). It cannot tell
whether an exit leaves other state behind (a file, a row, a message, state
undone in another file's helper), whether a caller in another crate still
matches every variant, or whether an allow reason is true. Those are the bugs this file covers; treat the rule findings as leads too.

## Kinds

Check every lead against every kind that applies. Report a bug once, under
the kind that names its cause.

1. **Reachable panic.** An `unwrap`, `expect`, index, slice, division,
   `unreachable!` or `todo!` whose invariant the inputs can break: user input,
   file contents, a network reply, a config value, an empty collection. An
   `expect` message or an allow reason states the invariant; check that some
   line actually enforces it on every path.
2. **Dropped error.** `let _ =`, `.ok()`, `.unwrap_or_default()`,
   `.map_or(x, ..)`, `.unwrap_or_else(|_| ..)`, `if let Ok` with no `else`, a
   discarded `JoinHandle`, or an ignored `#[must_use]` value. The caller now
   sees success, or a default value it treats as real data.
3. **Lost context.** `map_err(|_| ..)` or a `From` impl discards the source
   error, so the cause never reaches logs or the caller. A `.context` message
   says something the code does not do.
4. **Changed meaning.** A function's error type, variant, or conversion
   changes, so a caller's `match` on the error now takes a different arm, a
   retry policy treats a permanent error as transient, or an HTTP mapping
   returns the wrong status. `errpath` reports the change; check every
   caller that branches on it.
5. **Unhandled variant.** A new error variant is missing from a `match`,
   `Display`, status-code mapping, retry decision, metric label, or test. A
   `_ =>` arm treats it as another variant without saying so.
6. **Partial effect on early exit.** A `?` or early `return Err` between two
   effects leaves the first without the second: a row written but its
   message not sent, a file renamed but not restored, a flag or counter set
   but not reset, a lock or temp file left behind. Run
   [exit parity](#find-absences).
7. **Error swallowed in a loop.** A per-item error is logged and skipped, or
   stops the loop part way, with no transaction or resume marker. The caller
   gets `Ok` for a partial batch, or a retry repeats the items that worked.
8. **Recovery that hides failure.** A handler returns a default, retries, or
   falls back, and the caller cannot tell. Check that the fallback is valid
   data, the retry has a bound and only repeats idempotent work, and the
   failure is recorded (`no-trace`).
9. **Panic across a boundary.** A panic in a spawned task, a `Drop`, an FFI
   callback, a request handler, or while a `Mutex` is held: the task dies
   silently, the process aborts, or the lock is poisoned for every later user.
10. **Error in cleanup.** Cleanup that can fail (`flush`, `sync_all`, `close`,
    `rollback`) runs in `Drop` or after `let _ =`, so a write that never
    reached disk reports success.

## Find absences

The bugs reviews miss most are lines that are not there. Reading the changed
lines does not find them. Compare instead:

- **Exit parity.** For each function that sets a flag, takes a lock, opens a
  transaction, writes a file, or starts work, list every exit: each `?`, each
  `return`, `break`, panic and normal return. Mark each one as undoing the
  effect or not. A guard type, `Drop` impl, or `scopeguard` covers every exit
  after it is created; a reset at the end of the happy path covers only that
  path. `cargo errpath diagram` draws every exit for you.
- **Sibling parity.** List every caller of the changed function. Compare what
  each does with its error: propagate, convert, log, retry, ignore. A caller
  that ignores what its siblings propagate is a finding by default.
- **Case parity.** For a new error variant or a changed conversion, list every
  place that matches on the sibling variants and check it there.
- **New-path parity.** When the change adds a path that does what an existing
  path does (a bulk version, a fast path, a fallback), list the existing
  path's error handling and check each step on the new path.
- **Loop writes.** A loop that writes persistent state per item and can exit
  with `?` midway is a partial-failure lead.

## Evidence for a finding

A finding names all of these. Without them it is a question.

- **Input:** what makes it fail, such as an empty cart, a timed-out request,
  or a disk that is full.
- **Sequence:** numbered steps from an entry point a user, caller, or job can
  reach, with `path:line` for each.
- **Acting line:** the line that panics, drops, or exits without undoing.
- **Consequence:** what the user, data, or system ends up with, such as a
  crashed worker, an order charged but not saved, or a 500 for a bad request.

## Verify before reporting

Re-read each finding's cited lines. When the host can delegate, give the
finding alone (not the reasoning behind it) to a separate reader and have it
confirm each step. Drop a finding when a step fails: the entry point cannot
reach it, a guard or `Drop` blocks it, or the line says something else. A step
that rests on a dependency's behavior needs its source or docs opened, or it
is marked assumed and the finding becomes a question.

## The lead ledger

A lead is an item from `cargo errpath review` (a finding, a new allow, a
changed step) or a site the absence checks turned up. Every lead ends as one
of:

- **Finding**, with the evidence above.
- **Cleared**, with the `path:line` you read that blocks it: the guard that
  resets the flag, the check that enforces the `expect` invariant.
- **Question**, when one step rests on code you did not read or behavior you
  could not confirm. Name that step.
- **Not checked**, with the reason.

Never report "nothing found" without the ledger.

These are not reasons to clear a lead:

- The `expect` message or allow comment says it cannot happen. Find the line
  that makes it so.
- Only one caller today. A `pub` function is reachable from callers the repo
  does not show.
- A test covers it. Clear only when the test drives the same failing input.
- The caller handles it. Open the caller; then check the others.
- It is only logged. A logged and dropped error is still dropped.
- Clippy and the compiler accept it. Both accept every example in this file.
