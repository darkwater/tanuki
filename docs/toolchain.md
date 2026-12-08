# Toolchain

- Pinned: `nightly-2026-12-01` (rustc 1.102.0-nightly, 75a3786af
  2026-11-30), with rustfmt and Clippy, in `rust-toolchain.toml`. Upgraded
  from `nightly-2026-10-01` (the previous incarnation's known-good pin) on
  2026-12-08 with no code changes needed; upgrade deliberately.
- Extra target: `riscv32imac-unknown-none-elf` (ESP32-C6 class), used to check
  that `tanuki-protocol` and `tanuki-client-core` build as `no_std` + `alloc`:

  ```sh
  cargo build -p tanuki-protocol --no-default-features --target riscv32imac-unknown-none-elf
  cargo build -p tanuki-client-core --target riscv32imac-unknown-none-elf
  ```

  Chips without atomic instructions (e.g. ESP32-C3, `riscv32imc`) need the
  firmware to enable `portable-atomic`'s `critical-section` feature, because
  Jiff depends on `portable-atomic`. That is a firmware configuration, not
  something `tanuki-protocol` decides.

- Extra target: `wasm32-unknown-unknown`, for the browser build of
  `tanuki-inspector` (and `tanuki-client` with `--no-default-features
  --features web`). The web build uses [trunk](https://trunk-rs.github.io/trunk/)
  (0.22.2 locally; the Pages workflow pins its own version), which fetches the
  matching `wasm-bindgen` CLI itself:

  ```sh
  cargo build -p tanuki-inspector --target wasm32-unknown-unknown
  cd tanuki-inspector && trunk build --release --public-url /tanuki/
  ```

  Both unstable features below work on this target.

## Unstable features

- `min_specialization` (in `tanuki-protocol`): `Vec<u8>` implements `Data` as
  bytes while every other `Vec<T>` is a list, which needs one impl to
  specialize the other. Tracking issue:
  [rust-lang/rust#31844](https://github.com/rust-lang/rust/issues/31844).
  Verified on the pinned nightly, including the `riscv32imac` `no_std` build.
- `return_type_notation` (in `tanuki-client`, for the bounds of `provide` and
  the `PropertiesSet` impls, and in tests that write the bound themselves):
  `I: Serve<M, dispatch(..): Send>` asks only the `dispatch` future to be
  `Send`, so `Serve` itself needs no `Send` and the `Methods` trait stays as
  written. Callers of `provide` don't need the feature. Tracking issue:
  [rust-lang/rust#109417](https://github.com/rust-lang/rust/issues/109417).
  Verified on the pinned nightly.

(`!` is stable as of Rust 1.100.)
