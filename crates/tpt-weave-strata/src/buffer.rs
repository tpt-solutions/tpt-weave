//! The zero-copy buffer layout that crosses the boundary.

/// A borrowed, non-owning view of bytes in tpt-strata memory.
///
/// `#[repr(C)]` so the same layout is used by the generated C header
/// (`TpttStrataBuffer`). The view never owns its memory: the producer keeps the
/// allocation alive for as long as the consumer holds the view.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrataBuffer {
    pub ptr: *const u8,
    pub len: usize,
}

// SAFETY: a `StrataBuffer` is a plain (pointer, length) pair. Sending it between
// threads does not access the memory; dereferencing it is an explicit unsafe act.
unsafe impl Send for StrataBuffer {}
// SAFETY: as above; shared references only copy the pair.
unsafe impl Sync for StrataBuffer {}

impl StrataBuffer {
    /// An empty view (dangling but never dereferenced because `len == 0`).
    pub const fn empty() -> Self {
        Self {
            ptr: std::ptr::NonNull::<u8>::dangling().as_ptr() as *const u8,
            len: 0,
        }
    }

    /// Wraps a slice without copying it.
    ///
    /// The caller must keep `bytes` alive for as long as the returned view is used.
    pub fn from_slice(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// Wraps a `'static` slice without copying it.
    pub const fn from_static(bytes: &'static [u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// Reads the viewed bytes.
    ///
    /// # Safety
    /// `ptr` must be valid for `len` reads for the chosen lifetime `'a`, and the
    /// memory must not be mutated while the slice is alive.
    pub unsafe fn as_slice<'a>(&self) -> &'a [u8] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: guaranteed by the caller.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}
