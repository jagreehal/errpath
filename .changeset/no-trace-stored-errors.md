---
"cargo-errpath": minor
---

- `no-trace` accepts a handler that stores the error where the caller sees it: `problems.push(format!("{e}"))`, `self.last_error = Some(e)` or `*out = Some(e)`. CLIs and batch jobs that collect errors into a report pass without an allow comment.
- `no-trace` accepts a handler whose value carries the error on, such as `Err(e) => ExitCode::from(e.code())` or `Err(e) => Some(json!({"error": e.to_string()}))`.
- `no-trace` accepts an arm whose guard reads the error, such as `Err(e) if e.kind() == ErrorKind::NotFound => None`.
- `review` without `--base` compares with the same base as `check`.
