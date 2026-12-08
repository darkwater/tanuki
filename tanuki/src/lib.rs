//! Tanuki for client applications: one crate re-exporting the async client,
//! the protocol types and the macros (`#[interface]`, `#[derive(Data)]`), all
//! through [`tanuki_client`], plus the standard `tanuki.*` interfaces as
//! [`interfaces`]. The code the macros generate refers to it as `::tanuki`.

pub use tanuki_client::*;
pub use tanuki_interfaces as interfaces;
