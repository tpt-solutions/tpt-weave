//! JSON helpers for MCP `tools/call`: argument decoding and result summaries.
//!
//! Generated `mcp_call` functions use these. Byte arguments are JSON arrays of
//! integers 0..=255 (the generated schema says so). Byte results are summarized
//! (length and a bounded preview) so responses stay small.

use serde_json::{Value, json};
use tpt_weave_strata::StrataBuffer;

use crate::GatewayError;

/// How many leading bytes a result summary includes.
pub const PREVIEW_BYTES: usize = 64;

fn argument<'a>(arguments: &'a Value, name: &str) -> Result<&'a Value, GatewayError> {
    arguments
        .get(name)
        .ok_or_else(|| GatewayError::Input(format!("missing argument `{name}`")))
}

fn wrong_type(name: &str, expected: &str) -> GatewayError {
    GatewayError::Input(format!("argument `{name}` must be {expected}"))
}

/// A string argument, borrowed from `arguments`.
pub fn arg_str<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, GatewayError> {
    argument(arguments, name)?
        .as_str()
        .ok_or_else(|| wrong_type(name, "a string"))
}

/// A boolean argument.
pub fn arg_bool(arguments: &Value, name: &str) -> Result<bool, GatewayError> {
    argument(arguments, name)?
        .as_bool()
        .ok_or_else(|| wrong_type(name, "a boolean"))
}

/// A signed integer argument.
pub fn arg_i64(arguments: &Value, name: &str) -> Result<i64, GatewayError> {
    argument(arguments, name)?
        .as_i64()
        .ok_or_else(|| wrong_type(name, "an integer"))
}

/// An unsigned integer argument.
pub fn arg_u64(arguments: &Value, name: &str) -> Result<u64, GatewayError> {
    argument(arguments, name)?
        .as_u64()
        .ok_or_else(|| wrong_type(name, "a non-negative integer"))
}

/// A floating-point argument (integers are accepted).
pub fn arg_f64(arguments: &Value, name: &str) -> Result<f64, GatewayError> {
    argument(arguments, name)?
        .as_f64()
        .ok_or_else(|| wrong_type(name, "a number"))
}

/// A byte argument: an array of integers 0..=255.
pub fn arg_bytes(arguments: &Value, name: &str) -> Result<Vec<u8>, GatewayError> {
    let items = argument(arguments, name)?
        .as_array()
        .ok_or_else(|| wrong_type(name, "an array of bytes (integers 0-255)"))?;
    items
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(|| wrong_type(name, "an array of bytes (integers 0-255)"))
        })
        .collect()
}

/// Summarizes a returned buffer: its length and the first [`PREVIEW_BYTES`] bytes.
///
/// # Safety
/// The buffer must point to `len` valid bytes for the duration of the call.
pub unsafe fn buffer_summary(buffer: &StrataBuffer) -> Value {
    // SAFETY: guaranteed by the caller.
    let bytes = unsafe { buffer.as_slice() };
    json!({
        "len": bytes.len(),
        "preview": bytes.iter().take(PREVIEW_BYTES).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_typed_arguments() {
        let args = json!({"s": "x", "b": true, "n": -3, "u": 7, "f": 1.5, "data": [1, 255]});
        assert_eq!(arg_str(&args, "s").unwrap(), "x");
        assert!(arg_bool(&args, "b").unwrap());
        assert_eq!(arg_i64(&args, "n").unwrap(), -3);
        assert_eq!(arg_u64(&args, "u").unwrap(), 7);
        assert_eq!(arg_f64(&args, "f").unwrap(), 1.5);
        assert_eq!(arg_bytes(&args, "data").unwrap(), vec![1, 255]);
    }

    #[test]
    fn rejects_missing_and_mistyped_arguments() {
        let args = json!({"data": [256], "n": "three"});
        assert!(matches!(
            arg_str(&args, "missing"),
            Err(GatewayError::Input(_))
        ));
        assert!(matches!(
            arg_bytes(&args, "data"),
            Err(GatewayError::Input(_))
        ));
        assert!(matches!(arg_i64(&args, "n"), Err(GatewayError::Input(_))));
    }

    #[test]
    fn summarizes_buffers_with_a_bounded_preview() {
        let bytes: Vec<u8> = (0..200).map(|i| i as u8).collect();
        let buffer = StrataBuffer::from_slice(&bytes);
        let summary = unsafe { buffer_summary(&buffer) };
        assert_eq!(summary["len"], 200);
        assert_eq!(
            summary["preview"].as_array().map(Vec::len),
            Some(PREVIEW_BYTES)
        );
    }
}
