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

/// `tanuki.cover`: something that covers an opening and moves between open and
/// closed, such as a blind, curtain, shutter or garage door.
#[tanuki::interface("tanuki.cover")]
pub mod cover {
    pub struct Properties {
        /// Percent closed (0 open, 100 closed) it is heading for, or rests at.
        pub target: u8,
        /// Percent closed where it is: reported by the device, or estimated by
        /// the provider (e.g. from travel times). `None` when the provider
        /// can't tell.
        pub position: Option<u8>,
    }

    /// Requests the provider can't honour (above 100, a position the device
    /// can't do, an unreachable device) are logged and ignored; the properties
    /// keep reporting the truth.
    pub trait Methods {
        async fn set_target(&self, closed: u8);
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::{collections::BTreeMap, string::String};

    use tanuki::{Data, Interface, Value};

    use super::cover;

    fn map(entries: [(&str, Value); 2]) -> Value {
        Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (String::from(key), value))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    #[test]
    fn cover_properties_are_target_and_an_optional_position() {
        assert_eq!(cover::Interface::NAME, "tanuki.cover");
        let moving = cover::Properties {
            target: 100,
            position: Some(40),
        };
        assert_eq!(
            moving.to_value(),
            map([("target", Value::Int(100)), ("position", Value::Int(40))])
        );
        // A provider that can't tell where the cover is, e.g. pushing with curl.
        let unknown = cover::Properties::from_value(Value::Map(BTreeMap::from([(
            String::from("target"),
            Value::Int(0),
        )])))
        .unwrap();
        assert_eq!(
            unknown,
            cover::Properties {
                target: 0,
                position: None,
            }
        );
    }
}
