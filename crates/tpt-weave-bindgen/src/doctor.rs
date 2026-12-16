//! `tpt-weave doctor` FFI checks (spec2 §4.6, Phase 21.6) and the dependency policy (spec2 §7).

use std::path::Path;

use serde_json::Value;
use tpt_weave_graph::RepositoryGraph;
use tpt_weave_strata::{PolicyFinding, check_banned_packages, check_direct_dependencies};

use crate::codegen::expected_fingerprints;
use crate::{ExportSpec, extract};

/// The result of one check, ready for the doctor report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub check: &'static str,
    pub ok: bool,
    pub detail: String,
    /// Exit code to surface when the check fails (3 not found, 4 stale, 1 other).
    pub exit_code: i32,
}

impl Finding {
    fn pass(check: &'static str, detail: impl Into<String>) -> Self {
        Self {
            check,
            ok: true,
            detail: detail.into(),
            exit_code: 0,
        }
    }

    fn fail(check: &'static str, detail: impl Into<String>, exit_code: i32) -> Self {
        Self {
            check,
            ok: false,
            detail: detail.into(),
            exit_code,
        }
    }
}

/// Validates the FFI ecosystem against the generated output in `out_dir`:
/// every export is valid, present in the manifest, and its generated schema
/// still matches the Rust signature.
pub fn doctor_findings(graph: &RepositoryGraph, root: &Path) -> Vec<Finding> {
    let extraction = extract(graph, root);
    let state_dir = root.join(crate::STATE_DIR);
    let mut findings = Vec::new();

    if extraction.diagnostics.is_empty() {
        findings.push(Finding::pass(
            "ffi-types",
            format!(
                "{} export(s) pass the zero-copy type policy",
                extraction.exports.len()
            ),
        ));
    } else {
        let detail = extraction
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        findings.push(Finding::fail("ffi-types", detail, 1));
    }

    if extraction.exports.is_empty() {
        return findings;
    }

    let manifest_path = state_dir.join("manifest.json");
    let manifest: Value = match std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        Some(value) => value,
        None => {
            findings.push(Finding::fail(
                "ffi-manifest",
                format!(
                    "missing or unreadable {}; run `tpt-weave bindgen`",
                    manifest_path.display()
                ),
                3,
            ));
            return findings;
        }
    };
    let out_dir = manifest
        .get("out")
        .and_then(Value::as_str)
        .map(|out| root.join(out))
        .unwrap_or_else(|| root.to_path_buf());
    let header = out_dir.join("tpt_weave_exports.h");
    if !header.exists() {
        findings.push(Finding::fail(
            "ffi-manifest",
            format!(
                "C header {} is missing; re-run `tpt-weave bindgen`",
                header.display()
            ),
            4,
        ));
    }
    let entries: Vec<&Value> = manifest
        .get("exports")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();

    let mut missing = Vec::new();
    let mut drifted = Vec::new();
    for export in &extraction.exports {
        match find_entry(&entries, export) {
            None => missing.push(format!("{}::{}", export.package, export.name)),
            Some(entry) => {
                let (fingerprint, prototype) = expected_fingerprints(export);
                let recorded_fingerprint = entry.get("mcp_fnv").and_then(Value::as_str);
                let recorded_prototype = entry.get("c_prototype").and_then(Value::as_str);
                if recorded_fingerprint != Some(fingerprint.as_str())
                    || recorded_prototype != Some(prototype.as_str())
                {
                    drifted.push(format!(
                        "{} (MCP schema out of sync with the Rust signature)",
                        export.tool_name()
                    ));
                }
            }
        }
    }
    let stale: Vec<String> = entries
        .iter()
        .filter(|entry| {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let package = entry
                .get("package")
                .and_then(Value::as_str)
                .unwrap_or_default();
            !extraction
                .exports
                .iter()
                .any(|export| export.name == name && export.package == package)
        })
        .filter_map(|entry| {
            entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();

    if missing.is_empty() && stale.is_empty() {
        findings.push(Finding::pass(
            "ffi-manifest",
            format!(
                "{} export(s) recorded in the C header manifest",
                extraction.exports.len()
            ),
        ));
    } else {
        let mut parts = Vec::new();
        if !missing.is_empty() {
            parts.push(format!(
                "missing from the C header manifest: {}",
                missing.join(", ")
            ));
        }
        if !stale.is_empty() {
            parts.push(format!(
                "manifest lists removed exports: {}",
                stale.join(", ")
            ));
        }
        parts.push("re-run `tpt-weave bindgen`".to_string());
        findings.push(Finding::fail("ffi-manifest", parts.join("; "), 4));
    }

    if drifted.is_empty() {
        findings.push(Finding::pass(
            "ffi-schema",
            "generated MCP schemas and C prototypes match the Rust signatures",
        ));
    } else {
        findings.push(Finding::fail(
            "ffi-schema",
            format!("{}; re-run `tpt-weave bindgen`", drifted.join("; ")),
            4,
        ));
    }
    findings
}

fn find_entry<'a>(entries: &[&'a Value], export: &ExportSpec) -> Option<&'a Value> {
    entries.iter().copied().find(|entry| {
        entry.get("name").and_then(Value::as_str) == Some(export.name.as_str())
            && entry.get("package").and_then(Value::as_str) == Some(export.package.as_str())
    })
}

