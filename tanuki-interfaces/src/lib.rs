//! The `tanuki.*` standard interfaces, one module each, defined inline because
//! the interface macro takes the module as written. Their shapes grow as they
//! are used.

/// `tanuki.battery`: a battery's charge level. A phone's cron job can push it
/// over HTTP; a laptop provides it from a long-running process.
#[tanuki::interface("tanuki.battery")]
pub mod battery {
    pub struct Properties {
        /// Percent, 0..=100.
        pub level: u8,
        /// `None` when the reporter can't tell.
        pub charging: Option<bool>,
    }
}
