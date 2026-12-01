//! Reading a file rwv keeps for itself against the schema this rwv knows,
//! telling a file a newer rwv wrote from one that is damaged.
//!
//! A file is newer when the only thing this rwv cannot read in it is a field
//! or a variant it does not know: serde reports those through
//! [`serde::de::Error::unknown_field`] and
//! [`serde::de::Error::unknown_variant`], which the error type here records.
//! Anything else that fails is malformed. The value is walked from a parsed
//! JSON tree, so a file that is not JSON (or TOML, for [`from_toml`]) at all
//! is malformed before the schema is consulted.

use std::fmt;

use serde::de::value::{MapDeserializer, SeqDeserializer, StringDeserializer};
use serde::de::{DeserializeOwned, IntoDeserializer, Visitor};

/// Why a file did not read as the schema this rwv knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    /// It names a field or a value this rwv does not know, and the parse
    /// failed there.
    Newer(String),
    /// Anything else: not the file's syntax, a missing field, a value of the
    /// wrong type.
    Malformed(String),
}

impl Unread {
    pub fn is_newer(&self) -> bool {
        matches!(self, Self::Newer(_))
    }

    pub fn cause(&self) -> &str {
        match self {
            Self::Newer(cause) | Self::Malformed(cause) => cause,
        }
    }
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Newer(cause) => {
                write!(f, "{cause}: {}", crate::manifest::written_by_a_newer_rwv())
            }
            Self::Malformed(cause) => f.write_str(cause),
        }
    }
}

/// A file that names a field or a value this rwv does not know: what refuses
/// every verb that would act on it, and what a repair that would rewrite it
/// looks for in the error chain before it does.
#[derive(Debug)]
pub struct WrittenByNewer {
    pub file: String,
    pub cause: String,
}

impl fmt::Display for WrittenByNewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}: {}; this rwv leaves it as it is",
            self.file,
            self.cause,
            crate::manifest::written_by_a_newer_rwv()
        )
    }
}

impl std::error::Error for WrittenByNewer {}

/// Whether `err` is, or wraps, a [`WrittenByNewer`].
pub fn is_written_by_newer(err: &anyhow::Error) -> bool {
    crate::refusal::wraps::<WrittenByNewer>(err)
}

pub fn from_json<T: DeserializeOwned>(text: &str) -> Result<T, Unread> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| Unread::Malformed(format!("{e:#}")))?;
    from_value(value)
}

/// [`from_json`] for a schema that once had the top-level fields `retired`:
/// a file holding one was written by an earlier release, not a newer one.
pub fn from_json_retiring<T: DeserializeOwned>(text: &str, retired: &[&str]) -> Result<T, Unread> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| Unread::Malformed(format!("{e:#}")))?;
    if let Some(key) = value
        .as_object()
        .and_then(|held| held.keys().find(|key| retired.contains(&key.as_str())))
    {
        return Err(Unread::Malformed(format!(
            "holds the field `{key}`, which an earlier release wrote"
        )));
    }
    from_value(value)
}

pub fn from_toml<T: DeserializeOwned>(text: &str) -> Result<T, Unread> {
    let value: serde_json::Value =
        toml::from_str(text).map_err(|e| Unread::Malformed(e.message().to_owned()))?;
    from_value(value)
}

pub fn from_value<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, Unread> {
    T::deserialize(Node(value)).map_err(|e| match e.unknown {
        true => Unread::Newer(e.message),
        false => Unread::Malformed(e.message),
    })
}

#[derive(Debug)]
struct Classified {
    unknown: bool,
    message: String,
}

impl fmt::Display for Classified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Classified {}

impl serde::de::Error for Classified {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self {
            unknown: false,
            message: msg.to_string(),
        }
    }

    fn unknown_variant(variant: &str, _expected: &'static [&'static str]) -> Self {
        Self {
            unknown: true,
            message: format!("holds the value `{variant}`, which this rwv does not know"),
        }
    }

    fn unknown_field(field: &str, _expected: &'static [&'static str]) -> Self {
        Self {
            unknown: true,
            message: format!("holds the field `{field}`, which this rwv does not know"),
        }
    }
}

struct Node(serde_json::Value);

impl<'de> IntoDeserializer<'de, Classified> for Node {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl Node {
    fn map(
        map: serde_json::Map<String, serde_json::Value>,
    ) -> MapDeserializer<'static, impl Iterator<Item = (String, Node)>, Classified> {
        MapDeserializer::new(map.into_iter().map(|(key, value)| (key, Node(value))))
    }
}

