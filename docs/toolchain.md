# Toolchain

- Pinned: `nightly-2026-10-01` (rustc 1.101.0-nightly), with rustfmt and
  Clippy, in `rust-toolchain.toml`. Chosen because it was the known-good pin of
  the previous incarnation; upgrade deliberately.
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

## Unstable features

None enabled yet. (`!` is stable as of Rust 1.100.)
