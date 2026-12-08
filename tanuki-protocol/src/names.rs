//! Validated names: entity IDs, interface and method names, client names.

use alloc::string::String;
use core::{fmt, str::FromStr};

use crate::{Data, DataError, DataErrorKind, MapKey, Type, Value};

/// Why a string is not a valid name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("name is empty")]
    Empty,
    #[error("name contains an empty segment (leading, trailing or double `.`)")]
    EmptySegment,
    /// Entity IDs use letters, digits, `-` and `_`; interface and method
    /// names lowercase letters, digits and `_` (method names are Rust
    /// identifiers). Segments are joined by `.`.
    #[error("invalid character {0:?}")]
    InvalidCharacter(char),
}

/// A nonempty segment of characters that `allowed` accepts.
fn validate_segment(segment: &str, allowed: fn(char) -> bool) -> Result<(), NameError> {
    if segment.is_empty() {
        return Err(NameError::EmptySegment);
    }
    match segment.chars().find(|&c| !allowed(c)) {
        Some(c) => Err(NameError::InvalidCharacter(c)),
        None => Ok(()),
    }
}

fn validate_dotted(name: &str, allowed: fn(char) -> bool) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    name.split('.')
        .try_for_each(|segment| validate_segment(segment, allowed))
}

/// `[A-Za-z0-9_-]`
fn entity_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// `[a-z0-9_]`
fn identifier_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
}

/// `[A-Za-z0-9_-]+` segments joined by `.`: `living-room.ceiling-lamp`,
/// `Office.Desk_Lamp`.
fn validate_entity(name: &str) -> Result<(), NameError> {
    validate_dotted(name, entity_char)
}

/// `[a-z0-9_]+` segments joined by `.`: `tanuki.on_off`.
fn validate_interface(name: &str) -> Result<(), NameError> {
    validate_dotted(name, identifier_char)
}

/// A single `[a-z0-9_]+` segment: `set_color`.
fn validate_method(name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if let Some(c) = name.chars().find(|&c| c == '.') {
        return Err(NameError::InvalidCharacter(c));
    }
    validate_segment(name, identifier_char)
}

/// Any nonempty text.
fn validate_nonempty(name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        Err(NameError::Empty)
    } else {
        Ok(())
    }
}

