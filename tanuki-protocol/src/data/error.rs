//! Why a [`Value`](crate::Value) did not decode into a type.

use alloc::{string::String, vec::Vec};
use core::fmt;

use crate::{NameError, Value, ValueKind};

/// One step from the root of a value to the part that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathSegment {
    /// A struct field, or the entry of a map keyed like a field.
    Field(String),
    /// A list index.
    Index(usize),
    /// A map key.
    Key(String),
    /// The variant an enum payload belongs to.
    Variant(String),
}

impl fmt::Display for PathSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) | Self::Variant(name) => write!(f, ".{name}"),
            Self::Index(index) => write!(f, "[{index}]"),
            Self::Key(key) => write!(f, "[{key:?}]"),
        }
    }
}

/// What a decoder wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    Kind(ValueKind),
    /// A string (unit variant) or a map with one entry (any other variant).
    Enum,
}

impl From<ValueKind> for Expected {
    fn from(kind: ValueKind) -> Self {
        Self::Kind(kind)
    }
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kind(kind) => kind.fmt(f),
            Self::Enum => f.write_str("string or single-entry map"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum DataErrorKind {
    #[error("expected {expected}, found {found}")]
    Expected {
        expected: Expected,
        found: ValueKind,
    },
    #[error("{found} is out of range for {ty}")]
    OutOfRange { found: i64, ty: &'static str },
    #[error("negative durations are not supported here")]
    Negative,
    #[error("unknown variant {0:?}")]
    UnknownVariant(String),
    #[error("missing field `{0}`")]
    MissingField(String),
    #[error("an enum map needs exactly one entry, found {len}")]
    NotSingleEntry { len: usize },
    #[error("invalid name: {0}")]
    Name(#[from] NameError),
    /// Decoding `!`: there is no value to decode into.
    #[error("a value of the never type cannot exist")]
    Never,
}

/// A decoding failure, with the path to the part of the value that failed
/// (outermost segment first). Displays like `.color.r: expected int, found
/// string`.
#[derive(Clone, Debug, PartialEq)]
pub struct DataError {
    pub path: Vec<PathSegment>,
    pub kind: DataErrorKind,
}

impl DataError {
    #[must_use]
    pub fn new(kind: DataErrorKind) -> Self {
        Self {
            path: Vec::new(),
            kind,
        }
    }

    /// `value` is of the wrong kind.
    #[must_use]
    pub fn expected(expected: impl Into<Expected>, value: &Value) -> Self {
        Self::new(DataErrorKind::Expected {
            expected: expected.into(),
            found: value.kind(),
        })
    }

    /// Prepends a segment: callers add theirs as the error travels outwards.
    /// Errors are rare, so this is cheap where it matters (the success path).
    #[must_use]
    pub fn at(mut self, segment: PathSegment) -> Self {
        self.path.insert(0, segment);
        self
    }
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.path.is_empty() {
            for segment in &self.path {
                segment.fmt(f)?;
            }
            f.write_str(": ")?;
        }
        self.kind.fmt(f)
    }
}

impl core::error::Error for DataError {
    /// The kind's own source; the kind itself is already in the message.
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        core::error::Error::source(&self.kind)
    }
}
