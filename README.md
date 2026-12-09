# Tanuki

> [!IMPORTANT]
>
> **Vibe meter**: I'm designing the API and how the system should work but the
> code is AI-written.

Tanuki is a personal automation broker in the style of D-Bus/varlink.
Clients provide **interfaces** (such as `tanuki.on_off`) on **entities** (such
as `living-room.ceiling-lamp`); other clients subscribe to their properties
and events and call their methods. It's for smart home devices as well as
computers and phones (continuity features like a shared clipboard).

This is a new incarnation; earlier ones live on the `mqtt-like` (topic tree)
and `code-first` branches. See [docs/spec.md](docs/spec.md) for the model and
the decisions so far.

## Layout

- `tanuki-protocol/` — wire messages, names, values and codecs
  (`no_std` + `alloc`, including the MessagePack codec)
- `tanuki-client-core/` — sans-io client state machine: handshake, IDs,
  answer matching and routing, plus the frame codec and size limit
  (`no_std` + `alloc`)
- `tanuki-client/` — async client: `Client` and the `Connection` future over any
  byte-frame transport, typed and raw calls, providing and watches (`watch`/`watch_raw`, with
  `.states()`), and the WebSocket `connect` (feature `tokio`, `ws://` and
  `wss://`) or `connect_web` (feature `web`, for browsers); also re-exports
  the protocol and macros, so crates below the facade can generate interfaces.
  `no_std` + `alloc` without the `std` feature, with `critical-section`
  for its locks instead (embedded), like `tanuki-interfaces` and `tanuki`;
  `connect_embassy` (feature `embassy`) is the `ws://` transport over
  embassy-net
- `tanuki-macros/` — proc macros: `#[derive(Data)]` and `#[interface]`
- `tanuki/` — the facade applications depend on: the client, the protocol,
  the macros and the standard interfaces, all as `tanuki::..` (generated code
  refers to it as `::tanuki`)
- `tanuki-interfaces/` — the `tanuki.*` standard interfaces (`tanuki.battery`,
  `tanuki.volume`, `tanuki.cover`), reached as `tanuki::interfaces`
- `tanuki-inspector/` — egui inspector (entities, interfaces, properties; read-only),
  native and in the browser
- `tanukid/` — server daemon: a synchronous core plus its owning task, the
  WebSocket layer and the HTTP endpoints (push, call, read)

Interfaces are declared with `#[tanuki::interface]` (traits, descriptions,
`Serve` and proxies are generated) and used through the typed client layer:
`client.provide(..)` with `Provided<I>` handles, `client.proxy::<I>(..)` and
`client.watch::<I>(..)`. The `tanuki.*` interfaces are `tanuki::interfaces::*`.

## Run

```sh
cargo run -p tanukid       # listens on 127.0.0.1:5167; set TANUKI_LISTEN to change
```

Read a snapshot over HTTP as JSON, nested entity, interface, instance (also
`/entities` and `/entities/phone`):

```sh
curl -s http://127.0.0.1:5167/entities/phone/tanuki.battery | jq .properties.level
```

Connect a WebSocket to `/ws`. Clients speak MessagePack in binary frames,
one message per frame; a text frame closes the connection with code 1003. The
first frame is the handshake. The messages below are shown in JSON-like
notation for the MessagePack maps they are: enums are single-entry maps with
kebab-case variant names (`{"set-offline": {..}}`), results are `{"ok": ..}` or
`{"err": ..}`, bytes are `bin`, timestamps are the MessagePack timestamp
extension (−1) and durations extension 1, which JSON can't show:

```
{"hello": {"client": "desk script"}}
{"subscribe": {"request": 1, "subscription": 1, "query": {}}}
{"provide": {"request": 2, "key": {"entity": "desk", "interface": "tanuki.on_off"}, "properties": {"on": true}}}
{"call": {"request": 3, "key": {"entity": "desk", "interface": "tanuki.on_off"}, "method": "set", "args": {"on": false}, "timeout": <1.5 s duration>}}
```

A script without a session can push properties over HTTP: the instance is then
`Pushed` (nobody can call it). The client name goes in the `tanuki-client`
header or the `client` query parameter, the body is JSON (`{"$bytes":
"<base64>"}` for bytes), and success is `204`:

```sh
curl -X PUT http://127.0.0.1:5167/entities/phone/tanuki.battery \
  -H 'tanuki-client: phone cron' -H 'content-type: application/json' \
  -d '{"level": 80}'
```

It can call a method the same way: the body is the argument map (leave it out
for none), `?timeout=` gives seconds, and the return value comes back as JSON
with `200`. A call that fails outside the method is `404` (no instance or
method), `400` (bad arguments), `503` (offline or pushed), `502` (provider
failed) or `504` (timeout), with a plain-text reason:

```sh
curl -X POST http://127.0.0.1:5167/entities/tv/tanuki.volume/set_level \
  -H 'tanuki-client: desk script' -H 'content-type: application/json' \
  -d '{"level": 20}'
```

The inspector connects to `wss://tanuki.fbk.red/ws` by default. Natively, give
another URL as the first argument or in `TANUKI_URL`:

```sh
cargo run -p tanuki-inspector                       # or: cargo run -p tanuki-inspector ws://127.0.0.1:5167/ws
```

In the browser it is built with [trunk](https://trunk-rs.github.io/trunk/)
(`cargo install trunk --locked`) and published to GitHub Pages from `master` at
<https://darkwater.github.io/tanuki/>:

```sh
cd tanuki-inspector && trunk serve    # http://127.0.0.1:8080, connects to the default URL
```

## Deploy

The server ships as the `tanukid` Arch package in the Fubuki registry
(`fubuki`, group `extras`; x86_64 and aarch64), built and published by Forgejo
Actions on git.dark.red (`.forgejo/workflows/package.yml`) on every push to
`master`, with a UTC timestamp version. It installs `/usr/bin/tanukid` and the
system unit `packaging/tanukid.service`, which listens on `127.0.0.1:5167`
behind a reverse proxy as a dynamic user:

```sh
sudo pacman -Syu tanukid
sudo systemctl enable --now tanukid
journalctl -u tanukid -f
```

Upgrading the package doesn't restart the service: `sudo systemctl restart
tanukid` (the registry is in memory, so providers provide again).

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p tanuki-protocol --no-default-features --target riscv32imac-unknown-none-elf
cargo build -p tanuki-client-core --target riscv32imac-unknown-none-elf
cargo build -p tanuki --no-default-features --features critical-section --target riscv32imac-unknown-none-elf
cargo clippy -p tanuki --no-default-features --features critical-section --target riscv32imac-unknown-none-elf -- -D warnings
cargo clippy -p tanuki --no-default-features --features embassy --target riscv32imac-unknown-none-elf -- -D warnings
cargo clippy -p tanuki-client --features embassy --all-targets -- -D warnings
cargo test -p tanuki-client --features embassy
cargo build -p tanuki-client --no-default-features --features std
cargo build -p tanuki --no-default-features --features std
cargo build -p tanuki-inspector --target wasm32-unknown-unknown
cargo clippy -p tanuki-inspector --target wasm32-unknown-unknown -- -D warnings
(cd tanuki-inspector && trunk build --release --public-url /tanuki/)
```

By hand, since CI has no Xtensa toolchain (see `docs/toolchain.md`):

```sh
cargo +esp build -p tanuki --no-default-features --features embassy \
  --target xtensa-esp32-none-elf -Zbuild-std=core,alloc
```
