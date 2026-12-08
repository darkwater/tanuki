//! A Serde deserializer reading MessagePack from a byte slice.
use alloc::string::{String, ToString};
use core::{fmt::Display, str::Utf8Error};

use rmp::Marker;
use serde::de::{
    self, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, Unexpected, VariantAccess, Visitor,
    value::SeqDeserializer,
};

/// Arrays, maps and enum variants may nest this deep. Decoding recurses, so
/// this bounds the stack use of untrusted input.
const MAX_DEPTH: u8 = 128;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    /// A type did not match, a field was missing, or a `Deserialize`
    /// implementation reported its own error.
    #[error("{0}")]
    Message(String),
    #[error("input ended inside a value")]
    UnexpectedEnd,
    #[error("reserved marker 0xc1")]
    ReservedMarker,
    #[error("extension types are not supported")]
    UnsupportedExtension,
    #[error("string is not valid UTF-8")]
    InvalidUtf8(#[from] Utf8Error),
    #[error("nesting deeper than {MAX_DEPTH} levels")]
    DepthLimit,
    #[error("length does not fit in memory")]
    LengthOverflow,
    #[error("{0} elements of a collection were not consumed")]
    UnconsumedElements(usize),
}

impl de::Error for DecodeError {
    fn custom<T: Display>(message: T) -> Self {
        Self::Message(message.to_string())
    }
}

pub(super) struct Deserializer<'de> {
    input: &'de [u8],
    depth_left: u8,
}

impl<'de> Deserializer<'de> {
    pub(super) fn new(input: &'de [u8]) -> Self {
        Self {
            input,
            depth_left: MAX_DEPTH,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.input.is_empty()
    }

    fn take(&mut self, len: usize) -> Result<&'de [u8], DecodeError> {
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

    fn peek_marker(&self) -> Result<Marker, DecodeError> {
        let first = self.input.first().ok_or(DecodeError::UnexpectedEnd)?;
        Ok(Marker::from_u8(*first))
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
    fn payload(&mut self, marker: Marker) -> Result<&'de [u8], DecodeError> {
        let len = match marker {
            Marker::FixStr(len) => usize::from(len),
            Marker::Str8 | Marker::Bin8 => self.len8()?,
            Marker::Str16 | Marker::Bin16 => self.len16()?,
            Marker::Str32 | Marker::Bin32 => self.len32()?,
            _ => return Err(DecodeError::Message("not a string or bytes".into())),
        };
        self.take(len)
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

    fn visit_seq<V: Visitor<'de>>(
        &mut self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.check_fits(len, 1)?;
        self.nested(|de| {
            let mut access = Counted { de, remaining: len };
            let value = visitor.visit_seq(&mut access)?;
            access.finish()?;
            Ok(value)
        })
    }

    fn visit_map<V: Visitor<'de>>(
        &mut self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.check_fits(len, 2)?;
        self.nested(|de| {
            let mut access = Counted { de, remaining: len };
            let value = visitor.visit_map(&mut access)?;
            access.finish()?;
            Ok(value)
        })
    }
}

/// The remaining elements (or entries) of an array (or map).
struct Counted<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    remaining: usize,
}

impl Counted<'_, '_> {
    /// Takes one element if any are left.
    fn next(&mut self) -> bool {
        let more = self.remaining > 0;
        self.remaining = self.remaining.saturating_sub(1);
        more
    }

    fn finish(self) -> Result<(), DecodeError> {
        match self.remaining {
            0 => Ok(()),
            left => Err(DecodeError::UnconsumedElements(left)),
        }
    }
}

impl<'de> SeqAccess<'de> for Counted<'_, 'de> {
    type Error = DecodeError;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, DecodeError> {
        if self.next() {
            seed.deserialize(&mut *self.de).map(Some)
        } else {
            Ok(None)
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining)
    }
}

