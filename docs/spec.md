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
  `living_room.ceiling_lamp`. It usually represents a physical device (a lamp,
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
  An interface is declared as a trait; a provider implements that trait and
  updates its properties through a handle it holds:

  ```rust
  #[tanuki::interface(name = "tanuki.on_off", properties = OnOffProperties, events = !)]
  pub trait OnOff {
      async fn set(&self, on: bool);
  }

  impl OnOff for HueLamp {
      async fn set(&self, on: bool) {
          self.hue.set_on(self.id, on).await;
          self.on_off.update(|p| p.on = on);
      }
  }
  ```
- There is no atomicity across interfaces. `tanuki.light.set()` may also turn
  the lamp on although on/off belongs to `tanuki.on_off`; the provider updates
  `light` before `on_off` and brief inconsistency is accepted.
- For the first version the server brokers arbitrary values: properties,
  events, call arguments and replies are opaque data to it. Interface shape is
  expressed in the Rust types on the client side.
- **Deferred:** server-side interface descriptions and enforcement. The
  intention is still that the server eventually knows and enforces
  definitions, since D-Bus's looseness is a known weakness. A sketch from the
  design discussion: a small structural `Type` model (bool, int ranges, float,
  string, bytes, option, list, map, struct, enum), produced together with the
  serde impls by one attribute macro so description and serialization cannot
  disagree, and exact-equality comparison of definitions.
- Breaking changes to an interface mean a new interface name.

## Providers and ownership

**Decided.**

- One provider per (entity, interface). Providing an interface instance that
  another client currently provides is an error.
- Properties are retained when the provider disconnects.
- No pending intents: there is no retained "desired" member kind (the
  `mqtt-like` 2×2 instant/retained × input/output matrix is dropped).
- No partial implementations in the system design: no `NotImplemented` error
  or optional methods. A provider that can't honour a request (e.g. wake-on-LAN
  asked to turn a PC off) ignores and logs it; its properties keep reporting
  the truth. Convenience operations such as `toggle` belong in client
  libraries, built on properties and basic methods, not in interfaces.

**Open:** how an offline instance is shown to consumers; whether a different
client may take over an offline instance; what survives a server restart.

## Errors

**Decided.**

- Provider-side method implementations may be infallible ("this method can't
  error").
- Every method call returns a result to the caller, because calls can always
  fail for reasons outside the method (connection lost, provider offline, ...).
- Results are nested rather than merged: an infallible method returns
  `Result<T, CallError>` to the caller, a method declaring a domain error `E`
  returns `Result<Result<T, E>, CallError>`.

## Entity metadata

**Proposal (user).** Metadata works similarly to interfaces: metadata sets are
defined as types and applied to entities. A set is a struct; a derive macro
generates a matching selector struct with a `Selector<T>` field for each `T`
field, where `Selector<T>` is an enum like `Ignore`, `Equals(T)`,
`GreaterThan(T)`, ... Rooms/areas are an example of such a set.

**Open:** who may write metadata, how sets are registered, how selectors
combine with entity IDs and implemented interfaces in subscriptions and calls.

## Scope of the first version

Not included: pending intents, partial implementations, interface
descriptions/enforcement, conflict resolution between providers, entity
ID remapping, authentication. Keep it small and structurally simple.
