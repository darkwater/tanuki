//! The `tanuki.*` standard interfaces, one module each, defined inline because
//! the interface macro takes the module as written. Their shapes grow as they
//! are used. Reached as `tanuki::interfaces` through the facade.

#![no_std]

// The generated code names `::tanuki`; the facade can't be it here, because
// the facade re-exports this crate.
extern crate tanuki_client as tanuki;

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

/// `tanuki.volume`: an entity's main output volume and mute, e.g. a TV's. On a
/// computer it is the selected output's (what the volume keys change). Other
/// volumes, such as per-application ones, aren't part of it.
#[tanuki::interface("tanuki.volume")]
pub mod volume {
    /// As the device last reported. The methods change these only once the
    /// device reports the result.
    pub struct Properties {
        /// Percent, 0..=100; 100 is the device's nominal maximum.
        pub level: u8,
        /// Muting keeps `level`. A device without mute reports `false`.
        pub muted: bool,
    }

    /// Requests the provider can't honour (a level above 100, mute on a
    /// device without it, an unreachable device) are logged and ignored; the
    /// properties keep reporting the truth.
    pub trait Methods {
        async fn set_level(&self, level: u8);
        async fn set_muted(&self, muted: bool);
    }
}
