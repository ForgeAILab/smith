//! Streaming ABI validation: never expand a guest byte list into JSON values.
//!
//! The field-keyed bounds are shared with the process extension host through
//! `smith-ext-broker`; this wrapper keeps the WASM error vocabulary.
use crate::{WasmError, WasmLimits};
use serde::Serialize;
use serde::ser;

pub(crate) fn bounded<T: Serialize>(value: &T, limits: &WasmLimits) -> Result<(), WasmError> {
    smith_ext_broker::bounded(value, limits.payload_bytes).map_err(WasmError::from)
}
impl ser::Error for WasmError {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Self::MalformedResult("protocol serialization failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Serialize)]
    struct BytePayload {
        bytes: HugeList,
    }
    struct HugeList;
    impl Serialize for HugeList {
        fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            // A length check must reject before visiting even one list element.
            let _sequence = serializer.serialize_seq(Some(64 * 1024 * 1024))?;
            panic!("oversized list was traversed");
        }
    }
    #[test]
    fn oversized_byte_lists_are_refused_before_allocating_or_traversing_elements() {
        assert!(matches!(
            bounded(&BytePayload { bytes: HugeList }, &WasmLimits::default()),
            Err(WasmError::OversizedPayload(_))
        ));
    }
}
