---
"cargo-errpath": minor
---

- The `no-stuck-flag` rule flags a `?` or `return` that leaves a function between setting something and undoing it: a flag, a counter, a key, a lock, or a helper method that does one of these to `self`. It follows references, clones of shared handles, tuples, wrappers and call results to the state they reach.
- The `no-discard` rule flags `map_err(|_| ..)`, which throws away the error it converts. It's reported as possible.
- The `no-catch-all` rule flags a `match` whose `_` arm takes a variant the change added to an error enum. It's reported as possible.
- Reviews rate a `?` that now runs inside a loop with none before as moderate risk.
- The errpath skill adds a deep review guide and a crate audit.
