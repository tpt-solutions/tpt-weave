//! Dependency policy: the "No Apache" mandate and the allowed-category list (spec2 §7).

use serde::{Deserialize, Serialize};

/// Packages that may never appear in the dependency graph.
pub const BANNED_CRATES: &[&str] = &["arrow", "arrow2", "parquet", "datafusion"];

/// Direct dependencies permitted by spec2 §7 plus the crates the workspace
/// already uses. Anything else needs an explicit policy change.
pub const ALLOWED_CRATES: &[&str] = &[
    // spec2 §7 allowed categories
    "zerocopy",
    "bytemuck",
    "rkyv",
    "libc",
    "pyo3",
    "napi",
    "napi-derive",
    "wasm-bindgen",
    "askama",
    "syn",
    "quote",
    "proc-macro2",
    "tokio",
    "tracing",
    "opentelemetry",
    "rmcp",
    "axum",
    "tokio-tungstenite",
    // already used by the workspace
    "serde",
    "serde_json",
    "toml",
    "reqwest",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyKind {
    /// A banned package is present.
    Banned,
    /// A direct dependency is outside the allowed list.
    NotAllowed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFinding {
    pub package: String,
    pub kind: PolicyKind,
}

/// Reports banned packages among `packages` (for example every name in `Cargo.lock`).
pub fn check_banned_packages<'a>(
    packages: impl IntoIterator<Item = &'a str>,
) -> Vec<PolicyFinding> {
    let mut findings: Vec<PolicyFinding> = packages
        .into_iter()
        .filter(|name| BANNED_CRATES.contains(name))
        .map(|name| PolicyFinding {
            package: name.to_string(),
            kind: PolicyKind::Banned,
        })
        .collect();
    findings.sort_by(|a, b| a.package.cmp(&b.package));
    findings.dedup();
    findings
}

/// Reports direct third-party dependencies that are not on [`ALLOWED_CRATES`].
/// Workspace-internal (`tpt-*`) dependencies must be filtered out by the caller.
pub fn check_direct_dependencies<'a>(
    dependencies: impl IntoIterator<Item = &'a str>,
) -> Vec<PolicyFinding> {
    let mut findings: Vec<PolicyFinding> = dependencies
        .into_iter()
        .filter(|name| !ALLOWED_CRATES.contains(name) && !BANNED_CRATES.contains(name))
        .map(|name| PolicyFinding {
            package: name.to_string(),
            kind: PolicyKind::NotAllowed,
        })
        .collect();
    findings.sort_by(|a, b| a.package.cmp(&b.package));
    findings.dedup();
    findings
}
