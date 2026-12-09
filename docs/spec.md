# Tanuki — specification

Tanuki is a central server through which clients expose and use things in the
user's environment: smart home devices, but also computers and phones
(continuity-style features such as a shared clipboard), scripts and services.

This incarnation replaces the topic tree (branch `mqtt-like`) with a
D-Bus/varlink-like model of **entities** that implement **interfaces**.

Status markers: **Decided** items are agreed. **Proposal** and **Open** items
are not decisions yet.

## Entities

**Decided.**

- An entity is identified by a user-supplied entity ID, e.g.
  `living-room.ceiling-lamp`. It usually represents a physical device (a lamp,
  a remote, a desktop computer, a phone), but needn't.
- Nobody owns an entity. Clients own *interface instances* on entities, and
  several clients can provide different interfaces on the same entity.
- Providers use the final entity ID directly. A common, optional interface on a
  provider's own entity (e.g. a Zigbee bridge) that lets the user remotely
  configure which entity IDs it uses is a possible later addition; it is not in
  the first version.

**Open:** entity ID syntax, and whether the dot carries meaning or is purely
convention.

## Interfaces

**Decided.**

- An interface has a name (e.g. `tanuki.on_off`, `tanuki.light`, custom
  `foo.system`) and consists of:
  - **Properties:** one struct. The provider sends it to Tanuki, which stores
    it. Other clients can read and subscribe to it. All properties of an
    interface are always updated and communicated together, so an update is
    atomic per interface instance.
  - **Events:** one enum. Delivered to subscribers, not stored (e.g. a button
    press on a remote).
  - **Methods:** calls from other clients, routed to the provider, which
    replies. This is how clients write to or command an interface.
- In Rust this maps to: struct properties, enum events, trait/impl methods.
  An interface is declared as an inline module holding all three parts; a
  provider implements the methods trait and updates its properties through a
  handle it holds:

  ```rust
  #[tanuki::interface("tanuki.on_off")]
  pub mod on_off {
      pub struct Properties { pub on: bool }   // the macro adds the derives
      pub enum Event { .. }                    // optional; missing means `!`
      pub trait Methods {
          async fn set(&self, on: bool);
      }
  }

  impl on_off::Methods for HueLamp {
      async fn set(&self, on: bool) {
          self.hue.set_on(self.id, on).await;
          self.on_off.set(on_off::Properties { on });
      }
  }
  ```

  The traits are split so interface definitions and serving work without the
  async client (embedded):

  ```rust
  // tanuki-protocol (no_std)
  pub trait Interface: 'static {
      const NAME: &'static str;                      // checked by the macro at compile time
      type Properties: Properties<Interface = Self>;
      type Event: Data + Clone + Debug + PartialEq + Send + Sync;
      fn describe() -> InterfaceDescription;
  }
  pub trait Properties: Data + Clone + Debug + PartialEq + Send + Sync + 'static {
      type Interface: Interface<Properties = Self>;
  }
  // provider side; on the marker because of the orphan rule. No Send, no boxing.
  pub trait Serve<M>: Interface {
      fn dispatch(provider: &M, method: &MethodName, args: Value)
          -> impl Future<Output = Result<Value, ProviderError>>;
  }

  // tanuki-client
  pub trait Callable: Interface {
      type Proxy;
      fn proxy(client: Client, key: InstanceKey) -> Self::Proxy;   // client.proxy::<I>(&id)
  }
  ```

  The macro re-emits the module with `#[derive(tanuki::Data, Clone, Debug,
  PartialEq)]` added to every struct and enum in it (more derives can be
  added by hand; generic code over `I: Interface` can rely on these), leaves
  the `Methods` trait as written (except for an added
  `#[allow(async_fn_in_trait)]`: its `Send` advice doesn't apply, see
  below), passes other items (`use`, `impl`,
  functions, constants) through unchanged, and adds:

  ```rust
  pub enum Interface {}                       // impl Interface, Callable, Serve<M: Methods>
  impl tanuki::Properties for Properties { type Interface = Interface; }
  pub struct Proxy { client: Client, key: InstanceKey, timeout: Option<Duration> }
  impl Proxy {
      pub async fn set(&self, on: bool) -> Result<(), CallError>;
      pub fn with_timeout(self, timeout: Duration) -> Self;
  }
  ```

  The async client requires `Send` only where it spawns, with return type
  notation: `provide` asks for `I: Serve<M, dispatch(..): Send>` and
  `M: Send + Sync + 'static`. A provider whose futures aren't `Send` (e.g.
  `Rc`/`RefCell` state on a single-threaded embedded executor) can still be
  served by its own loop over the sans-io core, calling `I::dispatch`.
  Rewriting the trait's `async fn`s to `-> impl Future + Send` was the
  earlier plan; RTN needs no rewrite and keeps the trait as written.
- Methods take `&self` and named parameters (no patterns, generics or
  non-async methods; those are compile errors). Parameter names are the keys
  of the argument map, which the provider decodes like a struct, so the
  lenient decoding rule applies: a new trailing `Option` parameter doesn't
  break old callers. Return types aren't special-cased: a method returns any
  `R: Data` (a domain error is just `Result<T, E>`), and the proxy returns
  `Result<R, CallError>`; a reply that doesn't decode is
  `CallError::InvalidReply`.
- A missing `Event` enum means `type Event = !` (`!` implements `Data`). A
  missing or empty `Methods` trait is generated as `pub trait Methods {}`
  with a blanket impl for every type, so a properties-only interface needs
  no empty impl.
- **Requirement:** interface definitions must not trip up rust-analyzer.
  Goto definition on a method (proxy call or provider), a properties field or
  an event variant must land on the user-written definition. Generated items
  reuse the user's identifier tokens (keeping their spans); new names get the
  span of the attribute's name literal. If the input doesn't parse, the macro
  emits it unchanged plus a `compile_error!`, so user-written items keep
  resolving. Measured on rust-analyzer 1.102.0-nightly (2026-12-07) with a
  prototype of this design and of a trait-attribute alternative; the
  alternative was more robust while typing (only errors inside the trait
  hide generated items, not errors in the properties or events), but the
  module form was chosen for keeping an interface in one unit.
  **Possible later improvement:** parse methods individually so the proxy
  keeps the finished methods while one is half-typed.
- There is no atomicity across interfaces. `tanuki.light.set()` may also turn
  the lamp on although on/off belongs to `tanuki.on_off`; the provider updates
  `light` before `on_off` and brief inconsistency is accepted.
- For the first version the server brokers arbitrary values: properties,
  events, call arguments and replies are opaque data to it. Interface shape is
  expressed in the Rust types on the client side.
- Interface descriptions are designed now, informational only: the
  inspector (below) needs them to list methods and render types. Enforcement
  by the server stays **deferred** (the intention remains, since D-Bus's
  looseness is a known weakness). They were first deferred because the
  original proposal bundled descriptions with enforcement, exact-equality
  rules, an authority rule for custom interfaces and a ban on serde
  attributes; since then the encoding became mechanical, the module macro
  sees all of an interface's types, and partial implementations were dropped.
