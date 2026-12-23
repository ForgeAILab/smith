//! Streaming payload validation: never expand an extension byte list into JSON values.
//!
//! Limits are keyed by serialized field names, variant names and the
//! serialized type's name (`CompletionRequest`, `CompletionResponse`) plus the
//! nested `.history.` / `.messages.` / `.fragments.` path, so every transport
//! that names its records like the `smith:module` WIT gets identical bounds.
use serde::Serialize;
use serde::ser::{self, Impossible};

/// Largest aggregate payload any broker call or protocol record may carry.
pub const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;

/// A payload bound was exceeded or the value is not representable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoundsError {
    /// The named field (or `aggregate` / `depth`) exceeded its maximum.
    #[error("payload too large: {0}")]
    Oversized(String),
    /// The value is malformed for the protocol, for example an untyped map.
    #[error("malformed payload: {0}")]
    Malformed(String),
}

impl ser::Error for BoundsError {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Self::Malformed("protocol serialization failed".into())
    }
}

/// Validates `value` against per-field limits and an aggregate ceiling of
/// `payload_bytes` (never above [`MAX_PAYLOAD_BYTES`]).
pub fn bounded<T: Serialize>(value: &T, payload_bytes: usize) -> Result<(), BoundsError> {
    let mut budget = Budget {
        maximum: payload_bytes.min(MAX_PAYLOAD_BYTES),
        total: 0,
        path: std::any::type_name::<T>().into(),
        field: String::new(),
        depth: 0,
        bytes: false,
    };
    value.serialize(&mut budget)
}

/// Validates a protocol identifier: 1..=128 bytes of `[A-Za-z0-9._-]`.
pub fn identifier(id: &str) -> Result<(), BoundsError> {
    if id.len() > 128 {
        return Err(BoundsError::Oversized("identifier".into()));
    }
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        Err(BoundsError::Malformed("invalid identifier".into()))
    } else {
        Ok(())
    }
}

/// Validates a nonblank implementation or component revision of at most 128 bytes.
pub fn revision(revision: &str) -> Result<(), BoundsError> {
    if revision.len() > 128 {
        return Err(BoundsError::Oversized("revision".into()));
    }
    if revision.trim().is_empty() {
        return Err(BoundsError::Malformed("empty revision".into()));
    }
    Ok(())
}

/// The maximum reported for an oversized broker field, matching [`bounded`].
pub(crate) fn field_maximum(field: &str, payload_bytes: usize) -> usize {
    match field {
        "aggregate" => payload_bytes,
        "body" | "bytes" => MAX_PAYLOAD_BYTES,
        "value" => 64 * 1024,
        "id" | "name" | "root" | "key" => 128,
        "headers" => 64,
        _ => 4096,
    }
}