macro_rules! name_type {
    ($(#[$meta:meta])* $name:ident, $validate:path) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = NameError;

            fn try_from(name: String) -> Result<Self, NameError> {
                $validate(&name)?;
                Ok(Self(name))
            }
        }

        impl FromStr for $name {
            type Err = NameError;

            fn from_str(name: &str) -> Result<Self, NameError> {
                $validate(name)?;
                Ok(Self(name.into()))
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> String {
                name.0
            }
        }

        impl Data for $name {
            fn to_value(&self) -> Value {
                Value::String(self.0.clone())
            }

            fn from_value(value: Value) -> Result<Self, DataError> {
                Self::try_from(String::from_value(value)?)
                    .map_err(|e| DataError::new(DataErrorKind::Name(e)))
            }

            fn describe() -> Type {
                Type::String
            }
        }

        impl MapKey for $name {
            fn to_key(&self) -> String {
                self.0.clone()
            }

            fn from_key(key: String) -> Result<Self, DataError> {
                Self::from_value(Value::String(key))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name_type!(
    /// User-supplied entity ID such as `living-room.ceiling-lamp`. The dot is
    /// a naming convention only.
    EntityId,
    validate_entity
);
name_type!(
    /// Interface name such as `tanuki.on_off`.
    InterfaceName,
    validate_interface
);
name_type!(
    /// Method name within an interface, such as `set`.
    MethodName,
    validate_method
);
name_type!(
    /// Self-chosen client name such as `hue bridge`. Attribution only; not
    /// authentication.
    ClientName,
    validate_nonempty
);

impl EntityId {
    /// The ID with case and `-`/`_` folded away: two different IDs with the
    /// same lookalike (`Living-Room` and `living_room`) are probably meant to
    /// be one entity, which the server warns about.
    #[must_use]
    pub fn lookalike(&self) -> String {
        self.0
            .chars()
            .map(|c| {
                if c == '-' {
                    '_'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect()
    }
}

impl InterfaceName {
    /// For `#[interface]`, which validates the name at compile time.
    #[doc(hidden)]
    #[must_use]
    pub fn from_static(name: &'static str) -> Self {
        debug_assert!(
            validate_interface(name).is_ok(),
            "invalid interface name {name:?}"
        );
        Self(name.into())
    }
}

impl MethodName {
    /// For `#[interface]`, which validates the name at compile time.
    #[doc(hidden)]
    #[must_use]
    pub fn from_static(name: &'static str) -> Self {
        debug_assert!(
            validate_method(name).is_ok(),
            "invalid method name {name:?}"
        );
        Self(name.into())
    }
}

/// Identifies one interface instance: an interface on an entity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Data)]
pub struct InstanceKey {
    pub entity: EntityId,
    pub interface: InterfaceName,
}

impl fmt::Display for InstanceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.entity, self.interface)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn dotted_names_accept_lowercase_segments() {
        assert!("living-room.ceiling-lamp".parse::<EntityId>().is_ok());
        assert!("lamp2".parse::<EntityId>().is_ok());
        assert!("tanuki.on_off".parse::<InterfaceName>().is_ok());
    }

    #[test]
    fn dotted_names_reject_empty_segments_and_other_characters() {
        assert_eq!("".parse::<EntityId>(), Err(NameError::Empty));
        assert_eq!(".lamp".parse::<EntityId>(), Err(NameError::EmptySegment));
        assert_eq!("lamp.".parse::<EntityId>(), Err(NameError::EmptySegment));
        assert_eq!("a..b".parse::<EntityId>(), Err(NameError::EmptySegment));
        assert_eq!(
            "living room".parse::<EntityId>(),
            Err(NameError::InvalidCharacter(' '))
        );
    }

    #[test]
    fn entity_ids_allow_case_dashes_and_underscores_unlike_interface_names() {
        for id in ["living-room", "living_room", "Living-Room.Desk_Lamp"] {
            assert!(id.parse::<EntityId>().is_ok(), "{id}");
        }
        assert_eq!(
            "Tanuki.on_off".parse::<InterfaceName>(),
            Err(NameError::InvalidCharacter('T'))
        );
        assert_eq!(
            "tanuki.on-off".parse::<InterfaceName>(),
            Err(NameError::InvalidCharacter('-'))
        );
        assert_eq!(
            "set-color".parse::<MethodName>(),
            Err(NameError::InvalidCharacter('-'))
        );
    }

    #[test]
    fn lookalikes_fold_case_and_dashes() {
        let lookalike = |id: &str| id.parse::<EntityId>().unwrap().lookalike();
        assert_eq!(lookalike("Living-Room.Desk_Lamp"), "living_room.desk_lamp");
        assert_eq!(lookalike("living_room.desk-lamp"), "living_room.desk_lamp");
        assert_ne!(lookalike("living-room"), lookalike("livingroom"));
    }

    #[test]
    fn method_names_are_one_segment() {
        assert!("set_color".parse::<MethodName>().is_ok());
        assert_eq!(
            "a.b".parse::<MethodName>(),
            Err(NameError::InvalidCharacter('.'))
        );
    }

    #[test]
    fn client_names_are_any_nonempty_text() {
        assert!("Hue bridge (attic)".parse::<ClientName>().is_ok());
        assert_eq!("".parse::<ClientName>(), Err(NameError::Empty));
    }

    #[test]
    fn decoding_validates() {
        let error = EntityId::from_value(crate::Value::from("bad id")).unwrap_err();
        assert!(error.to_string().contains("invalid character"), "{error}");
    }
}
