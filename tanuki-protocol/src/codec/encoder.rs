//! `Value` to MessagePack bytes.
use alloc::vec::Vec;
use core::convert::Infallible;

use jiff::{SignedDuration, Timestamp};
use rmp::encode::{self, ByteBuf, RmpWrite, ValueWriteError};

use crate::Value;

/// MessagePack extension type of timestamps (the spec's reserved −1).
pub(super) const EXT_TIMESTAMP: i8 = -1;
/// MessagePack extension type of durations (application type 1).
pub(super) const EXT_DURATION: i8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    #[error("length exceeds MessagePack's 32-bit limit")]
    LengthOverflow,
}

/// Encodes one value. Fails only for a string, bytes, list or map longer
/// than `u32::MAX`.
pub fn encode(value: &Value) -> Result<Vec<u8>, EncodeError> {
    let mut out = ByteBuf::new();
    write_value(&mut out, value)?;
    Ok(out.into_vec())
}

/// Writing into a `ByteBuf` cannot fail.
fn infallible<T>(result: Result<T, ValueWriteError<Infallible>>) -> T {
    match result {
        Ok(value) => value,
        Err(
            ValueWriteError::InvalidMarkerWrite(never) | ValueWriteError::InvalidDataWrite(never),
        ) => match never {},
    }
}

fn length(len: usize) -> Result<u32, EncodeError> {
    u32::try_from(len).map_err(|_| EncodeError::LengthOverflow)
}

fn write_value(out: &mut ByteBuf, value: &Value) -> Result<(), EncodeError> {
    match value {
        Value::Null => {
            let Ok(()) = encode::write_nil(out);
        }
        Value::Bool(value) => {
            let Ok(()) = encode::write_bool(out, *value);
        }
        Value::Int(value) => {
            infallible(encode::write_sint(out, *value));
        }
        Value::Float(value) => infallible(encode::write_f64(out, *value)),
        Value::String(value) => {
            infallible(encode::write_str_len(out, length(value.len())?));
            let Ok(()) = out.write_bytes(value.as_bytes());
        }
        Value::Bytes(value) => {
            infallible(encode::write_bin_len(out, length(value.len())?));
            let Ok(()) = out.write_bytes(value);
        }
        Value::List(items) => {
            infallible(encode::write_array_len(out, length(items.len())?));
            for item in items {
                write_value(out, item)?;
            }
        }
        Value::Map(entries) => {
            infallible(encode::write_map_len(out, length(entries.len())?));
            for (key, value) in entries {
                infallible(encode::write_str_len(out, length(key.len())?));
                let Ok(()) = out.write_bytes(key.as_bytes());
                write_value(out, value)?;
            }
        }
        Value::Timestamp(timestamp) => write_timestamp(out, *timestamp),
        Value::Duration(duration) => write_duration(out, *duration),
    }
    Ok(())
}

/// ts32, ts64 or ts96 of the MessagePack spec, whichever is the smallest that
/// fits. The spec's nanoseconds are always `0..1e9` with seconds rounded
/// down, unlike jiff's, which share the sign of the seconds.
fn write_timestamp(out: &mut ByteBuf, timestamp: Timestamp) {
    let mut secs = timestamp.as_second();
    let mut nanos = timestamp.subsec_nanosecond();
    if nanos < 0 {
        secs -= 1;
        nanos += 1_000_000_000;
    }
    // `nanos` is in `0..1e9` now.
    let nanos = nanos.cast_unsigned();
    if let Ok(secs) = u64::try_from(secs)
        && secs < 1 << 34
    {
        if nanos == 0 && secs < 1 << 32 {
            infallible(encode::write_ext_meta(out, 4, EXT_TIMESTAMP));
            let Ok(()) = out.write_bytes(&(secs as u32).to_be_bytes());
        } else {
            infallible(encode::write_ext_meta(out, 8, EXT_TIMESTAMP));
            let Ok(()) = out.write_bytes(&(u64::from(nanos) << 34 | secs).to_be_bytes());
        }
    } else {
        infallible(encode::write_ext_meta(out, 12, EXT_TIMESTAMP));
        let Ok(()) = out.write_bytes(&nanos.to_be_bytes());
        let Ok(()) = out.write_bytes(&secs.to_be_bytes());
    }
}

/// Whole nanoseconds as an `i64` if they fit (about ±292 years), else seconds
/// and nanoseconds (same sign).
fn write_duration(out: &mut ByteBuf, duration: SignedDuration) {
    if let Ok(nanos) = i64::try_from(duration.as_nanos()) {
        infallible(encode::write_ext_meta(out, 8, EXT_DURATION));
        let Ok(()) = out.write_bytes(&nanos.to_be_bytes());
    } else {
        infallible(encode::write_ext_meta(out, 12, EXT_DURATION));
        let Ok(()) = out.write_bytes(&duration.as_secs().to_be_bytes());
        let Ok(()) = out.write_bytes(&duration.subsec_nanos().to_be_bytes());
    }
}
