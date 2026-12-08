//! MessagePack bytes to `Value`.
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::str::Utf8Error;

use jiff::{SignedDuration, Timestamp};
use rmp::Marker;

use super::encoder::{EXT_DURATION, EXT_TIMESTAMP};
use crate::Value;

/// Arrays and maps may nest this deep. Decoding recurses, so this bounds the
/// stack use of untrusted input.
const MAX_DEPTH: u8 = 128;

const NANOS_PER_SEC: u32 = 1_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("input ended inside a value")]
    UnexpectedEnd,
    #[error("reserved marker 0xc1")]
    ReservedMarker,
    #[error("unsupported extension type {0}")]
    UnsupportedExtension(i8),
    #[error("integer above the signed 64-bit range")]
    IntegerOverflow,
    #[error("string is not valid UTF-8")]
    InvalidUtf8(#[from] Utf8Error),
    #[error("map key is not a string")]
    NonStringKey,
    #[error("duplicate map key {0:?}")]
    DuplicateKey(String),
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(&'static str),
    #[error("invalid duration: {0}")]
    InvalidDuration(&'static str),
    #[error("trailing bytes after the value")]
    TrailingBytes,
    #[error("nesting deeper than {MAX_DEPTH} levels")]
    DepthLimit,
    #[error("length does not fit in memory")]
    LengthOverflow,
}

/// Decodes exactly one value; trailing bytes are an error. Nesting deeper than
/// 128 levels and lengths the input cannot back are errors.
pub fn decode(bytes: &[u8]) -> Result<Value, DecodeError> {
    let mut decoder = Decoder {
        input: bytes,
        depth_left: MAX_DEPTH,
    };
    let value = decoder.value()?;
    if decoder.input.is_empty() {
        Ok(value)
    } else {
        Err(DecodeError::TrailingBytes)
    }
}

struct Decoder<'a> {
    input: &'a [u8],
    depth_left: u8,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let (head, rest) = self
            .input
            .split_at_checked(len)
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.input = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (head, rest) = self
            .input
            .split_first_chunk::<N>()
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.input = rest;
        Ok(*head)
    }

    fn marker(&mut self) -> Result<Marker, DecodeError> {
        Ok(Marker::from_u8(u8::from_be_bytes(self.array()?)))
    }

    fn len8(&mut self) -> Result<usize, DecodeError> {
        Ok(usize::from(u8::from_be_bytes(self.array()?)))
    }

    fn len16(&mut self) -> Result<usize, DecodeError> {
        Ok(usize::from(u16::from_be_bytes(self.array()?)))
    }

    fn len32(&mut self) -> Result<usize, DecodeError> {
        usize::try_from(u32::from_be_bytes(self.array()?)).map_err(|_| DecodeError::LengthOverflow)
    }

    /// The payload of a `str` or `bin` whose marker was just read.
    fn payload(&mut self, marker: Marker) -> Result<&'a [u8], DecodeError> {
        let len = match marker {
            Marker::FixStr(len) => usize::from(len),
            Marker::Str8 | Marker::Bin8 => self.len8()?,
            Marker::Str16 | Marker::Bin16 => self.len16()?,
            Marker::Str32 | Marker::Bin32 => self.len32()?,
            _ => unreachable!("only called for str and bin markers"),
        };
        self.take(len)
    }

    fn string(&mut self, marker: Marker) -> Result<String, DecodeError> {
        Ok(str::from_utf8(self.payload(marker)?)?.into())
    }

    /// Runs `f` one nesting level deeper.
    fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        self.depth_left = self
            .depth_left
            .checked_sub(1)
            .ok_or(DecodeError::DepthLimit)?;
        let result = f(self);
        self.depth_left += 1;
        result
    }

    /// A collection of `len` items of at least `min_size` bytes each must fit
    /// in the remaining input, so a length prefix never promises more than
    /// the input holds.
    fn check_fits(&self, len: usize, min_size: usize) -> Result<(), DecodeError> {
        match len.checked_mul(min_size) {
            Some(size) if size <= self.input.len() => Ok(()),
            _ => Err(DecodeError::UnexpectedEnd),
        }
    }

    fn list(&mut self, len: usize) -> Result<Value, DecodeError> {
        self.check_fits(len, 1)?;
        self.nested(|de| {
            // Not `with_capacity(len)`: don't trust the header for more than the check.
            let mut items = Vec::new();
            for _ in 0..len {
                items.push(de.value()?);
            }
            Ok(Value::List(items))
        })
    }

    fn map(&mut self, len: usize) -> Result<Value, DecodeError> {
        self.check_fits(len, 2)?;
        self.nested(|de| {
            let mut entries = BTreeMap::new();
            for _ in 0..len {
                let marker = de.marker()?;
                if !matches!(
                    marker,
                    Marker::FixStr(_) | Marker::Str8 | Marker::Str16 | Marker::Str32
                ) {
                    return Err(DecodeError::NonStringKey);
                }
                let key = de.string(marker)?;
                let value = de.value()?;
                if entries.contains_key(&key) {
                    return Err(DecodeError::DuplicateKey(key));
                }
                entries.insert(key, value);
            }
            Ok(Value::Map(entries))
        })
    }

    fn value(&mut self) -> Result<Value, DecodeError> {
        let marker = self.marker()?;
        Ok(match marker {
            Marker::Null => Value::Null,
            Marker::True => Value::Bool(true),
            Marker::False => Value::Bool(false),
            Marker::FixPos(v) => Value::Int(v.into()),
            Marker::U8 => Value::Int(u8::from_be_bytes(self.array()?).into()),
            Marker::U16 => Value::Int(u16::from_be_bytes(self.array()?).into()),
            Marker::U32 => Value::Int(u32::from_be_bytes(self.array()?).into()),
            Marker::U64 => Value::Int(
                i64::try_from(u64::from_be_bytes(self.array()?))
                    .map_err(|_| DecodeError::IntegerOverflow)?,
            ),
            Marker::FixNeg(v) => Value::Int(v.into()),
            Marker::I8 => Value::Int(i8::from_be_bytes(self.array()?).into()),
            Marker::I16 => Value::Int(i16::from_be_bytes(self.array()?).into()),
            Marker::I32 => Value::Int(i32::from_be_bytes(self.array()?).into()),
            Marker::I64 => Value::Int(i64::from_be_bytes(self.array()?)),
            Marker::F32 => Value::Float(f32::from_be_bytes(self.array()?).into()),
            Marker::F64 => Value::Float(f64::from_be_bytes(self.array()?)),
            Marker::FixStr(_) | Marker::Str8 | Marker::Str16 | Marker::Str32 => {
                Value::String(self.string(marker)?)
            }
            Marker::Bin8 | Marker::Bin16 | Marker::Bin32 => {
                Value::Bytes(self.payload(marker)?.to_vec())
            }
            Marker::FixArray(len) => self.list(len.into())?,
            Marker::Array16 => {
                let len = self.len16()?;
                self.list(len)?
            }
            Marker::Array32 => {
                let len = self.len32()?;
                self.list(len)?
            }
            Marker::FixMap(len) => self.map(len.into())?,
            Marker::Map16 => {
                let len = self.len16()?;
                self.map(len)?
            }
            Marker::Map32 => {
                let len = self.len32()?;
                self.map(len)?
            }
            Marker::FixExt1
            | Marker::FixExt2
            | Marker::FixExt4
            | Marker::FixExt8
            | Marker::FixExt16
            | Marker::Ext8
            | Marker::Ext16
            | Marker::Ext32 => self.extension(marker)?,
            Marker::Reserved => return Err(DecodeError::ReservedMarker),
        })
    }

    fn extension(&mut self, marker: Marker) -> Result<Value, DecodeError> {
        let len = match marker {
            Marker::FixExt1 => 1,
            Marker::FixExt2 => 2,
            Marker::FixExt4 => 4,
            Marker::FixExt8 => 8,
            Marker::FixExt16 => 16,
            Marker::Ext8 => self.len8()?,
            Marker::Ext16 => self.len16()?,
            _ => self.len32()?,
        };
        let ty = i8::from_be_bytes(self.array()?);
        match ty {
            EXT_TIMESTAMP => decode_timestamp(self.take(len)?),
            EXT_DURATION => decode_duration(self.take(len)?),
            other => Err(DecodeError::UnsupportedExtension(other)),
        }
    }
}

