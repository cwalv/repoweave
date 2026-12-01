//! The keys a deserializer passes over: a [`serde::Deserializer`] over a parsed
//! TOML value that hands every value to the type being read and records, by
//! path, each one the type ignores and each struct's field list.

use serde::de::{self, DeserializeSeed, IntoDeserializer, Visitor};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Segment {
    Key(String),
    Index(usize),
}

/// Where a value stands in the document, outermost name first.
pub type KeyPath = Vec<Segment>;

/// `path` as a TOML reader writes it: dotted keys, quoted where a bare key
/// cannot spell them, and an array element by its index in brackets.
pub fn spelled(path: &[Segment]) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            Segment::Key(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(&toml_edit::Key::new(key.as_str()).display_repr());
            }
            Segment::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct Census {
    pub ignored: Vec<KeyPath>,
    pub fields: BTreeMap<KeyPath, &'static [&'static str]>,
}

#[derive(Debug)]
pub struct WalkError(String);

impl fmt::Display for WalkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WalkError {}

impl de::Error for WalkError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

/// Reads `value`, standing at `path`, into whatever type is deserialized from
/// it. A value read through [`de::IgnoredAny`] is recorded as ignored and not
/// walked further; a custom `Deserialize` that buffers its input (`untagged`,
/// `flatten`) hides every key below it from the census.
pub struct Walk<'a> {
    value: toml::Value,
    path: KeyPath,
    census: &'a RefCell<Census>,
}

impl<'a> Walk<'a> {
    pub fn new(value: toml::Value, path: KeyPath, census: &'a RefCell<Census>) -> Self {
        Self {
            value,
            path,
            census,
        }
    }
}

impl<'de> de::Deserializer<'de> for Walk<'_> {
    type Error = WalkError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WalkError> {
        match self.value {
            toml::Value::String(text) => visitor.visit_string(text),
            toml::Value::Integer(number) => visitor.visit_i64(number),
            toml::Value::Float(number) => visitor.visit_f64(number),
            toml::Value::Boolean(on) => visitor.visit_bool(on),
            toml::Value::Datetime(datetime) => toml::Value::Datetime(datetime)
                .deserialize_any(visitor)
                .map_err(de::Error::custom),
            toml::Value::Array(items) => visitor.visit_seq(WalkSeq {
                items: items.into_iter().enumerate(),
                path: self.path,
                census: self.census,
            }),
            toml::Value::Table(table) => visitor.visit_map(WalkMap {
                entries: table.into_iter(),
                pending: None,
                path: self.path,
                census: self.census,
            }),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WalkError> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, WalkError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, WalkError> {
        self.census
            .borrow_mut()
            .fields
            .insert(self.path.clone(), fields);
        self.deserialize_any(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, WalkError> {
        match self.value {
            toml::Value::String(text) => visitor.visit_enum(text.into_deserializer()),
            other => other
                .deserialize_enum(name, variants, visitor)
                .map_err(de::Error::custom),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WalkError> {
        self.census.borrow_mut().ignored.push(self.path);
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier
    }
}

struct WalkSeq<'a> {
    items: std::iter::Enumerate<std::vec::IntoIter<toml::Value>>,
    path: KeyPath,
    census: &'a RefCell<Census>,
}

impl<'de> de::SeqAccess<'de> for WalkSeq<'_> {
    type Error = WalkError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, WalkError> {
        let Some((index, value)) = self.items.next() else {
            return Ok(None);
        };
        let mut path = self.path.clone();
        path.push(Segment::Index(index));
        seed.deserialize(Walk {
            value,
            path,
            census: self.census,
        })
        .map(Some)
    }
}

struct WalkMap<'a> {
    entries: <toml::Table as IntoIterator>::IntoIter,
    pending: Option<(String, toml::Value)>,
    path: KeyPath,
    census: &'a RefCell<Census>,
}

impl<'de> de::MapAccess<'de> for WalkMap<'_> {
    type Error = WalkError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, WalkError> {
        let Some((key, value)) = self.entries.next() else {
            return Ok(None);
        };
        self.pending = Some((key.clone(), value));
        seed.deserialize(key.into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, WalkError> {
        let (key, value) = self
            .pending
            .take()
            .ok_or_else(|| de::Error::custom("a value was read before its key"))?;
        let mut path = self.path.clone();
        path.push(Segment::Key(key));
        seed.deserialize(Walk {
            value,
            path,
            census: self.census,
        })
    }
}
