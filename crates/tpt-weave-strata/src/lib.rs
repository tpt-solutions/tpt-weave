//! FFI-safe type registry and `#[weave_export]` metadata (spec2 §4.2, Phase 21.1).
//!
//! Every type that crosses the tpt-weave boundary is classified here into an
//! [`FfiType`]. Owning or serializing types (`String`, `Vec<T>`, `Box<T>`, ...)
//! are rejected, so a `#[weave_export]` function cannot silently copy or
//! serialize its data. The same classification is used by the proc macro
//! (`tpt-weave-macros`), the code generator (`tpt-weave-bindgen`) and the
//! diagnostics in `tpt-weave doctor`.

mod attr;
mod buffer;
mod policy;
mod types;

pub use attr::{ExportAttr, ExportMeta, is_valid_ident};
pub use buffer::StrataBuffer;
pub use policy::{
    ALLOWED_CRATES, BANNED_CRATES, PolicyFinding, PolicyKind, check_banned_packages,
    check_direct_dependencies,
};
pub use types::{
    FfiType, Scalar, Violation, ViolationKind, classify_param, classify_return, classify_type,
};
