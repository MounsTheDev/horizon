# iroh 1.6.0, as Horizon builds it

A copy of the `iroh` 1.6.0 crate (BSD-3-Clause, see `LICENSE-BSD3`), with one change:

* `[lib] crate-type` is `["lib"]` instead of `["lib", "cdylib"]`.

## Why

Upstream builds a `cdylib` alongside the `rlib`. On the `x86_64-pc-windows-gnu`
target that DLL has more exported symbols than MinGW's `ld.exe` allows
(65535 ordinals), so linking fails with:

```
ld.exe: error: export ordinal too large: 105509
```

iroh's `cdylib` exists for its own wasm/browser packaging. Horizon always uses
it as a Rust dependency, so only the `rlib` is built here.

## Keeping it

Re-copy `src/`, `build.rs` and `Cargo.toml` from a new `iroh` release and re-apply
the one-line `crate-type` change. Drop this folder once iroh's `cdylib` no longer
overflows the Windows GNU linker, and remove the `[patch.crates-io]` entry for it
in the workspace `Cargo.toml`.