struct Budget {
    maximum: usize,
    total: usize,
    path: String,
    field: String,
    depth: usize,
    bytes: bool,
}
impl Budget {
    fn add(&mut self, amount: usize) -> Result<(), BoundsError> {
        self.total = self.total.saturating_add(amount);
        if self.total > self.maximum {
            Err(BoundsError::Oversized("aggregate".into()))
        } else {
            Ok(())
        }
    }
    fn nested<T: ?Sized + Serialize>(&mut self, field: &str, value: &T) -> Result<(), BoundsError> {
        let previous = std::mem::replace(&mut self.field, field.into());
        let length = self.path.len();
        self.path.push('.');
        self.path.push_str(field);
        self.depth += 1;
        let result = if self.depth > 64 {
            Err(BoundsError::Oversized("depth".into()))
        } else {
            value.serialize(&mut *self)
        };
        self.depth -= 1;
        self.path.truncate(length);
        self.field = previous;
        result
    }
    fn list_maximum(&self) -> usize {
        match self.field.as_str() {
            "bytes" | "body" => 1024 * 1024,
            "value" => 64 * 1024,
            "nodes" => 4096,
            "counters" => 5,
            "messages" if self.path.contains("CompletionRequest") => 64,
            "usage" if self.path.contains("CompletionResponse") => 5,
            "fragments" | "headers" => 64,
            "effects" | "permission_upper_bound" | "before" | "after" | "roots" | "hosts" => 32,
            _ => 256,
        }
    }
    fn string(&mut self, value: &str) -> Result<(), BoundsError> {
        let content = self.path.contains(".history.")
            || self.path.contains(".messages.")
            || self.path.contains(".fragments.");
        let maximum = match self.field.as_str() {
            "hosts" => 253,
            "id" | "name" | "revision" | "root" | "session" | "turn" | "request" | "call_id"
            | "before" | "after" | "requirements" | "roots" | "StatusItem" | "plugin_data_root" => {
                128
            }
            "key" if !self.path.contains(".nodes.") => 128,
            "parameters_json" => 64 * 1024,
            "arguments_json" | "outcome_json" => 1024 * 1024,
            "text" | "url" | "signature" | "Text" if content => 1024 * 1024,
            "system" | "text"
                if self.path.contains("CompletionRequest")
                    || self.path.contains("CompletionResponse") =>
            {
                1024 * 1024
            }
            _ => 4096,
        };
        if value.len() > maximum {
            return Err(BoundsError::Oversized(self.field.clone()));
        }
        if matches!(
            self.field.as_str(),
            "id" | "name"
                | "revision"
                | "root"
                | "key"
                | "session"
                | "turn"
                | "request"
                | "call_id"
                | "before"
                | "after"
                | "requirements"
                | "roots"
        ) && value.is_empty()
        {
            return Err(BoundsError::Malformed(format!("empty {}", self.field)));
        }
        self.add(value.len().saturating_add(8))
    }
}
struct Fields<'a>(&'a mut Budget);
struct Sequence<'a> {
    budget: &'a mut Budget,
    count: usize,
    maximum: usize,
    previous_bytes: bool,
    tuple_variant: Option<(String, usize)>,
}
impl<'a> ser::Serializer for &'a mut Budget {
    type Ok = ();
    type Error = BoundsError;
    type SerializeSeq = Sequence<'a>;
    type SerializeTuple = Sequence<'a>;
    type SerializeTupleStruct = Sequence<'a>;
    type SerializeTupleVariant = Sequence<'a>;
    type SerializeMap = Impossible<(), BoundsError>;
    type SerializeStruct = Fields<'a>;
    type SerializeStructVariant = Fields<'a>;
    fn serialize_bool(self, _: bool) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_i8(self, _: i8) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_i16(self, _: i16) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_i32(self, _: i32) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_i64(self, _: i64) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_u8(self, _: u8) -> Result<(), BoundsError> {
        self.add(if self.bytes { 1 } else { 8 })
    }
    fn serialize_u16(self, _: u16) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_u32(self, _: u32) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_u64(self, _: u64) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_f32(self, v: f32) -> Result<(), BoundsError> {
        self.serialize_f64(f64::from(v))
    }
    fn serialize_f64(self, v: f64) -> Result<(), BoundsError> {
        if v.is_finite() {
            self.add(8)
        } else {
            Err(BoundsError::Malformed("nonfinite number".into()))
        }
    }
    fn serialize_char(self, v: char) -> Result<(), BoundsError> {
        self.add(v.len_utf8() + 8)
    }
    fn serialize_str(self, v: &str) -> Result<(), BoundsError> {
        self.string(v)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), BoundsError> {
        if v.len() > self.list_maximum() {
            return Err(BoundsError::Oversized(self.field.clone()));
        }
        self.add(v.len() + 8)
    }
    fn serialize_none(self) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> Result<(), BoundsError> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), BoundsError> {
        self.add(8)
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        v: &T,
    ) -> Result<(), BoundsError> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        v: &T,
    ) -> Result<(), BoundsError> {
        self.nested(variant, v)
    }
    fn serialize_seq(self, length: Option<usize>) -> Result<Sequence<'a>, BoundsError> {
        let maximum = self.list_maximum();
        if length.is_some_and(|len| len > maximum) {
            return Err(BoundsError::Oversized(self.field.clone()));
        }
        self.add(8)?;
        let previous_bytes = self.bytes;
        self.bytes = matches!(self.field.as_str(), "bytes" | "body" | "value");
        Ok(Sequence {
            budget: self,
            count: 0,
            maximum,
            previous_bytes,
            tuple_variant: None,
        })
    }
    fn serialize_tuple(self, length: usize) -> Result<Sequence<'a>, BoundsError> {
        self.serialize_seq(Some(length))
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        length: usize,
    ) -> Result<Sequence<'a>, BoundsError> {
        self.serialize_seq(Some(length))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Sequence<'a>, BoundsError> {
        let previous = std::mem::replace(&mut self.field, variant.into());
        let path_length = self.path.len();
        self.path.push('.');
        self.path.push_str(variant);
        let mut seq = self.serialize_seq(Some(length))?;
        seq.tuple_variant = Some((previous, path_length));
        Ok(seq)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, BoundsError> {
        Err(BoundsError::Malformed("untyped protocol map".into()))
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Fields<'a>, BoundsError> {
        self.add(8)?;
        Ok(Fields(self))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Fields<'a>, BoundsError> {
        self.add(8)?;
        Ok(Fields(self))
    }
}
impl ser::SerializeStruct for Fields<'_> {
    type Ok = ();
    type Error = BoundsError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), BoundsError> {
        self.0.nested(key, value)
    }
    fn end(self) -> Result<(), BoundsError> {
        Ok(())
    }
}
impl ser::SerializeStructVariant for Fields<'_> {
    type Ok = ();
    type Error = BoundsError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), BoundsError> {
        self.0.nested(key, value)
    }
    fn end(self) -> Result<(), BoundsError> {
        Ok(())
    }
}
impl Sequence<'_> {
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BoundsError> {
        self.count += 1;
        if self.count > self.maximum {
            return Err(BoundsError::Oversized(self.budget.field.clone()));
        }
        value.serialize(&mut *self.budget)
    }
    fn finish(self) -> Result<(), BoundsError> {
        self.budget.bytes = self.previous_bytes;
        if let Some((field, length)) = self.tuple_variant {
            self.budget.field = field;
            self.budget.path.truncate(length);
        }
        Ok(())
    }
}
macro_rules! sequence {
    ($trait:ident, $method:ident) => {
        impl ser::$trait for Sequence<'_> {
            type Ok = ();
            type Error = BoundsError;
            fn $method<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BoundsError> {
                self.element(value)
            }
            fn end(self) -> Result<(), BoundsError> {
                self.finish()
            }
        }
    };
}
sequence!(SerializeSeq, serialize_element);
sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BrokerCompletionMessage, BrokerCompletionRequest, BrokerRole};

    #[derive(Serialize)]
    struct BytePayload {
        bytes: HugeList,
    }
    struct HugeList;
    impl Serialize for HugeList {
        fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let _sequence = serializer.serialize_seq(Some(64 * 1024 * 1024))?;
            panic!("oversized list was traversed");
        }
    }

    #[test]
    fn oversized_lists_are_refused_before_traversal() {
        assert_eq!(
            bounded(&BytePayload { bytes: HugeList }, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Oversized("bytes".into()))
        );
    }

    #[derive(Serialize)]
    struct Named {
        id: String,
        key: String,
        note: String,
    }

    #[test]
    fn identifier_fields_are_short_and_nonempty_while_other_text_gets_4096_bytes() {
        let ok = Named {
            id: "a".repeat(128),
            key: "k".into(),
            note: "n".repeat(4096),
        };
        assert_eq!(bounded(&ok, MAX_PAYLOAD_BYTES), Ok(()));
        let long_id = Named {
            id: "a".repeat(129),
            ..ok
        };
        assert_eq!(
            bounded(&long_id, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Oversized("id".into()))
        );
        let empty_key = Named {
            id: "a".into(),
            key: String::new(),
            note: String::new(),
        };
        assert_eq!(
            bounded(&empty_key, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Malformed("empty key".into()))
        );
        let long_note = Named {
            id: "a".into(),
            key: "k".into(),
            note: "n".repeat(4097),
        };
        assert_eq!(
            bounded(&long_note, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Oversized("note".into()))
        );
    }

    #[test]
    fn completion_text_gets_the_content_ceiling_and_message_count_is_capped() {
        let mut request = BrokerCompletionRequest {
            system: Some("s".repeat(512 * 1024)),
            messages: vec![BrokerCompletionMessage {
                role: BrokerRole::User,
                text: "t".repeat(256 * 1024),
            }],
            max_output_tokens: 1,
        };
        assert_eq!(bounded(&request, MAX_PAYLOAD_BYTES), Ok(()));
        request.messages = (0..65)
            .map(|_| BrokerCompletionMessage {
                role: BrokerRole::User,
                text: String::new(),
            })
            .collect();
        assert_eq!(
            bounded(&request, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Oversized("messages".into()))
        );
    }

    #[test]
    fn aggregate_ceiling_never_exceeds_one_mebibyte() {
        #[derive(Serialize)]
        struct Body {
            body: Vec<u8>,
        }
        let body = Body {
            body: vec![0; 1024 * 1024 - 64],
        };
        assert_eq!(bounded(&body, usize::MAX), Ok(()));
        assert_eq!(
            bounded(&body, 1024),
            Err(BoundsError::Oversized("aggregate".into()))
        );
    }

    #[test]
    fn untyped_maps_nonfinite_numbers_and_deep_nesting_are_refused() {
        let map = std::collections::BTreeMap::from([("a", 1)]);
        assert!(matches!(
            bounded(&map, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Malformed(_))
        ));
        #[derive(Serialize)]
        struct Float {
            value: f64,
        }
        assert!(matches!(
            bounded(&Float { value: f64::NAN }, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Malformed(_))
        ));
        #[derive(Serialize)]
        struct Deep {
            next: Option<Box<Deep>>,
        }
        let mut deep = Deep { next: None };
        for _ in 0..70 {
            deep = Deep {
                next: Some(Box::new(deep)),
            };
        }
        assert_eq!(
            bounded(&deep, MAX_PAYLOAD_BYTES),
            Err(BoundsError::Oversized("depth".into()))
        );
    }

    #[test]
    fn identifiers_and_revisions_are_validated() {
        assert_eq!(identifier("plugin-data.v1_2"), Ok(()));
        assert_eq!(
            identifier(""),
            Err(BoundsError::Malformed("invalid identifier".into()))
        );
        assert_eq!(
            identifier("has space"),
            Err(BoundsError::Malformed("invalid identifier".into()))
        );
        assert_eq!(
            identifier(&"a".repeat(129)),
            Err(BoundsError::Oversized("identifier".into()))
        );
        assert_eq!(revision("v1"), Ok(()));
        assert_eq!(
            revision("  "),
            Err(BoundsError::Malformed("empty revision".into()))
        );
        assert_eq!(
            revision(&"r".repeat(129)),
            Err(BoundsError::Oversized("revision".into()))
        );
    }
}
