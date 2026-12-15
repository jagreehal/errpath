# Changelog

## 0.10.0

- `no-trace` accepts an arm whose pattern names one error, such as `Err(LoadError::NotInitialised) => None`, `Err(Error::Io(_)) => 0`, `e @ Err(Kind::Busy)` or `if let Err(Kind::Busy) = poll() { .. }`, the same as a guard that reads the error. A pattern that takes any error, like `Err(_)`, `Err(e)`, `Err(..)` or `Err(io::Error { .. })`, still needs the error recorded.

## 0.9.0

- `no-trace` accepts a handler that stores the error where the caller sees it: `problems.push(format!("{e}"))`, `self.last_error = Some(e)` or `*out = Some(e)`. CLIs and batch jobs that collect errors into a report pass without an allow comment.
- `no-trace` accepts a handler whose value carries the error on, such as `Err(e) => ExitCode::from(e.code())` or `Err(e) => Some(json!({"error": e.to_string()}))`.
- `no-trace` accepts an arm whose guard reads the error, such as `Err(e) if e.kind() == ErrorKind::NotFound => None`.
- `review` without `--base` compares with the same base as `check`.

## 0.8.0

- `no-panic` flags `unwrap_err` and `expect_err`.
- `no-swallow` flags a fallback that ignores the error of a call known to return a `Result`: `map_or(0, ..)`, `unwrap_or_else(|_| 0)` and `map_or_else(|_| 0, ..)`.
- `no-swallow` follows `.map(..)`, `.inspect(..)` and `.inspect_err(..)` back to the call, so it flags `commit().map(|n| n + 1).unwrap_or(0)`.
- `no-swallow` reports a discarded `Result` made from an `Option` as possible: `let _ = lookup().ok_or(e);`.

## 0.7.0

- errpath analyses the functions inside a macro that wraps items, like `cfg_rt! { pub fn f() { .. } }`, in a module, an `impl`, a `trait` or a fn body. The wrapper can hold `macro_rules!` definitions too.

## 0.6.0

- The `no-stuck-flag` rule flags a `?` or `return` that leaves a function between setting something and undoing it: a flag, a counter, a key, a lock, or a helper method that does one of these to `self`. It follows references, clones of shared handles, tuples, wrappers and call results to the state they reach.
- The `no-discard` rule flags `map_err(|_| ..)`, which throws away the error it converts. It's reported as possible.
- The `no-catch-all` rule flags a `match` whose `_` arm takes a variant the change added to an error enum. It's reported as possible.
- Reviews rate a `?` that now runs inside a loop with none before as moderate risk.
- The errpath skill adds a deep review guide and a crate audit.

## 0.5.0

- `no-trace` accepts a handler that reads a borrowed error, as in `match &r`, when `r` itself goes on to the caller through `?`, `return`, the function's value, a local or a closure that runs.
- errpath analyses each closure stored in a `const` or `static` as a function of its own, named by the field it fills (`SCENARIOS::build`). It takes the closure's error type from the field's type, following `use` items, globs, re-exports and generic arguments.
- Reviews list the file and line of each `?` inside a macro that wraps whole items.
- `review` and `ir` skip directories tagged with `CACHEDIR.TAG`, such as Cargo's target dir.
- `check` works in a repository with no commits yet.
- Reviews describe a `loop` with no `break` as that.

## 0.4.0

- `cargo errpath check` runs rustfmt, Clippy with `-D warnings`, errpath, and cargo-deny and cargo-shear when you have them installed. It fails on new findings errpath is certain of and lists the possible ones.
- `cargo errpath init` writes a pull request workflow and Claude Code hooks, and suggests autotel when nothing in the repository exports OpenTelemetry.
- `cargo errpath hook start|edit|stop` keeps a coding agent's work passing `check`: one file after each edit, and every changed Cargo workspace before the agent finishes.
- The `no-trace` rule flags an error handler that records nothing OpenTelemetry can see. Every path through the handler has to hand the error on, panic, emit a `tracing` event, record on a span, or call autotel.
- `review` reads the work tree when you leave out `--head`, accepts a tree such as the empty tree as `--base`, and reads each ref's files in one `git cat-file --batch`.
- Only a certainly dropped error rates as high risk.

## 0.3.0

- Errors handled in place, such as `if let Err(e) = a() { log(e) }`, appear in diagrams as handled steps. Reviews rate one added, removed, or changed to catch a different error as moderate risk.
- A returned `match` that hands its error back (`err => err`) shows as a step with an error exit. A guard on that arm forks the diagram, so reviews catch a changed guard.
- PR comment diagrams carry a one-line caption saying they show error paths.
- The README walks through an agent fixing the two-line PR.

## 0.2.0

- Each `?` now takes its error name from the called function's signature anywhere in the same crate, so more steps show the callee's own error. A library and its binaries resolve as separate crates.
- The GitHub Action setup examples use `actions/checkout@v7`.
- The README shows real `errpath` diagrams as images, so they appear in GitHub Mobile. It also has animated failure paths, a worked pull request review, examples for loops, `match`, early returns and async closures, and a linked interactive page for stepping through the diagrams.

## 0.1.0

First release.

- `cargo errpath review` compares two git refs and reports changes to error propagation, recovery and panic paths.
- `cargo errpath diagram` draws one function as a Mermaid diagram, and `cargo errpath ir` prints the analysis as versioned JSON.
- A GitHub Action posts one sticky PR comment, with inline annotations and a job summary.
- `// errpath: allow(rule) reason` comments allow a finding, and a review still shows them.
