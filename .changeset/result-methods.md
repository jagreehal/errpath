---
"cargo-errpath": minor
---

- `no-panic` flags `unwrap_err` and `expect_err`.
- `no-swallow` flags a fallback that ignores the error of a call known to return a `Result`: `map_or(0, ..)`, `unwrap_or_else(|_| 0)` and `map_or_else(|_| 0, ..)`.
- `no-swallow` follows `.map(..)`, `.inspect(..)` and `.inspect_err(..)` back to the call, so it flags `commit().map(|n| n + 1).unwrap_or(0)`.
- `no-swallow` reports a discarded `Result` made from an `Option` as possible: `let _ = lookup().ok_or(e);`.