/// Dependency policy (spec2 §7): no banned packages in `Cargo.lock`, and every
/// direct third-party dependency on the allowed list.
pub fn policy_findings(root: &Path, graph: &RepositoryGraph) -> Vec<Finding> {
    let mut findings = Vec::new();

    let lock_path = root.join("Cargo.lock");
    match std::fs::read_to_string(&lock_path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
    {
        Some(lock) => {
            let names: Vec<String> = lock
                .get("package")
                .and_then(toml::Value::as_array)
                .map(|packages| {
                    packages
                        .iter()
                        .filter_map(|p| p.get("name").and_then(toml::Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let banned = check_banned_packages(names.iter().map(String::as_str));
            if banned.is_empty() {
                findings.push(Finding::pass(
                    "deps-banned",
                    format!("no banned packages among {} locked packages", names.len()),
                ));
            } else {
                findings.push(Finding::fail("deps-banned", describe(&banned), 1));
            }
        }
        None if !lock_path.exists() => {
            findings.push(Finding::pass("deps-banned", "no Cargo.lock (skipped)"))
        }
        None => findings.push(Finding::fail(
            "deps-banned",
            format!("cannot read {}", lock_path.display()),
            3,
        )),
    }

    let mut direct: Vec<String> = Vec::new();
    for krate in &graph.crates {
        let Some(table) = std::fs::read_to_string(&krate.manifest_path)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
        else {
            continue;
        };
        let Some(deps) = table.get("dependencies").and_then(toml::Value::as_table) else {
            continue;
        };
        for (name, spec) in deps {
            let internal = spec.get("path").is_some() || name.starts_with("tpt-");
            if !internal {
                direct.push(name.clone());
            }
        }
    }
    direct.sort();
    direct.dedup();
    let not_allowed = check_direct_dependencies(direct.iter().map(String::as_str));
    if not_allowed.is_empty() {
        findings.push(Finding::pass(
            "deps-allowed",
            format!(
                "all {} direct third-party dependencies are allowed",
                direct.len()
            ),
        ));
    } else {
        findings.push(Finding::fail(
            "deps-allowed",
            format!(
                "{}; extend the allowlist in tpt-weave-strata or remove them",
                describe(&not_allowed)
            ),
            1,
        ));
    }
    findings
}

fn describe(findings: &[PolicyFinding]) -> String {
    findings
        .iter()
        .map(|finding| format!("{} ({:?})", finding.package, finding.kind))
        .collect::<Vec<_>>()
        .join(", ")
}
