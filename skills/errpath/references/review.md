# Review a change in depth

Use this when the user wants more than the `cargo errpath review` output: "is
this PR safe", "review the error handling", or a review before merge. The goal
is to report the error-path bugs the change adds or makes reachable, with
evidence, in one focused pass.

`errpath` reports what changed. This review decides whether each change is a
bug. A line can be correct and still add one:

```rust
let guard = self.lock.lock()?;
self.busy.store(true, Ordering::SeqCst);
let url = fetch_url(&req)?;      // added by the change
upload(url, &body)?;
self.busy.store(false, Ordering::SeqCst);
```

`errpath` reports a new step, `fetch_url`. Exit parity shows it: the new `?`
returns with `busy` still true, so every later upload sees a busy uploader.

## Steps

1. **Get the change.** Find the base with `git merge-base`. For a PR, fetch
   its base and head. Read the description for the intended behavior.
2. **List leads.** Run

   ```bash
   cargo errpath review --base BASE --format json -o review.json
   ```

   Every entry in `newFindings` and `new_allows`, and every changed item in
   `functions`, is a lead. Read `notes`, `unparsed_files` and `coverage`: code
   inside macros and unparsed files has no leads, so read those files by
   hand. Add leads `errpath` cannot see: a new error variant, a changed
   `From` impl, a reordered effect. With no output and no notes, report that
   failure paths stayed the same, and stop.
3. **Check each lead against every kind.** Open the function and its callers,
   and apply each kind in [error-bugs.md](error-bugs.md#kinds) that fits. Run
   the [absence checks](error-bugs.md#find-absences) for each lead that adds
   an exit, changes an error type, or adds a path. Follow a lead into
   unchanged code as far as the sequence needs.
4. **Close the ledger**, as in [the lead ledger](error-bugs.md#the-lead-ledger).
   For each new allow, check that its reason is true; a false reason is a
   finding.
5. **Verify** each finding and each clear whose deciding line is in another
   module, as in [verify before reporting](error-bugs.md#verify-before-reporting).
6. **Report.**

## Scope

Report what the change adds, makes reachable, or makes worse. A bug the
changed lines touch but did not cause goes in a short list marked
pre-existing. Do not sweep the crate for unrelated bugs.

Delegate only when the diff is large. Split by module, never by kind, and
give each delegate its hunks, its slice of `review.json`, and both reference
files. Up to about 600 changed lines fits one pass. When the change touches
payments, persistence, a queue, or auth, run a second independent pass and
merge the two ledgers before verifying.

## Report

Start with one line: leads checked, findings that survived verification,
findings dropped.

For each finding, most consequential first:

```text
[kind] input: <what makes it fail>
1. <entry point> (path:line)
2. ...
n. <acting line> (path:line): <what it does>
consequence: <what the user or data ends up with>
introduced by: <diff line, or "pre-existing">
fix: <smallest change: propagate with ?, a guard type, an allow with the reason>
test: <sketch, not run>
```

The test sketch uses the crate's own test style, copied from an existing test
of the same module. Each step becomes an arrange or act line; the assertion
says the consequence does not happen (`assert!(result.is_err())`,
`assert!(!uploader.is_busy())`). Run it only when the user asks. A sketch that
passes against the head means the finding is wrong.

For the most consequential findings, at most three, include
`cargo errpath diagram FILE FN` output so the reader sees the exit.

Then questions in the same format, with the unconfirmed step marked
`assumed`. Then the ledger as a table: lead, kinds checked, result, and the
deciding `path:line`. One line per cleared lead.

Ask before posting review comments to a PR. When posting, put each finding on
its acting line or the diff line that introduced it.