impl<'de> MapAccess<'de> for Counted<'_, 'de> {
    type Error = DecodeError;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, DecodeError> {
        if self.next() {
            seed.deserialize(&mut *self.de).map(Some)
        } else {
            Ok(None)
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, DecodeError> {
        seed.deserialize(&mut *self.de)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining)
    }
}

impl<'de> de::Deserializer<'de> for &mut Deserializer<'de> {
    type Error = DecodeError;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        let marker = self.marker()?;
        match marker {
            Marker::Null => visitor.visit_unit(),
            Marker::True => visitor.visit_bool(true),
            Marker::False => visitor.visit_bool(false),
            Marker::FixPos(v) => visitor.visit_u64(v.into()),
            Marker::U8 => visitor.visit_u64(u8::from_be_bytes(self.array()?).into()),
            Marker::U16 => visitor.visit_u64(u16::from_be_bytes(self.array()?).into()),
            Marker::U32 => visitor.visit_u64(u32::from_be_bytes(self.array()?).into()),
            Marker::U64 => visitor.visit_u64(u64::from_be_bytes(self.array()?)),
            Marker::FixNeg(v) => visitor.visit_i64(v.into()),
            Marker::I8 => visitor.visit_i64(i8::from_be_bytes(self.array()?).into()),
            Marker::I16 => visitor.visit_i64(i16::from_be_bytes(self.array()?).into()),
            Marker::I32 => visitor.visit_i64(i32::from_be_bytes(self.array()?).into()),
            Marker::I64 => visitor.visit_i64(i64::from_be_bytes(self.array()?)),
            Marker::F32 => visitor.visit_f32(f32::from_be_bytes(self.array()?)),
            Marker::F64 => visitor.visit_f64(f64::from_be_bytes(self.array()?)),
            Marker::FixStr(_) | Marker::Str8 | Marker::Str16 | Marker::Str32 => {
                visitor.visit_borrowed_str(str::from_utf8(self.payload(marker)?)?)
            }
            Marker::Bin8 | Marker::Bin16 | Marker::Bin32 => {
                visitor.visit_borrowed_bytes(self.payload(marker)?)
            }
            Marker::FixArray(len) => self.visit_seq(len.into(), visitor),
            Marker::Array16 => {
                let len = self.len16()?;
                self.visit_seq(len, visitor)
            }
            Marker::Array32 => {
                let len = self.len32()?;
                self.visit_seq(len, visitor)
            }
            Marker::FixMap(len) => self.visit_map(len.into(), visitor),
            Marker::Map16 => {
                let len = self.len16()?;
                self.visit_map(len, visitor)
            }
            Marker::Map32 => {
                let len = self.len32()?;
                self.visit_map(len, visitor)
            }
            Marker::Ext8
            | Marker::Ext16
            | Marker::Ext32
            | Marker::FixExt1
            | Marker::FixExt2
            | Marker::FixExt4
            | Marker::FixExt8
            | Marker::FixExt16 => Err(DecodeError::UnsupportedExtension),
            Marker::Reserved => Err(DecodeError::ReservedMarker),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        if matches!(self.peek_marker()?, Marker::Null) {
            self.take(1)?;
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        visitor.visit_newtype_struct(self)
    }

    /// Bytes are also accepted as a sequence of `u8`, so `Vec<u8>` and
    /// `[u8; N]` read them, like `from_value` does.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, DecodeError> {
        let marker = self.peek_marker()?;
        if matches!(marker, Marker::Bin8 | Marker::Bin16 | Marker::Bin32) {
            self.take(1)?;
            let bytes = self.payload(marker)?;
            let mut seq = SeqDeserializer::<_, DecodeError>::new(bytes.iter().copied());
            let value = visitor.visit_seq(&mut seq)?;
            seq.end()?;
            Ok(value)
        } else {
            self.deserialize_any(visitor)
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        self.deserialize_seq(visitor)
    }

    /// A unit variant is a string, any other variant a single-entry map.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        match self.peek_marker()? {
            Marker::FixStr(_) | Marker::Str8 | Marker::Str16 | Marker::Str32 => {
                visitor.visit_enum(Variant {
                    de: self,
                    content: false,
                })
            }
            Marker::FixMap(_) | Marker::Map16 | Marker::Map32 => {
                let len = match self.marker()? {
                    Marker::FixMap(len) => usize::from(len),
                    Marker::Map16 => self.len16()?,
                    _ => self.len32()?,
                };
                if len != 1 {
                    return Err(de::Error::invalid_length(len, &"a map with one entry"));
                }
                self.nested(|de| visitor.visit_enum(Variant { de, content: true }))
            }
            _ => Err(de::Error::invalid_type(
                Unexpected::Other("a value that is neither string nor map"),
                &visitor,
            )),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct map struct identifier ignored_any
    }
}

/// An enum variant name, followed by its content if `content` (the variant is
/// a map entry, not a bare string).
struct Variant<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    content: bool,
}

impl<'de> EnumAccess<'de> for Variant<'_, 'de> {
    type Error = DecodeError;
    type Variant = Self;
    fn variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<(S::Value, Self), DecodeError> {
        let variant = seed.deserialize(&mut *self.de)?;
        Ok((variant, self))
    }
}

impl<'de> Variant<'_, 'de> {
    fn content(
        &mut self,
        expected: &dyn de::Expected,
    ) -> Result<&mut Deserializer<'de>, DecodeError> {
        if self.content {
            Ok(&mut *self.de)
        } else {
            Err(de::Error::invalid_type(Unexpected::UnitVariant, expected))
        }
    }
}

impl<'de> VariantAccess<'de> for Variant<'_, 'de> {
    type Error = DecodeError;
    fn unit_variant(self) -> Result<(), DecodeError> {
        if self.content {
            de::Deserialize::deserialize(self.de)
        } else {
            Ok(())
        }
    }
    fn newtype_variant_seed<S: DeserializeSeed<'de>>(
        mut self,
        seed: S,
    ) -> Result<S::Value, DecodeError> {
        seed.deserialize(self.content(&"a newtype variant")?)
    }
    fn tuple_variant<V: Visitor<'de>>(
        mut self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        de::Deserializer::deserialize_seq(self.content(&"a tuple variant")?, visitor)
    }
    fn struct_variant<V: Visitor<'de>>(
        mut self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, DecodeError> {
        de::Deserializer::deserialize_any(self.content(&"a struct variant")?, visitor)
    }
}
