//! Pilot host for the tpt-weave FFI gateway (spec2 §8, Phase 21.7).
//!
//! Three exports stand in for the spec's pilot repositories (tpt-gis,
//! tpt-kinetix, tpt-solver), which are not present in this workspace. The
//! generated shim lives in `ffi/` and is pulled in with `#[path]`.

use tpt_weave_strata::StrataBuffer;

/// The generated C ABI and gateway registration (written by `tpt-weave bindgen`).
#[rustfmt::skip]
#[path = "../ffi/tpt_weave_ffi.rs"]
pub mod tpt_weave_ffi;

pub mod geo {
    use super::StrataBuffer;

    static COG: &[u8] = b"COG!";

    /// Load a Cloud-Optimized GeoTIFF with zero-copy memory mapping.
    #[tpt_weave_macros::weave_export(
        domain = "geo",
        capability = "load_cog",
        description = "Load a Cloud-Optimized GeoTIFF with zero-copy memory mapping",
        requires = "path.is_valid()",
        ensures = "result.len() > 0"
    )]
    pub fn load_cog(path: &str) -> StrataBuffer {
        let _ = path;
        StrataBuffer::from_static(COG)
    }
}

pub mod math {
    /// Adler-32 checksum of a byte buffer.
    #[tpt_weave_macros::weave_export(
        domain = "math",
        capability = "checksum",
        description = "Adler-32 checksum of a byte buffer"
    )]
    pub fn checksum(data: &[u8]) -> u32 {
        const MOD: u32 = 65_521;
        let (mut a, mut b) = (1u32, 0u32);
        for byte in data {
            a = (a + u32::from(*byte)) % MOD;
            b = (b + a) % MOD;
        }
        (b << 16) | a
    }
}

pub mod solver {
    /// Clamp one integration step into `[min, max]`.
    #[tpt_weave_macros::weave_export(
        domain = "solver",
        capability = "clamp_step",
        description = "Clamp one integration step into [min, max]",
        requires = "max <= 1000.0 && min >= -1000.0",
        ensures = "result >= min && result <= max"
    )]
    pub fn clamp_step(step: f64, min: f64, max: f64) -> f64 {
        step.max(min).min(max)
    }
}

/// Host-only helper: issues a capability token for `grants` (comma-separated
/// `domain:action`) into `out`, and writes the token length to `out_len`.
///
/// This is not generated and is not a binding. The host application decides
/// who receives which grants; do not expose this to untrusted callers.
///
/// # Safety
/// Pointers must be valid for their stated lengths; `out_len` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pilot_issue_token(
    subject_ptr: *const u8,
    subject_len: usize,
    grants_ptr: *const u8,
    grants_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    use tpt_weave_gateway::{ffi, status};
    if out_len.is_null() || out_ptr.is_null() {
        return status::ERR_INPUT;
    }
    unsafe {
        let subject = match ffi::str_arg(subject_ptr, subject_len, status::ERR_INPUT) {
            Ok(value) => value,
            Err(code) => return code,
        };
        let grants = match ffi::str_arg(grants_ptr, grants_len, status::ERR_INPUT) {
            Ok(value) => value,
            Err(code) => return code,
        };
        let list: Vec<&str> = grants
            .split(',')
            .map(str::trim)
            .filter(|grant| !grant.is_empty())
            .collect();
        let token = match tpt_weave_ffi::gateway().sandbox().issue(subject, list) {
            Ok(token) => token,
            Err(_) => return status::ERR_INPUT,
        };
        if token.len() > out_cap {
            return status::ERR_INPUT;
        }
        std::ptr::copy_nonoverlapping(token.as_ptr(), out_ptr, token.len());
        *out_len = token.len();
    }
    status::OK
}

#[cfg(test)]
mod tests {
    use super::StrataBuffer;
    use super::tpt_weave_ffi::{self, tpt_geo_load_cog, tpt_math_checksum, tpt_solver_clamp_step};
    use tpt_weave_gateway::status;

    fn token(grants: &[&str]) -> String {
        tpt_weave_ffi::gateway()
            .sandbox()
            .issue("test", grants.iter().copied())
            .unwrap()
    }

    #[test]
    fn geo_load_cog_returns_zero_copy_view_through_the_c_abi() {
        let token = token(&["geo:load_cog"]);
        let path = "satellite.tif";
        let mut out = StrataBuffer::empty();
        let code = unsafe {
            tpt_geo_load_cog(
                token.as_ptr(),
                token.len(),
                path.as_ptr(),
                path.len(),
                &mut out,
            )
        };
        assert_eq!(code, status::OK);
        assert_eq!(unsafe { out.as_slice() }, b"COG!");
    }

    #[test]
    fn precondition_and_capability_are_enforced_at_the_boundary() {
        let granted = token(&["geo:load_cog"]);
        let mut out = StrataBuffer::empty();
        let empty = "";
        let code = unsafe {
            tpt_geo_load_cog(granted.as_ptr(), granted.len(), empty.as_ptr(), 0, &mut out)
        };
        assert_eq!(code, status::ERR_PRE);

        let other = token(&["math:checksum"]);
        let path = "a.tif";
        let code = unsafe {
            tpt_geo_load_cog(
                other.as_ptr(),
                other.len(),
                path.as_ptr(),
                path.len(),
                &mut out,
            )
        };
        assert_eq!(code, status::ERR_DENIED);

        let bogus = "wt_0000";
        let code = unsafe {
            tpt_geo_load_cog(
                bogus.as_ptr(),
                bogus.len(),
                path.as_ptr(),
                path.len(),
                &mut out,
            )
        };
        assert_eq!(code, status::ERR_TOKEN);
    }

    #[test]
    fn checksum_matches_adler32_reference() {
        let token = token(&["math:checksum"]);
        let data = b"Wikipedia";
        let mut out = 0u32;
        let code = unsafe {
            tpt_math_checksum(
                token.as_ptr(),
                token.len(),
                data.as_ptr(),
                data.len(),
                &mut out,
            )
        };
        assert_eq!(code, status::OK);
        assert_eq!(out, 0x11E6_0398);
    }

    #[test]
    fn clamp_step_contracts_hold() {
        let token = token(&["solver:clamp_step"]);
        let mut out = 0.0f64;
        let code =
            unsafe { tpt_solver_clamp_step(token.as_ptr(), token.len(), 5.0, 0.0, 2.0, &mut out) };
        assert_eq!(code, status::OK);
        assert_eq!(out, 2.0);
        let code = unsafe {
            tpt_solver_clamp_step(token.as_ptr(), token.len(), 5.0, 0.0, 5000.0, &mut out)
        };
        assert_eq!(code, status::ERR_PRE);
    }

    #[test]
    fn telemetry_records_every_outcome() {
        let token = token(&["geo:load_cog"]);
        let path = "x.tif";
        let mut out = StrataBuffer::empty();
        let _ = unsafe {
            tpt_geo_load_cog(
                token.as_ptr(),
                token.len(),
                path.as_ptr(),
                path.len(),
                &mut out,
            )
        };
        let snapshot = tpt_weave_ffi::gateway().telemetry();
        let geo = snapshot
            .exports
            .iter()
            .find(|export| export.name == "load_cog")
            .unwrap();
        assert!(geo.ffi_calls >= 1);
        assert!(geo.ok >= 1);
    }
}
