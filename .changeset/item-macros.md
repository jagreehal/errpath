---
"cargo-errpath": minor
---

- errpath analyses the functions inside a macro that wraps items, like `cfg_rt! { pub fn f() { .. } }`, in a module, an `impl`, a `trait` or a fn body. The wrapper can hold `macro_rules!` definitions too.
