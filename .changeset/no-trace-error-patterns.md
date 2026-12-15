---
"cargo-errpath": minor
---

- `no-trace` accepts an arm whose pattern names one error, such as `Err(LoadError::NotInitialised) => None`, `Err(Error::Io(_)) => 0`, `e @ Err(Kind::Busy)` or `if let Err(Kind::Busy) = poll() { .. }`, the same as a guard that reads the error. A pattern that takes any error, like `Err(_)`, `Err(e)`, `Err(..)` or `Err(io::Error { .. })`, still needs the error recorded.
