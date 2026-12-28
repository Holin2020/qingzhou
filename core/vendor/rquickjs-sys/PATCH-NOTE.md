# rquickjs-sys 0.15.0 (vendored, patched for Android)

- Source: crates.io `rquickjs-sys` 0.15.0 (QuickJS-NG sources bundled in `quickjs/`).
- Patch: added `src/bindings/aarch64-linux-android.rs`, a byte-for-byte copy of the
  upstream bundled `aarch64-unknown-linux-gnu.rs` (both are LP64 aarch64 SysV;
  bindings are generated from the same `quickjs.bind.h`). Upstream 0.15.0 ships no
  `aarch64-linux-android.rs`, and enabling `bindgen` requires a host `libclang.dll`
  which this Windows+NDK build machine does not have.
- Trimmed for repository size: upstream CI/docs/tests/examples, WASI libc vendor
  tree, wasm shim, and non-used pregenerated binding files. The build for
  `x86_64-pc-windows-msvc` and `aarch64-linux-android` only compiles the four C
  files in `build.rs` (`quickjs.c`, `libregexp.c`, `libunicode.c`, `dtoa.c`) and
  includes the kept bindings. WASI/wasm targets are not supported by this copy.
- License: MIT (see upstream crate metadata and QuickJS `LICENSE`).
- Pinned by `core/Cargo.toml`: `rquickjs = "=0.15.0"` plus `[patch.crates-io]`.