- Descriptions reach the server per interface name, not per instance: any
  typed client sends the descriptions of the interfaces it uses (provides,
  watches or calls), once per session, so a `curl` job sends none and the
  battery widget's description covers the phone's pushes. For now the server
  keeps the latest per name. **Later (user):** versioned semantics, where a
  backwards-compatible update to an interface raises its version, the
  highest version is used, and only incompatible differences are warned
  about. Not built until something reads descriptions (the inspector).
- Interface payload types don't use serde. Our own trait maps them to and
  from `Value` and describes them, generated by one derive, so encoding,
  decoding and description come from the same tokens and nothing has to
  follow serde attributes:

  ```rust
  pub trait Data: Sized {
      fn to_value(&self) -> Value;                             // infallible
      fn from_value(value: Value) -> Result<Self, DataError>;  // errors carry a path
      fn describe() -> Type;
  }
  impl<T: Data> Data for Vec<T> { default fn to_value(&self) -> Value { /* List */ } }
  impl Data for Vec<u8> { fn to_value(&self) -> Value { /* Bytes */ } }  // min_specialization
  ```

  Types inside an interface module get it implicitly; shared types use
  `#[derive(tanuki::Data)]`. Third-party types are rare in interfaces (a
  third-party serde representation is a liability in a cross-language
  contract): a small set gets built-in impls with defined encodings, others
  need a newtype with a manual impl. This replaces the serde-based
  `to_value`/`from_value` (`payload/`). The protocol messages derive `Data`
  too, so tanuki-protocol drops serde: one serialization model, and the
  codec only maps `Value` to bytes and back.
- `describe()` returns a `Type`, written out inline (`name` is for display
  only). Recursive types are unsupported: `describe()` would not terminate.
  A table of named definitions can replace this if it's ever needed.

  ```rust
  pub enum Type {
      Unit, Bool, Int, Float, String, Bytes, Timestamp, Duration,
      Option(Box<Type>), List(Box<Type>), Map(Box<Type>),   // Map: string keys
      Struct { name: String, fields: Vec<Field> },
      Enum { name: String, variants: Vec<Variant> },
      Value,                                                // anything
  }
  pub struct Field { pub name: String, pub ty: Type, pub optional: bool }
  pub struct Variant { pub name: String, pub payload: Payload }
  pub enum Payload { Unit, Newtype(Type), Struct(Vec<Field>) }
  ```

  `Int` carries no range; ranges and similar annotations can go in extra
  metadata later. Interface descriptions derive `Data` themselves (as does
  `Type`), so they can travel later:

  ```rust
  pub struct InterfaceDescription { pub name: InterfaceName, pub properties: Type,
                                    pub event: Option<Type>,     // None for `!`
                                    pub methods: Vec<MethodDescription> }
  pub struct MethodDescription { pub name: MethodName, pub params: Vec<Field>, pub returns: Type }
  ```

  A domain error shows up in `returns` as the `Result` enum.
- Derive mapping. Variant names are converted to kebab-case by one fixed
  rule (`LongPress` → `"long-press"`, `HTTPError` → `"http-error"`), since
  they are mostly events; field, parameter and method names are Rust
  snake_case identifiers and stay as written.

  | Rust | `Value` |
  |---|---|
  | `struct S { a: T }` | `{"a": ..}` |
  | `struct Percent(u8)` (newtype) | the inner value |
  | `struct Unit;`, `()` | `Null` |
  | `enum E { Pressed }` | `"pressed"` |
  | `enum E { Level(u8) }` | `{"level": 5}` |
  | `enum E { LongPress { millis: u32 } }` | `{"long-press": {"millis": 800}}` |
  | tuple structs with 2+ fields, tuple variants, generics | compile error for now |

  `Result<T, E>` follows the same enum rule: `{"ok": ..}` / `{"err": ..}`.
- Decoding is lenient in exactly two ways: unknown fields are ignored and a
  missing `Option` field is `None`. Any other missing field is an error,
  including `()`, unless it is marked `#[data(default)]`, which decodes a
  missing field as `Default::default()` (fields only, no container-level
  default). `Field::optional` is set for both, so the inspector can show
  what may be left out. An interface can thus gain an optional field without
  breaking old clients. Encoding always writes every field (`None` as `Null`).
- Numbers are loose, because JSON doesn't distinguish `4` from `4.0` and the
  server's JSON layer can't know the target type: a float field also accepts
  an `Int`, and an integer field also accepts a whole `Float` in its range
  (`80.0` → `80`; `80.5` or `300.0` for a `u8` stay errors). This applies to
  MessagePack input too. **Uncertain design:** the alternative is an
  explicit `{"$int": 5}` in JSON, precise but unwieldy.
- Built-in impls: `bool`, `i8`..`i64`, `u8`..`u32`, `f32`, `f64`, `String`,
  `Vec<T>` (`Vec<u8>` as bytes), `Option`, `Box`, `Arc`, `BTreeMap` (and
  `HashMap` with std) with string-like keys, `Value`, our name and ID types
  (strings, validated by `from_value`), `jiff::Timestamp`,
  `jiff::SignedDuration` and `core::time::Duration` (negative durations are
  rejected by `from_value`; one beyond `i64` seconds saturates in
  `to_value`); `bytes::Bytes` behind a feature.
  `u64`, `usize` and `i128` don't implement `Data` (they don't fit `i64` or
  depend on the platform). `DataError` carries a path to the failing part
  (`.color.r: expected int, found string`).
- The macros are proc macros for now. **Idea for later:** declarative derive
  and attribute macros (`macro Data { derive() (..) { .. } }`) once
  rust-analyzer supports them and macros 2.0 kinks such as exporting idents
  are worked out (not necessarily stabilised).
- Breaking changes to an interface mean a new interface name.

## Providers and ownership

**Decided.**

- One provider per (entity, interface). Providing always succeeds and takes
  over the instance; the new provider's initial properties replace the old
  ones. Taking over from an online provider, or from a provider with a
  different client name, is logged as a warning. (This replaces an earlier
  decision that providing an online instance is an error: a restarting
  provider must not be locked out by its own half-dead previous connection.)
  The displaced online session is told it lost the instance.
- Properties are retained when the provider disconnects.
- No pending intents: there is no retained "desired" member kind (the
  `mqtt-like` 2×2 instant/retained × input/output matrix is dropped).
- No partial implementations in the system design: no `NotImplemented` error
  or optional methods. A provider that can't honour a request (e.g. wake-on-LAN
  asked to turn a PC off) ignores and logs it; its properties keep reporting
  the truth. Convenience operations such as `toggle` belong in client
  libraries, built on properties and basic methods, not in interfaces.