impl<'de> serde::Deserializer<'de> for Node {
    type Error = Classified;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Classified> {
        use serde_json::Value;
        match self.0 {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(b),
            Value::Number(n) => match (n.as_u64(), n.as_i64(), n.as_f64()) {
                (Some(u), _, _) => visitor.visit_u64(u),
                (None, Some(i), _) => visitor.visit_i64(i),
                (None, None, Some(f)) => visitor.visit_f64(f),
                (None, None, None) => Err(serde::de::Error::custom("a number out of range")),
            },
            Value::String(s) => visitor.visit_string(s),
            Value::Array(items) => {
                let mut seq = SeqDeserializer::new(items.into_iter().map(Node));
                let value = visitor.visit_seq(&mut seq)?;
                seq.end()?;
                Ok(value)
            }
            Value::Object(map) => {
                let mut map = Self::map(map);
                let value = visitor.visit_map(&mut map)?;
                map.end()?;
                Ok(value)
            }
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Classified> {
        match self.0 {
            serde_json::Value::Null => visitor.visit_none(),
            value => visitor.visit_some(Node(value)),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Classified> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Classified> {
        match self.0 {
            serde_json::Value::String(variant) => {
                let unit: StringDeserializer<Classified> = variant.into_deserializer();
                visitor.visit_enum(unit)
            }
            serde_json::Value::Object(map) if map.len() == 1 => {
                visitor.visit_enum(serde::de::value::MapAccessDeserializer::new(Self::map(map)))
            }
            other => Err(serde::de::Error::custom(format!(
                "expected a variant name or a one-key object, found {other}"
            ))),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct Held {
        name: String,
        #[serde(default)]
        count: Option<u32>,
        #[serde(default)]
        kinds: Vec<Kind>,
        #[serde(default)]
        by: BTreeMap<String, Inner>,
    }

    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum Kind {
        Plain,
        Named(String),
    }

    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Inner {
        at: String,
    }

    #[test]
    fn a_file_this_rwv_knows_whole_reads() {
        let held: Held = from_json(
            r#"{"name":"a","count":2,"kinds":["plain",{"named":"x"}],"by":{"k":{"at":"p"}}}"#,
        )
        .unwrap();
        assert_eq!(held.kinds, vec![Kind::Plain, Kind::Named("x".to_owned())]);
        assert_eq!(held.by["k"].at, "p");
    }

    #[test]
    fn an_unknown_field_at_any_depth_or_an_unknown_variant_is_newer() {
        for text in [
            r#"{"name":"a","later":1}"#,
            r#"{"name":"a","by":{"k":{"at":"p","later":true}}}"#,
            r#"{"name":"a","kinds":["later"]}"#,
            r#"{"name":"a","kinds":[{"later":"x"}]}"#,
        ] {
            let unread = from_json::<Held>(text).unwrap_err();
            assert!(unread.is_newer(), "{text}: {unread:?}");
        }
    }

    #[test]
    fn a_missing_field_a_wrong_type_or_broken_syntax_is_malformed() {
        for text in [
            r#"{"count":1}"#,
            r#"{"name":3}"#,
            r#"{"name":"a","count":"two"}"#,
            r#"{"name":"a""#,
            "",
        ] {
            let unread = from_json::<Held>(text).unwrap_err();
            assert!(!unread.is_newer(), "{text}: {unread:?}");
        }
    }

    #[test]
    fn a_retired_top_level_field_is_an_earlier_releases_not_a_newer_ones() {
        let unread = from_json_retiring::<Held>(r#"{"name":"a","old":1}"#, &["old"]).unwrap_err();
        assert!(!unread.is_newer(), "{unread:?}");
        assert!(
            from_json_retiring::<Held>(r#"{"name":"a","later":1}"#, &["old"])
                .unwrap_err()
                .is_newer()
        );
    }

    #[test]
    fn toml_reads_through_the_same_schema() {
        assert_eq!(from_toml::<Held>("name = \"a\"\n").unwrap().name, "a");
        assert!(from_toml::<Held>("name = \"a\"\nlater = 1\n")
            .unwrap_err()
            .is_newer());
        assert!(!from_toml::<Held>("name = \n").unwrap_err().is_newer());
    }
}