fn be<const N: usize>(bytes: &[u8]) -> [u8; N] {
    bytes.try_into().expect("slice has length N")
}

/// ts32, ts64 or ts96; the spec's nanoseconds are `0..1e9` with seconds
/// rounded down, which jiff wants as same-signed parts.
fn decode_timestamp(payload: &[u8]) -> Result<Value, DecodeError> {
    let (mut secs, nanos) = match payload.len() {
        4 => (i64::from(u32::from_be_bytes(be(payload))), 0),
        8 => {
            let packed = u64::from_be_bytes(be(payload));
            // 30 bits of nanoseconds above 34 bits of seconds.
            ((packed & ((1 << 34) - 1)) as i64, (packed >> 34) as u32)
        }
        12 => (
            i64::from_be_bytes(be(&payload[4..])),
            u32::from_be_bytes(be(&payload[..4])),
        ),
        _ => return Err(DecodeError::InvalidTimestamp("length is not 4, 8 or 12")),
    };
    if nanos >= NANOS_PER_SEC {
        return Err(DecodeError::InvalidTimestamp("nanoseconds out of range"));
    }
    // Below 1e9, so it fits.
    let mut nanos = nanos as i32;
    if secs < 0 && nanos > 0 {
        secs += 1;
        nanos -= NANOS_PER_SEC as i32;
    }
    Timestamp::new(secs, nanos)
        .map(Value::Timestamp)
        .map_err(|_| DecodeError::InvalidTimestamp("outside the supported range"))
}

fn decode_duration(payload: &[u8]) -> Result<Value, DecodeError> {
    match payload.len() {
        8 => Ok(Value::Duration(SignedDuration::from_nanos(
            i64::from_be_bytes(be(payload)),
        ))),
        12 => {
            let secs = i64::from_be_bytes(be(&payload[..8]));
            let nanos = i32::from_be_bytes(be(&payload[8..]));
            if nanos.unsigned_abs() >= NANOS_PER_SEC {
                return Err(DecodeError::InvalidDuration("nanoseconds out of range"));
            }
            if secs.signum() * i64::from(nanos.signum()) < 0 {
                return Err(DecodeError::InvalidDuration(
                    "seconds and nanoseconds differ in sign",
                ));
            }
            Ok(Value::Duration(SignedDuration::new(secs, nanos)))
        }
        _ => Err(DecodeError::InvalidDuration("length is not 8 or 12")),
    }
}