- The server keeps a registry of interface instances, keyed by (entity,
  interface). There is no separate entity table yet; entities are the IDs that
  occur in it. Each instance always has properties (providing requires initial
  properties), an update time, and a provider that is online (client name and
  session), offline (client name and since when) or pushed (client name):

  ```rust
  struct Instance { properties: Value, updated_at: Timestamp, provider: Provider }
  enum Provider {
      Online  { client: ClientName, session: SessionId },
      Offline { client: ClientName, since: Timestamp },
      Pushed  { client: ClientName },          // set without a session; when: updated_at
  }
  ```
- An instance goes offline when its provider's session ends, or when the
  provider explicitly marks it offline while staying connected (e.g. a bridge
  lost contact with the device). Its properties are kept.
- A one-off script (e.g. a phone's cron job posting its battery level) pushes
  properties over HTTP without a session. The instance is then `Pushed`:
  nobody can call its methods, but it isn't offline either, because
  "offline" means a session ended and a pushing provider never had one
  (`curl` succeeding must not read as the phone going offline). Freshness is
  judged from `updated_at` by the consumer. A push is an ordinary provide
  otherwise: it takes over an online instance (logged; the session is told
  it lost it), and a later session providing the instance takes it over.
  A pushed instance can be removed like an offline one. Calling it fails
  with `RemoteError::ProviderPushed` (nobody to answer).
- Instances are removed explicitly: the online provider may remove its own
  instance, and any client may remove an offline instance (e.g. a leftover,
  from an inspector). No automatic expiry.
- The first version keeps the registry in memory only; after a server restart
  providers provide again. Keep persistence in mind: saving the registry and
  restoring every instance as offline is the intended later addition.

## Method calls

**Decided.**

- A caller sends a call (entity, interface, method, named arguments as a
  map). The server looks up the online provider, records a pending call under
  a server-assigned call ID and forwards it. The provider returns a result,
  which the server forwards to the caller.
- Arguments travel as a map keyed by parameter name (`"args": {"on": true}`);
  a method without parameters sends an empty map. The return value travels
  as itself.
- The server doesn't know domain errors: a method returning `Result<T, E>`
  serializes that whole result as its opaque return value (`{"ok": ..}` /
  `{"err": ..}`), which becomes the inner `Result` for the
  caller.
- A pending call belongs to the provider's session, not to the instance:
  marking the instance offline or removing it doesn't fail the call; the
  provider's session ending does (`ProviderGone`). If the caller disconnects,
  its pending calls are dropped and late returns are logged and ignored.
- A caller is a session or sessionless (an HTTP call), the analog of
  `Provider::Pushed` on the provider side. The sessionless caller isn't
  modelled as a short-lived session, so that sessions can become observable
  later without HTTP calls showing up as sessions. It keeps its client name:

  ```rust
  enum Caller {
      Session     { session: SessionId, request: RequestId },  // answered with Reply
      Sessionless { ticket: Ticket, client: ClientName },      // answered with Effect::Answer
  }
  struct PendingCall { caller: Caller, provider: SessionId }
  ```

  It follows the same rules (timeout, `ProviderGone`). A sessionless caller
  that goes away isn't noticed until its answer is due; the answer is then
  dropped (logged).
- The server enforces call timeouts. The caller may give a timeout per call;
  otherwise a server default applies (provisional: 30 s). On expiry the
  caller gets `Timeout` and the pending call is dropped; a late return is
  logged and ignored. The client library relies on this instead of keeping
  its own timers.

## Subscriptions

**Decided.**

- A connection can hold several independent subscriptions, each with its own
  ID, initial snapshot and change stream. Overlapping subscriptions each
  receive the same change. A subscription ends on unsubscribe or when the
  connection closes.
- A subscription has one query; its conditions are ANDed. OR is done by
  opening several subscriptions and joining the streams in the client.

  ```rust
  enum Selector<T> { Any, Equals(T), OneOf(Vec<T>) }  // more operators when needed
  struct Query { entity: Selector<EntityId>, interface: Selector<InterfaceName> }
  ```
  Metadata selectors are intended to join the query later.
- A subscription starts with a snapshot of all matching instances, then
  receives changes without a gap in between. Every change carries the whole
  instance; removals and events are separate changes:

  ```rust
  enum Change {
      Instance { key: InstanceKey, instance: Instance },
      Removed { key: InstanceKey },
      Event { key: InstanceKey, event: Value },
  }
  ```
- Subscriptions deliver both instance changes and events.

## Wire protocol

**Decided** (shape; names may still change).

- WebSocket with MessagePack in binary frames; MessagePack is the canonical
  data model. A text frame is a protocol violation. JSON is not a main wire
  format (see the JSON convenience layer below).
- Every client request carries a client-chosen `RequestId` and gets exactly
  one answer: `Done` for registry operations, `Reply` for calls.
- Subscription IDs are chosen by the client; a duplicate is an error.
- Values are dynamic: `Null | Bool | Int(i64) | Float(f64) | String |
  Bytes | Timestamp(jiff::Timestamp) | Duration(jiff::SignedDuration) |
  List | Map<String, Value>`, a subset of MessagePack's model. Floats may be
  NaN or infinite, as MessagePack allows; the JSON layer translates them (to
  `null`). The subset can be widened (`u64`, non-string keys, ...) when
  something needs it.
- Timestamps are MessagePack's ext −1, in the smallest of its 32, 64 and
  96-bit forms (`updated_at` too); ones outside jiff's range are a decode
  error. Durations are ext 1 (negative numbers are reserved for the
  MessagePack spec): 8 bytes of `i64` nanoseconds when they fit (about ±292
  years), otherwise 12 bytes of `i64` seconds and `i32` nanoseconds with the
  same sign; decoders accept both. Other extension types are a decode error.
  The JSON layer writes timestamps as RFC 3339 strings.
- The `Value` of an interface payload type is what its `Data` impl says
  (see Interfaces); `Vec<u8>` is `Bytes` by type. Serializing typed values
  straight into messages, skipping `Value`, is a pure optimisation for later
  (e.g. an `encode` method on `Data`).
- Provisional encoding details (chosen during implementation):
  - Message enums are externally tagged like every `Data` enum:
    `{"set-offline": {"request": 1, ...}}`. (Internal tagging made Serde
    buffer the message, which broke MessagePack bytes in `mqtt-like`.)
  - The first message is a separate `Handshake::Hello { client }`; later
    messages are `ClientMessage`s, so a second hello is simply not a valid
    message.
  - `Subscribe` and `Unsubscribe` also carry a `RequestId` and are answered
    with `Done` (for `Subscribe`, after its `Snapshot`).
  - MessagePack encodes structs as maps with field names and bytes as native
    binary.
  - Call timeouts are a `Duration` (`timeout`).
  - Results are `{"ok": ...}` / `{"err": ...}`, like any `Data` enum.
- Pushing over HTTP (first part of the JSON layer):

  ```sh
  curl -X PUT http://tanuki:5167/entities/phone/tanuki.battery \
       -H 'tanuki-client: phone-cron' -H 'content-type: application/json' \
       -d '{"level": 80}'
  ```

  The path reads "this interface of this entity" (`instances` is the
  internal name, not a public one). The client name comes from the
  `tanuki-client` header or a `client` query parameter (both given and
  different: an error). `204` on success, `400` with a plain-text reason for
  a bad name, bad JSON or no client name, `415` for another content type.
  JSON maps to `Value` as null, bool, number (a whole number that fits `i64`
  is `Int`, anything else `Float`), string, array, object, and
  `{"$bytes": "<base64>"}` as bytes. The server handles it as a provide
  without a session (`Provider::Pushed`); subscribers see an ordinary change.
- Reading over HTTP: `GET /entities`, `GET /entities/{entity}` and
  `GET /entities/{entity}/{interface}` return a snapshot as JSON, nested
  entity → interface → instance like the paths (the narrower ones return the
  sub-object; an unknown instance is `404`, an entity without instances an
  empty object). An instance is its `Data` value as JSON:

  ```json
  {"phone": {"tanuki.battery": {
      "properties": {"level": 80, "charging": null},
      "updated_at": "2026-12-09T00:10:00Z",
      "provider": {"pushed": {"client": "phone-cron"}}}}}
  ```

  `Value` → JSON is the reverse of the push mapping: numbers as numbers
  (NaN and infinity as `null`), bytes as `{"$bytes": "<base64>"}`,
  timestamps as RFC 3339 strings, durations as seconds (a float number).
- Calling over HTTP, as a sessionless caller (see Method calls):

  ```sh
  curl -X POST http://tanuki:5167/entities/tv/tanuki.volume/set_level \
       -H 'tanuki-client: desk script' -H 'content-type: application/json' \
       -d '{"level": 20}'
  ```

  The body is the argument map as JSON, by the push mapping; an empty body
  is `{}` and needs no content type. The client name is given as for a push
  (required). An optional `timeout` query parameter gives seconds
  (`?timeout=2.5`); otherwise the server default applies. The return value
  is `200` with JSON (`null` for `()`, a domain `Result` as `{"ok": ..}` /
  `{"err": ..}`). A call failing outside the method is a status with a
  plain-text reason: `NotProvided`, `UnknownMethod` `404`;
  `InvalidArguments` `400`; `ProviderOffline`, `ProviderPushed` `503`;
  `ProviderGone`, `TooLarge` `502`; `Timeout` `504`. A bad name, timeout,
  JSON or client name is `400`, another content type `415`.
- **Deferred:** a `tanuki` CLI that prints traffic as JSON. Providing with
  methods and subscribing need a session and stay on the WebSocket.
- The MessagePack codec works without std, because the sans-io client core
  (also used on embedded) encodes and decodes frames. Server and clients use
  the same codec. It's self-contained and can be swapped later. It is our own
  codec on the `rmp` marker primitives (no `no_std` MessagePack crate met
  the requirements: nesting limit, trailing-byte detection), mapping
  `Value` to bytes and back: `encode(&Value) -> Vec<u8>` and
  `decode(&[u8]) -> Result<Value, DecodeError>`. Messages go through
  `Data` (`encode(&message.to_value())`). Decoding limits nesting to 128
  levels and checks collection lengths against the remaining input, since
  the server decodes untrusted frames.
- Frames a client sends are limited to `MAX_FRAME` (provisional: 16 MiB),
  defined in `tanuki-protocol`. The server configures its WebSocket with it
  and closes with 1009 (message too big) when exceeded. The client core's
  frame methods check it and return `TooLarge` without registering anything.
  In the async layer a call gets `CallError::TooLarge` (local), while a
  provider whose return value is too large sends `ProviderError::TooLarge`
  in its place (the caller gets `Remote(RemoteError::TooLarge)`);
  `provide_raw` / `watch_raw` return
  `RequestError::TooLarge`, and handle methods warn and drop.
  Server-to-client frames aren't limited by the client (snapshots aggregate
  many instances). Large content (files over the clipboard) would need
  chunking or a side channel later.
