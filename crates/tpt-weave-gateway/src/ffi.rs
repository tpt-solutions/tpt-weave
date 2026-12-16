//! Raw-pointer helpers used by the generated C ABI shims.
//!
//! Every helper returns a status code on failure so a shim can `return` it
//! directly. Null pointers with a zero length are accepted as empty input.

use crate::status;

/// Reads a capability token from `ptr`/`len`.
///
/// # Safety
/// `ptr` must be valid for `len` bytes for the duration of the call, or null with `len == 0`.
pub unsafe fn token<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    unsafe { str_arg(ptr, len, status::ERR_TOKEN) }
}

/// Reads a UTF-8 string argument from `ptr`/`len`.
///
/// # Safety
/// As for [`token`].
pub unsafe fn str_arg<'a>(ptr: *const u8, len: usize, code: i32) -> Result<&'a str, i32> {
    let bytes = unsafe { bytes_arg(ptr, len, code)? };
    std::str::from_utf8(bytes).map_err(|_| code)
}

/// Reads a byte-slice argument from `ptr`/`len`.
///
/// # Safety
/// As for [`token`].
pub unsafe fn bytes_arg<'a>(ptr: *const u8, len: usize, code: i32) -> Result<&'a [u8], i32> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(code);
    }
    // SAFETY: the caller guarantees `ptr` is valid for `len` bytes.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// Writes an output value. Null `out` is an input error.
///
/// # Safety
/// `out` must be valid for writes of `T`, or null.
pub unsafe fn write_out<T>(out: *mut T, value: T) -> i32 {
    if out.is_null() {
        return status::ERR_INPUT;
    }
    // SAFETY: the caller guarantees `out` is writable.
    unsafe { out.write(value) };
    status::OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_with_zero_length_is_empty() {
        let text = unsafe { str_arg(std::ptr::null(), 0, status::ERR_INPUT) };
        assert_eq!(text, Ok(""));
    }

    #[test]
    fn null_with_length_is_rejected() {
        let text = unsafe { str_arg(std::ptr::null(), 3, status::ERR_INPUT) };
        assert_eq!(text, Err(status::ERR_INPUT));
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        let bytes = [0xffu8, 0xfe];
        let text = unsafe { str_arg(bytes.as_ptr(), bytes.len(), status::ERR_INPUT) };
        assert_eq!(text, Err(status::ERR_INPUT));
    }
}
