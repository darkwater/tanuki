//! Tanuki for client applications: one crate re-exporting the protocol types
//! ([`tanuki_protocol`]), the async client ([`tanuki_client`]) and the macros
//! (`#[interface]`, `#[derive(Data)]`). The code the macros generate refers to
//! it as `::tanuki`.

pub use tanuki_client::*;
pub use tanuki_macros::interface;
pub use tanuki_protocol::*;