- Provisional ID syntax: `EntityId` is `[A-Za-z0-9_-]+` segments joined by
  `.` (`living-room.ceiling-lamp`, the user's preferred style, but case and
  `_` are allowed too). IDs that differ only in case or `-`/`_`
  (`EntityId::lookalike`) are probably meant to be one entity: the server
  logs a warning when an instance appears for a new entity that looks like
  an existing one. `InterfaceName` is
  `[a-z0-9_]+` segments joined by `.` (`tanuki.on_off`), `MethodName` one such
  segment (it is a Rust identifier). The dot is convention only for now.
  `ClientName` is any nonempty text (attribution only).

```rust
enum Handshake { Hello { client: ClientName } }   // first message only

enum ClientMessage {
    Provide     { request: RequestId, key: InstanceKey, properties: Value },
    Update      { request: RequestId, key: InstanceKey, properties: Value },
    Emit        { request: RequestId, key: InstanceKey, event: Value },
    SetOffline  { request: RequestId, key: InstanceKey },
    Remove      { request: RequestId, key: InstanceKey },
    Call        { request: RequestId, key: InstanceKey, method: MethodName, args: Value, timeout: Option<Duration> },
    Return      { call: CallId, result: Result<Value, ProviderError> },
    Subscribe   { request: RequestId, subscription: SubscriptionId, query: Query },
    Unsubscribe { request: RequestId, subscription: SubscriptionId },
}

enum ServerMessage {
    Welcome  { session: SessionId },
    Done     { request: RequestId, result: Result<(), OpError> },
    Reply    { request: RequestId, result: Result<Value, RemoteError> },
    Invoke   { call: CallId, key: InstanceKey, method: MethodName, args: Value },
    Revoked  { key: InstanceKey, by: ClientName },
    Snapshot { subscription: SubscriptionId, instances: Vec<InstanceEntry> },
    Change   { subscription: SubscriptionId, change: Change },
}
```

## Server structure

**Decided.**

- The server's state lives in a synchronous `Core` (registry, pending calls,
  subscriptions, sessions) with no async, sockets or clock inside. It takes
  the current time as an argument and returns effects instead of performing
  them:

  ```rust
  enum Effect {
      Send { to: SessionId, message: ServerMessage },
      ArmTimeout { call: CallId, after: Duration },
      Answer { ticket: Ticket, result: Result<Value, RemoteError> },  // to a sessionless caller
  }
  impl Core {
      fn connect(&mut self, client: ClientName) -> SessionId;
      fn handle(&mut self, now: Timestamp, session: SessionId, msg: ClientMessage, fx: &mut Vec<Effect>);
      fn push(&mut self, now: Timestamp, key: InstanceKey, client: ClientName, properties: Value, fx: &mut Vec<Effect>);
      fn call_sessionless(&mut self, call: SessionlessCall, fx: &mut Vec<Effect>);  // ticket, client, key, method, args, timeout
      fn disconnect(&mut self, now: Timestamp, session: SessionId, fx: &mut Vec<Effect>);
      fn call_timed_out(&mut self, call: CallId, fx: &mut Vec<Effect>);
  }
  ```
- One task owns the `Core`. Connection tasks forward everything into its
  single input channel (connect, message, disconnect; spawned timers send call
  timeouts) and receive messages through their own bounded outbox. HTTP
  requests send push, read and call inputs; the task picks a call's ticket
  and keeps its oneshot reply until the `Answer`. Inputs are
  handled one at a time, which gives ordering and gap-free snapshots. A full
  outbox disconnects that slow client. A timeout for a finished call is
  ignored.

### Runtime and connections

**Provisional values**, chosen for the first implementation; none of them is
a protocol decision.

- WebSocket path: `GET /ws`. Default listen address `127.0.0.1:5167`
  (`TANUKI_LISTEN`).
- Input channel capacity 1024; per-session outbox capacity 1024. A full
  outbox disconnects that client.
- Handshake timeout 10 s; server ping every 20 s; a peer sending no frame
  at all for 60 s is dropped.
- Close codes: 1008 (policy violation) for a missing, late or non-data
  handshake; 1007 (invalid payload) for an undecodable handshake or message;
  1001 (going away) when the server ends the connection (slow client,
  shutdown). Reason texts are truncated to 123 bytes.
- After the reader stops, the writer gets 5 s to send its Close frame
  before it is aborted. After a shutdown signal, connections get 5 s to wind
  down.

## Code layout

**Decided.**

```
tanuki-protocol/    IDs, Value, Data, InstanceKey, Query/Selector, messages, errors, codec
tanukid/            server library (core/: registry, calls, subscriptions; runtime; ws) + thin binary
tanuki/             client facade: re-exports tanuki-client (which carries the protocol and macros) and tanuki-interfaces
tanuki-client-core/ sans-io client state machine (no_std + alloc)
tanuki-client/      async layer, Tokio and browser WebSocket transports, provide/serve, proxies, watch; re-exports protocol and macros
tanuki-macros/      #[derive(Data)] and #[tanuki::interface], re-exported by tanuki
tanuki-interfaces/  the tanuki.* interfaces (battery, volume, cover), as tanuki::interfaces
tanuki-inspector/   egui inspector, native and web (see Inspector)
```

Generated code names everything through one crate called `tanuki` (protocol,
client and macro items alike). Users get that from the facade. Crates the
facade depends on can't use the facade (a cycle), so tanuki-client re-exports
the protocol and the macros at its root and such a crate writes
`extern crate tanuki_client as tanuki;` (tanuki-interfaces does). Client code
refers to everything as `tanuki::..`, including `tanuki::interfaces::battery`.

## Client library

**Decided.**

- Providing gives a cloneable handle per interface instance (`Provided<I>`)
  with `set(props)` (sends the entire properties struct), `emit(event)`,
  `set_offline()`, `set_online(props)`, `remove()` and `revoked()`.
  Field-level helpers such as `update(|p| ..)` or generated setters are not
  part of the first version.
- Handle methods are synchronous: they queue the message and return without
  waiting for the server's `Done`; an error `Done` is logged. This works from
  sync callbacks of hardware libraries. The client's outgoing channel is
  therefore unbounded; a stalled socket ends through the ping timeout.
  **Possible later improvement:** coalesce queued properties per instance,
  since only the latest whole struct matters.
- Handle methods return `()`. All clones of a handle share a local record of
  whether this client is still the provider (`Online | Offline | Revoked { by }
  | Removed | Disconnected`), updated by the client's own connection task
  (`Revoked`, disconnect) and by the handle's own methods. When the instance
  isn't online, a method logs a warning and drops the message, without a
  round trip. Loops that should stop watch `revoked()` / `client.closed()`.
  The record is best knowledge: the server stays the authority and answers a
  racing update with `NotProvider`, which is logged.
  **Idea (user), held off as long as possible:** method implementations
  returning something like `tanuki::Result<T, !>`, so infallible methods can
  still propagate tanuki errors such as a gone handle with `?`.
- `set_offline()` keeps the instance and its properties; `set_online(props)`
  brings it back by sending `Provide` for the same instance, keeping the
  implementation's dispatch route (a `tanuki-client-core` provide variant
  that keeps the table entry). While offline, `set` warns and drops.
- The implementation needs its handle, so `provide` takes a closure that
  receives the handle and builds the implementation. The closure runs before
  `Provide` is sent: the dispatch route holds the implementation from the
  start, so a call arriving right after `Done` always finds it. Handle
  methods called inside the closure queue behind the `Provide`. If providing
  fails (disconnect, or the frame limit, checked before anything is sent),
  the implementation is dropped (handle methods the closure called queue in
  a per-call hold and are released right behind the `Provide` frames, under
  the core's lock; if providing fails they are discarded). All `Provide`
  frames are built before any is sent and sent before any `Done` is awaited;
  if one fails, the interfaces that succeeded are removed again (logged). The
  same interface twice in one call is `RequestError::DuplicateInterface`,
  checked before the closure runs. The handles thus exist briefly before the
  server confirms; the alternative, filling an empty slot after `Done` and
  making early calls wait for it, was rejected as more machinery.
- One `provide` call can provide several interfaces on one entity, served by
  one implementation that implements each interface trait. The interfaces are
  inferred from the initial properties, one struct or a tuple of up to four;
  the closure receives the matching handle or tuple of handles. Each
  properties struct therefore belongs to exactly one interface (generated
  `Properties::Interface`). `provide` returns `Arc<M>` so the provider can
  also push changes that don't come from method calls.

  ```rust
  let lamp: Arc<HueLamp> = client
      .provide(&lamp_id,
               (on_off::Properties { on }, light::Properties { brightness, color }),
               |(on_off, light)| HueLamp { hue, id, on_off, light })
      .await?;
  let switch = client.provide(&id, on_off::Properties { on }, |on_off| Switch { on_off }).await?;
  ```

  A single struct next to tuples needs both impls in tanuki-protocol, the
  crate that owns `Properties` (only there may coherence rely on no tuple
  implementing it; impl restrictions don't change that). The protocol
  therefore holds the shape and the client supplies what each interface maps
  to:

  ```rust
  // tanuki-protocol (no_std)
  pub trait PerInterface<I: Interface> { type Item; fn item(&mut self, index: usize) -> Self::Item; }
  pub trait PropertiesSet<F>: Sized {          // P, (A, B), (A, B, C), (A, B, C, D)
      type Items;                              // F::Item, or a tuple of them
      fn interfaces() -> Vec<InterfaceName>;
      fn values(&self) -> Vec<Value>;
      fn items(family: &mut F) -> Self::Items;
  }
  // tanuki-client: `Handles<M>` maps I to Provided<I>; the Send bounds live here
  impl<I, M> PerInterface<I> for Handles<M>
  where I: Serve<M, dispatch(..): Send>, M: Send + Sync + 'static { type Item = Provided<I>; .. }
  ```
- Calls to a provider are handled concurrently.
- The client is layered, each layer built on the one below:
  1. a sans-io core: a synchronous state machine without sockets, tasks or
     timers (handshake state, ID allocation, matching answers to requests,
     protocol violations), driven by your own I/O, e.g. on embedded;
  2. `Client::new(name, transport) -> (Client, Connection<T>)`: the async
     layer over any message transport, independent of the runtime.
     `Connection<T>` is a future you poll or spawn, and its output is why the
     connection ended;
  3. behind a `tokio` feature: `connect(url, name)` with a WebSocket
     transport, and a variant that spawns the connection itself.

  ```rust
  let (client, connection) = tanuki_client::connect(url, name).await?;
  tokio::spawn(connection);   // Future<Output = Result<(), ConnectionError<WsError>>>
  let client = tanuki_client::connect_spawned(url, name).await?;  // logs the cause
  client.closed().await;      // () — any clone can learn *that* it ended
  ```

- The sans-io core owns the codec: `ClientCore<R>` wraps `MessageCore<R>`
  with the same methods, taking in and handing out frames (`Vec<u8>`).
  Request methods return `Result<Vec<u8>, FrameError>` and leave the state
  unchanged on failure; `receive(&frame)` fails with `Decode` or `Protocol`;
  `ret` never fails and replaces a result that can't be sent with
  `Err(TooLarge)`. The message-level API stays public underneath (also used
  by its tests). The hello stays its own type; the core encodes it.
- A transport therefore only moves byte frames: futures'
  `Stream<Item = Result<Vec<u8>, E>> + Sink<Vec<u8>, Error = E>`. The
  WebSocket transport maps binary frames to `Vec<u8>` (a text frame from the
  server is a transport error), and `Stream::next` is cancel-safe inside the
  connection's `select!`. The Tokio transport speaks `ws://` and `wss://`
  (rustls, `ring`, webpki roots). Behind a `web` feature, `connect_web(url,
  name)` does the same in a browser over `gloo-net`; the browser socket isn't
  `Send`, so a task on the browser's event loop owns it and the transport is
  the `Send` channel pair to that task. The socket opens in the background,
  so an unreachable server ends the connection rather than failing
  `connect_web`.
- `ConnectionError<E>` is generic over the transport error, but only
  `Connection<T>`'s output carries it. `Client` stores no cause, so no type
  parameter spreads into `Client`, proxies, handles or generated code.
  General rule: generics where they stay contained in one type, `dyn` or
  boxing where they would leak into others.
- Inside the async layer, the core sits in `Mutex<Option<ClientCore<..>>>`
  (`None` once disconnected) and is never locked across an `.await`.
  Requests are built under the lock and sent to the connection through a
  channel. The async layer is `no_std` + `alloc` (see the embedded
  requirement below), so nothing in it needs std or a runtime: channels come
  from `async-channel` (oneshots from `futures-channel`), latest-value cells
  (`closed()`, a handle's provider state) are a mutex plus an
  `event-listener` event, and the lock is std's mutex with the `std`
  feature, a critical section (the `critical-section` crate) without it. The
  lock is only reached through a closure, so no guard can be held across an
  `.await`.

  `provide` keeps an `Arc` of the implementation to serve incoming calls and
  returns another to the caller, who is free to use the handles in it for
  other things.
- The sans-io core (`tanuki-client-core`, `no_std` + `alloc`) owns the
  routing. The caller hands in a route value with each request and gets it
  back with the answer; the route types are chosen by the layer above, so
  there is one table instead of two that must stay in sync:

  ```rust
  pub trait Routes {
      type Request;        // async layer: oneshot::Sender<Answer>; embedded: its own enum
      type Subscription;   // async layer: mpsc::Sender<Update>
      type Provided;       // async layer: (Arc<dyn Dispatch>, RevokeSignal)
  }

  impl<R: Routes> MessageCore<R> {
      pub fn new(client: ClientName) -> (Self, Handshake);
      pub fn call(&mut self, key, method, args, timeout, route: R::Request) -> ClientMessage;
      pub fn provide(&mut self, key, properties, route: R::Request, provided: R::Provided) -> ClientMessage;
      pub fn subscribe(&mut self, query, route: R::Request, subscription: R::Subscription) -> ClientMessage;
      // update / emit / set_offline / set_online / remove / unsubscribe likewise
      pub fn ret(&mut self, call: CallId, result: Result<Value, ProviderError>) -> ClientMessage;
      pub fn receive(&mut self, message: ServerMessage) -> Result<Event<'_, R>, ProtocolError>;
  }

  pub enum Event<'a, R: Routes> {
      Done     { route: R::Request, result: Result<(), OpError> },
      Reply    { route: R::Request, result: Result<Value, RemoteError> },
      Invoke   { provided: &'a R::Provided, call: CallId, method: MethodName, args: Value },
      Revoked  { provided: R::Provided, by: ClientName },
      Snapshot { subscription: &'a R::Subscription, instances: Vec<InstanceEntry> },
      Change   { subscription: &'a R::Subscription, change: Change },
  }
  ```

  A provided instance enters the table when its `Done` succeeds and leaves it
  on a successful `remove` or on `Revoked`. A subscription enters when
  `Subscribe` is sent and leaves on an error `Done` or on the `Done` that
  answers `Unsubscribe`, so changes the server sent just before handling the
  unsubscribe still find their route. On disconnect the core hands back the
  pending request routes so they can be failed with `Disconnected`.
- No automatic reconnect in the first version: when the connection drops,
  pending requests fail with `CallError::Disconnected`, handles return errors
  and the client reports that it closed. Reconnecting (re-providing with the last
  sent properties, re-subscribing) can be added later; routing state lives in
  the shared client state, not in the connection task, to keep that possible.
- Calling goes through a generated proxy: a typed address that holds no
  state and needs no round trip.

  ```rust
  let lamp = client.proxy::<on_off::Interface>(&lamp_id);
  lamp.set(true).await?;                       // Result<(), CallError>
  ```
- Watching comes in two layers, the second built on the first, plus an
  untyped `watch_raw(query)` for inspector-style tools:
  - a typed stream of changes, for anything where every change matters
    (transitions, events, history). The watch keeps the current set
    internally, so each change also carries the previous instance:

    ```rust
    pub enum Update<I: Interface> {
        Snapshot(Instances<I::Properties>),
        Changed { entity: EntityId, old: Option<Arc<Instance<I::Properties>>>, new: Arc<Instance<I::Properties>> },
        Removed { entity: EntityId, old: Arc<Instance<I::Properties>> },
        Event   { entity: EntityId, event: I::Event },
    }

    let mut motion = client.watch::<motion::Interface>(Selector::Equals(hallway)).await?;
    while let Some(update) = motion.next().await {
        if let Update::Changed { old, new, .. } = update
            && !old.is_some_and(|old| old.properties.detected)
            && new.properties.detected
        {
            light.set(true).await?;
        }
    }
    ```

    In the implementation `Update<D: Decode>` is generic over the decoding
    marker, which is an `Interface` for the typed watch (`Update<I>`,
    `Watch<I>`, `States<I>`) or `Raw` (`RawUpdate`, `RawWatch`), and the
    entity field is called `key` in both.

    `old` is `None` when an instance appears. `Changed` also fires when
    only the provider changes (e.g. going offline).
  - `.states()` on it: a stream of full states, latest only, for anything
    where only the current set matters (dashboards, combining queries with
    stream combinators such as `combine_latest`). A slow consumer skips
    intermediate states. Events aren't state and only appear in the change
    stream.

    ```rust
    let mut lamps = client.watch::<on_off::Interface>(Selector::Any).await?.states();
    while let Some(lamps) = lamps.next().await {   // Instances<on_off::Properties>
        render(&lamps);
    }
    ```
- `Instance<P = Value>` is one type in tanuki-protocol (properties,
  `updated_at`, provider): untyped on the wire and in the server, typed in
  watches.
- `Instances<P>` is our own type, so its storage stays an implementation
  detail: an `Arc<BTreeMap<EntityId, Arc<Instance<P>>>>`, copied on write
  (`Arc::make_mut`). Cloning is O(1); a change copies the map's entries (not
  the instances) only while a consumer still holds an older state, which is
  cheap at the scale of a home. Unchanged properties are never cloned. (It
  was an `imbl::OrdMap`, a persistent map, which needs std.)

  ```rust
  impl<P> Instances<P> {
      pub fn get(&self, entity: &EntityId) -> Option<&Arc<Instance<P>>>;
      pub fn iter(&self) -> impl Iterator<Item = (&EntityId, &Arc<Instance<P>>)>;
      pub fn len(&self) -> usize;
  }
  ```
- Each watch has a bounded channel (provisional: 1024 updates). The
  connection never waits on a consumer: a watch whose channel is full ends
  with a `Lagged` error and is unsubscribed; everything else continues.
  Dropping a watch unsubscribes it.
- Watch items (changes and states alike) are `Result<_, WatchEnded>` with
  `WatchEnded { Lagged, Disconnected }`; the error is the last item, then the
  stream ends, so an automation can't silently stop reacting:

  ```rust
  while let Some(update) = motion.next().await {
      match update? { Update::Changed { old, new, .. } => .., _ => {} }
  }
  ```
- **Idea for later:** a type-level distinction between one entity and many.
  The argument's type picks a shape (`&EntityId` → one, `Selector` → many)
  that fixes the key and state types (`Option<Arc<Instance<P>>>` vs
  `Instances<P>`), via a `Shape` trait with a GAT. Or simpler: a
  `.single()` method on `Instances`.
- The typed API sits on a public untyped layer speaking `InstanceKey` and
  `Value`, for inspector tools, the future CLI and bridges whose interfaces
  are only known at runtime:

  ```rust
  impl Client {
      pub async fn call_raw(&self, key: InstanceKey, method: MethodName, args: Value,
                            timeout: Option<Duration>) -> Result<Value, CallError>;
      pub async fn watch_raw(&self, query: Query) -> Result<RawWatch, RequestError>;
      pub async fn provide_raw(&self, key: InstanceKey, properties: Value,
                               dispatch: Arc<dyn Dispatch>) -> Result<RawProvided, RequestError>;
  }
  pub struct Provided<I> { raw: RawProvided, .. }   // set(I::Properties) = raw.set(to_value(..))
  ```

  `RawWatch` and `Watch<I>` share one implementation that differs only in
  decoding. A raw query can span interfaces, so `Instances<P, K = EntityId>`
  has a key parameter and `RawWatch` yields `Instances<Value, InstanceKey>`.
  Watching and providing can only fail by disconnecting (providing always
  takes over; the client allocates subscription IDs) or by exceeding the
  frame limit, hence `RequestError { Disconnected, TooLarge, DuplicateInterface(InterfaceName),
  Rejected(OpError) }` (the duplicate only for the typed `provide`);
  `Rejected` covers an error answer the server isn't expected to give and is
  logged as an error.
- Properties or events that don't decode into the watcher's Rust type are
  logged and dropped: such an instance is treated as absent. The server is
  expected to check shapes eventually, which makes this rare.
  **Idea (user):** a global logging system for this kind of issue (bad data,
  misbehaving providers), visible beyond the client's own log.
- **Requirement:** the client is usable on embedded devices such as an
  ESP32. The whole client stack (`tanuki-protocol`, `tanuki-client-core`,
  `tanuki-client`, `tanuki-interfaces` and the `tanuki` facade) is `no_std` +
  `alloc` without the `std` feature, with the `critical-section` feature
  for its locks instead (std's otherwise); building with neither is a
  compile error. So `#[tanuki::interface]` and the typed client (proxies,
  `provide`, watches) work there unchanged. `provide` still asks for `Send`
  dispatch futures and a `Send + Sync` implementation (embassy-sync
  primitives with a critical-section mutex are).
- Embassy transport (feature `embassy`), like the browser's: a future owns
  the TCP socket and the WebSocket, and the transport the client sees is the
  channel pair to it.

  ```rust
  pub struct EmbassyConfig { pub seed: u64, pub rx_buffer: usize, pub tx_buffer: usize,
                             pub max_message: usize }   // EmbassyConfig::new(seed): 4 KiB, 4 KiB, 16 KiB
  pub async fn connect_embassy(stack: Stack<'static>, url: &str, name: ClientName,
      config: EmbassyConfig) -> Result<(Client, EmbassyConnection), EmbassyConnectError>;
  pub struct EmbassyConnection { .. }   // Future<Output = Result<(), ConnectionError<SocketError>>>
  ```

  `connect_embassy` resolves the host, connects and does the handshake
  before returning; `EmbassyConnection` runs the socket and the client's
  `Connection` together and is `'static`, so it can be an Embassy task's
  argument. Only `ws://` (no TLS). The TCP buffers are allocated for the
  connection's lifetime. The WebSocket is `edge-ws` framing plus
  `edge-http`'s key helpers over embassy-net's TCP halves: a reader and a
  writer side by side, since a frame read can't be cancelled halfway. Pings
  are answered; fragmented messages are reassembled up to `max_message`;
  nothing received for 60 s (the server pings every 20 s) ends the socket
  as `Silent`. The seed feeds a small PRNG for the key and the frame masks
  (masks only matter to proxies). The feature pins embassy-net 0.9, and
  tanuki's logs go through `log`. Reconnecting is the application's loop,
  as everywhere (see below).

## Errors

**Decided.**

- Provider-side method implementations may be infallible ("this method can't
  error").
- Every method call returns a result to the caller, because calls can always
  fail for reasons outside the method (connection lost, provider offline, ...).
- Results are nested rather than merged: an infallible method returns
  `Result<T, CallError>` to the caller, a method declaring a domain error `E`
  returns `Result<Result<T, E>, CallError>`.
- Call errors are split by origin, like `RequestError` for operations. What
  a provider may return, what the server answers, and what a call returns
  are three types, so nothing local travels and a provider can't claim the
  server's errors (`Timeout`, `ProviderGone`):

  ```rust
  // tanuki-protocol
  pub enum ProviderError { UnknownMethod, InvalidArguments(String), TooLarge }  // in Return
  pub enum RemoteError {                                                       // in Reply
      NotProvided, ProviderOffline { since: Timestamp }, ProviderPushed, ProviderGone, Timeout,  // server
      UnknownMethod, InvalidArguments(String), TooLarge,                         // provider
  }
  impl From<ProviderError> for RemoteError { .. }    // the server maps Return into Reply

  // tanuki-client: what a call returns
  pub enum CallError {
      Disconnected,
      TooLarge,                   // our request exceeds MAX_FRAME
      InvalidReply(DataError),    // the typed layer can't decode the reply
      Remote(RemoteError),
  }
  ```

  This replaced one `CallError` shared by wire and client (with
  `#[serde(skip)] Disconnected`): `Data` can't skip a variant, and the
  typed layer added a second local-only case. `InvalidArguments` keeps a
  `String` for now; a structured `DataError` would need `DataError: Data`.
  **Deferred:** provider methods forwarding a failed nested call as a remote
  error (an `Upstream(..)` variant of `ProviderError`); for now that goes in
  the method's domain error.
- `Disconnected` carries no cause: the cause is the connection's
  `ConnectionError<T::Error>`, whose generic would leak into every proxy
  signature. The
  cause comes out exactly once, from whatever drives the connection: your own
  loop with the sans-io core, or the `Connection` future's output (logged by
  the spawned variant).

## Standard interfaces

**Decided** (shapes grow as they are used). The `tanuki.*` interfaces live in
`tanuki-interfaces`, one module each.

```rust
#[tanuki::interface("tanuki.battery")]
pub mod battery {
    pub struct Properties {
        pub level: u8,                // percent, 0..=100
        pub charging: Option<bool>,   // None when the reporter can't tell
    }
}
```

A phone's cron job pushes it with `curl` (`{"level": 80}`, `charging` left
out); a laptop provides it from a long-running process; a widget watches
`Selector::Any`.

```rust
#[tanuki::interface("tanuki.volume")]
pub mod volume {
    pub struct Properties {
        pub level: u8,     // percent, 0..=100; 100 is the device's nominal maximum
        pub muted: bool,   // muting keeps `level`; a device without mute reports false
    }
    pub trait Methods {
        async fn set_level(&self, level: u8);
        async fn set_muted(&self, muted: bool);
    }
}
```

An entity's main output volume (a TV's; a computer's selected output). One
instance per entity means one volume per entity: other volumes are other
entities (e.g. Bluetooth headphones) or a separate interface. provider-dlna
provides it for a UPnP renderer. Requests a provider can't honour (above
100, mute without mute, an unreachable device) are logged and ignored, per
the no-partial-implementations rule; the properties keep reporting the truth.
Relative steps (`volume up`) are a client-library convenience. A device that
can only step (IR, HDMI-CEC keys) doesn't know its level and doesn't fit.

**Open:** whether actuator methods should return a shared domain error (e.g.
`DeviceError { Unreachable, Rejected }`) so callers can tell a failed request
from one in flight; `tanuki.volume` is infallible for now. Also open: a
shared `Percent` type for `level` fields, per-application volumes and output
selection (ideas so far: `tanuki.audio_output` with a map of outputs and the
selected one; a stream collection rather than entities, since streams are
ephemeral and instances don't expire).

```rust
#[tanuki::interface("tanuki.cover")]
pub mod cover {
    pub struct Properties {
        pub target: u8,             // percent closed (0 open, 100 closed) it heads for or rests at
        pub position: Option<u8>,   // percent closed where it is, reported or estimated; None: unknown
    }
    pub trait Methods {
        async fn set_target(&self, closed: u8);
    }
}
```

Something that covers an opening and moves between open and closed: blinds,
curtains, shutters, garage doors. Percent *closed*, which reads naturally for
all of them (Home Assistant counts the other way). `position` is optional
because not every provider knows where the cover is (a one-way remote without
travel times, a garage door without a sensor); one that estimates it says so
in its own documentation. Moving is `position != target`. provider-iohome
provides it for io-homecontrol blinds driven as a one-way remote, estimating
`position` from travel times. Unhonourable targets (above 100, a position a
two-state garage door can't do) are logged and ignored. A device that can
only toggle without knowing its state doesn't fit.

**Open:** `stop()`, left out of the first version: a one-way remote's stop is
also "go to favourite position" on a resting blind, so a provider can only
send it safely while it believes the cover is moving. Tilt (venetian slats)
would be a separate interface.

## Entity metadata

**Proposal (user).** Metadata works similarly to interfaces: metadata sets are
defined as types and applied to entities. A set is a struct; a derive macro
generates a matching selector struct with a `Selector<T>` field for each `T`
field, where `Selector<T>` is an enum like `Ignore`, `Equals(T)`,
`GreaterThan(T)`, ... Rooms/areas are an example of such a set.

**Open:** who may write metadata, how sets are registered, how selectors
combine with entity IDs and implemented interfaces in subscriptions and calls.

## Inspector

**Requirement (user); version 1 built, the rest later.** A d-spy-like
inspector in egui (`tanuki-inspector/`), native and in the browser (trunk,
published to GitHub Pages). Everything comes from one `watch_raw(Query::ALL)`
read as `.states()`.

Version 1 is read-only. Three columns: **entities** (flat, sorted, with a
substring filter), the selected entity's **interfaces** (each with a provider
dot: online green, offline grey, pushed blue) and a **details pane** for the
selected instance: `interface on entity`, the provider, `updated_at`
(absolute and relative) and a **properties** section showing the `Value` as
a collapsible tree. The top bar shows the connection state and URL. There is
no automatic reconnect (see the client library), so a lost connection or ended
watch shows `disconnected: <reason>` and a **Reconnect** button that starts a
fresh link. Selections are kept by name, so they survive updates; an instance
that disappears shows as gone. The browser build connects to
`wss://tanuki.fbk.red/ws`; natively the URL is the first argument or
`TANUKI_URL`, defaulting to the same.

Structure: `model.rs` (what the UI shows: connection state, instances,
selection; no egui or sockets), `link.rs` (connecting and writing the shared
model; the only writer) and `ui.rs` (reads the model each frame).

**Later:** the details pane also gets events (a live log) and methods (listing
them and rendering types and argument forms needs interface descriptions),
then editing; plus a reverse view (all interfaces, then the entities
implementing the selected one).

## Scope of the first version

Not included: pending intents, partial implementations, interface
descriptions/enforcement, conflict resolution between providers, entity
ID remapping, authentication. Keep it small and structurally simple.
