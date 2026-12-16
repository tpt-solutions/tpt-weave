//! FFI observability (spec2 §4.5, Phase 21.5).
//!
//! [`Telemetry`] owns one fixed set of atomic counters per export, created when
//! the export is registered. Recording an event is a handful of relaxed atomic
//! operations and never allocates. Snapshots, OpenTelemetry metric documents,
//! dead-code candidates and the local dashboard are built on demand, off the
//! hot path.
//!
//! The OpenTelemetry output is an OTLP/JSON `ExportMetricsServiceRequest`
//! document. This crate builds it but does not send it; a collector or a
//! scheduled job must deliver it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Who made the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// An MCP client.
    Mcp,
    /// A C ABI caller (Python, JS, Go, C/C++).
    Ffi,
}

/// How a call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// Rejected by the capability check before verification.
    SandboxDenied,
    /// Pre-condition (`requires`) failed.
    PreFailed,
    /// The function ran but its post-condition (`ensures`) failed.
    PostFailed,
    /// The function itself reported an error, or a contract could not be evaluated.
    HandlerFailed,
}

/// Counters for one export. All fields are atomics so recording needs no lock.
#[derive(Debug, Default)]
struct Counters {
    calls: AtomicU64,
    ok: AtomicU64,
    sandbox_denied: AtomicU64,
    pre_checks: AtomicU64,
    pre_failed: AtomicU64,
    post_checks: AtomicU64,
    post_failed: AtomicU64,
    handler_failed: AtomicU64,
    total_ns: AtomicU64,
    max_ns: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    mcp_calls: AtomicU64,
    mcp_failed: AtomicU64,
    ffi_calls: AtomicU64,
    ffi_failed: AtomicU64,
}

/// Per-export telemetry registry.
#[derive(Debug, Default)]
pub struct Telemetry {
    names: Vec<String>,
    index: HashMap<String, usize>,
    counters: Vec<Counters>,
}

impl Telemetry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an export and returns its slot. Registering twice returns the same slot.
    pub fn register(&mut self, name: &str) -> usize {
        if let Some(slot) = self.index.get(name) {
            return *slot;
        }
        let slot = self.names.len();
        self.names.push(name.to_string());
        self.index.insert(name.to_string(), slot);
        self.counters.push(Counters::default());
        slot
    }

    /// The slot for `name`, if registered.
    pub fn slot(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    /// Records one finished call. Allocation-free; `slot` must come from [`register`](Self::register).
    pub fn record(
        &self,
        slot: usize,
        origin: Origin,
        outcome: Outcome,
        elapsed: Duration,
        bytes_in: u64,
        bytes_out: u64,
    ) {
        let Some(c) = self.counters.get(slot) else {
            return;
        };
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let relaxed = Ordering::Relaxed;
        c.calls.fetch_add(1, relaxed);
        c.total_ns.fetch_add(ns, relaxed);
        c.max_ns.fetch_max(ns, relaxed);
        c.bytes_in.fetch_add(bytes_in, relaxed);
        c.bytes_out.fetch_add(bytes_out, relaxed);
        let failed = outcome != Outcome::Ok;
        match origin {
            Origin::Mcp => {
                c.mcp_calls.fetch_add(1, relaxed);
                if failed {
                    c.mcp_failed.fetch_add(1, relaxed);
                }
            }
            Origin::Ffi => {
                c.ffi_calls.fetch_add(1, relaxed);
                if failed {
                    c.ffi_failed.fetch_add(1, relaxed);
                }
            }
        }
        match outcome {
            Outcome::Ok => {
                c.ok.fetch_add(1, relaxed);
            }
            Outcome::SandboxDenied => {
                c.sandbox_denied.fetch_add(1, relaxed);
            }
            Outcome::PreFailed => {
                c.pre_checks.fetch_add(1, relaxed);
                c.pre_failed.fetch_add(1, relaxed);
            }
            Outcome::PostFailed => {
                c.pre_checks.fetch_add(1, relaxed);
                c.post_checks.fetch_add(1, relaxed);
                c.post_failed.fetch_add(1, relaxed);
            }
            Outcome::HandlerFailed => {
                // The pre-condition passed before the function failed.
                c.pre_checks.fetch_add(1, relaxed);
                c.handler_failed.fetch_add(1, relaxed);
            }
        }
        if matches!(outcome, Outcome::Ok) {
            c.pre_checks.fetch_add(1, relaxed);
            c.post_checks.fetch_add(1, relaxed);
        }
    }

    /// A consistent-enough copy of all counters (each field is read atomically).
    pub fn snapshot(&self) -> Snapshot {
        let exports = self
            .names
            .iter()
            .zip(&self.counters)
            .map(|(name, c)| {
                let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
                ExportSnapshot {
                    name: name.clone(),
                    calls: load(&c.calls),
                    ok: load(&c.ok),
                    sandbox_denied: load(&c.sandbox_denied),
                    pre_checks: load(&c.pre_checks),
                    pre_failed: load(&c.pre_failed),
                    post_checks: load(&c.post_checks),
                    post_failed: load(&c.post_failed),
                    handler_failed: load(&c.handler_failed),
                    total_ns: load(&c.total_ns),
                    max_ns: load(&c.max_ns),
                    bytes_in: load(&c.bytes_in),
                    bytes_out: load(&c.bytes_out),
                    mcp_calls: load(&c.mcp_calls),
                    mcp_failed: load(&c.mcp_failed),
                    ffi_calls: load(&c.ffi_calls),
                    ffi_failed: load(&c.ffi_failed),
                }
            })
            .collect();
        Snapshot { exports }
    }
}

/// Counters for one export at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSnapshot {
    pub name: String,
    pub calls: u64,
    pub ok: u64,
    pub sandbox_denied: u64,
    pub pre_checks: u64,
    pub pre_failed: u64,
    pub post_checks: u64,
    pub post_failed: u64,
    pub handler_failed: u64,
    pub total_ns: u64,
    pub max_ns: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub mcp_calls: u64,
    pub mcp_failed: u64,
    pub ffi_calls: u64,
    pub ffi_failed: u64,
}

impl ExportSnapshot {
    /// Fraction of contract checks that passed, or `None` before any check.
    pub fn invariant_pass_rate(&self) -> Option<f64> {
        let checks = self.pre_checks + self.post_checks;
        if checks == 0 {
            return None;
        }
        let failed = self.pre_failed + self.post_failed;
        Some((checks - failed) as f64 / checks as f64)
    }

    /// Fraction of calls from `origin` that failed, or `None` before any call.
    pub fn failure_rate(&self, origin: Origin) -> Option<f64> {
        let (calls, failed) = match origin {
            Origin::Mcp => (self.mcp_calls, self.mcp_failed),
            Origin::Ffi => (self.ffi_calls, self.ffi_failed),
        };
        (calls > 0).then(|| failed as f64 / calls as f64)
    }

    /// Mean latency in nanoseconds, or `None` before any call.
    pub fn mean_ns(&self) -> Option<u64> {
        (self.calls > 0).then(|| self.total_ns / self.calls)
    }
}

/// All export counters at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub exports: Vec<ExportSnapshot>,
}

impl Snapshot {
    /// Exports that were registered but never called: candidates for dead code.
    pub fn dead_code_candidates(&self) -> Vec<&str> {
        self.exports
            .iter()
            .filter(|export| export.calls == 0)
            .map(|export| export.name.as_str())
            .collect()
    }

    /// OpenTelemetry metrics as an OTLP/JSON `ExportMetricsServiceRequest`.
    pub fn to_otlp_json(&self, service_name: &str) -> Value {
        let mut metrics = Vec::new();
        let mut add = |name: &str, unit: &str, pick: &dyn Fn(&ExportSnapshot) -> u64| {
            let points: Vec<Value> = self
                .exports
                .iter()
                .map(|export| {
                    json!({
                        "asInt": pick(export).to_string(),
                        "timeUnixNano": "0",
                        "attributes": [
                            {"key": "tpt_weave.export", "value": {"stringValue": export.name}}
                        ],
                    })
                })
                .collect();
            metrics.push(json!({
                "name": name,
                "unit": unit,
                "sum": {
                    "dataPoints": points,
                    "aggregationTemporality": 2,
                    "isMonotonic": true,
                },
            }));
        };
        add("tpt_weave.ffi.calls", "{call}", &|e| e.calls);
        add("tpt_weave.ffi.sandbox_denied", "{call}", &|e| {
            e.sandbox_denied
        });
        add("tpt_weave.invariant.failed", "{check}", &|e| {
            e.pre_failed + e.post_failed
        });
        add("tpt_weave.ffi.latency_total", "ns", &|e| e.total_ns);
        add("tpt_weave.ffi.bytes_in", "By", &|e| e.bytes_in);
        add("tpt_weave.ffi.bytes_out", "By", &|e| e.bytes_out);
        json!({
            "resourceMetrics": [{
                "resource": {"attributes": [
                    {"key": "service.name", "value": {"stringValue": service_name}}
                ]},
                "scopeMetrics": [{
                    "scope": {"name": "tpt-weave-telemetry"},
                    "metrics": metrics,
                }],
            }]
        })
    }

    /// A self-contained HTML table for the local tpt-weave dashboard.
    pub fn to_dashboard_html(&self) -> String {
        let mut rows = String::new();
        for export in &self.exports {
            let mean = export
                .mean_ns()
                .map_or("-".to_string(), |ns| format!("{:.3} ms", ns as f64 / 1e6));
            let pass = export
                .invariant_pass_rate()
                .map_or("-".to_string(), |rate| format!("{:.1}%", rate * 100.0));
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                escape_html(&export.name),
                export.calls,
                export.sandbox_denied,
                export.pre_failed + export.post_failed,
                pass,
                mean,
                format_bytes(export.bytes_in + export.bytes_out),
            ));
        }
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>tpt-weave FFI telemetry</title>\n\
             <style>body{{font-family:system-ui,sans-serif;margin:2rem}}table{{border-collapse:collapse}}\
             td,th{{border:1px solid #ccc;padding:.4rem .7rem;text-align:right}}td:first-child,th:first-child{{text-align:left}}</style>\n\
             </head><body><h1>FFI telemetry</h1>\n<table>\n<tr><th>export</th><th>calls</th><th>denied</th>\
             <th>invariant failures</th><th>pass rate</th><th>mean latency</th><th>bytes moved</th></tr>\n{rows}</table>\n</body></html>\n"
        )
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_outcomes_and_rates() {
        let mut telemetry = Telemetry::new();
        let slot = telemetry.register("geo_load_cog");
        let unused = telemetry.register("math_checksum");
        assert_eq!(telemetry.register("geo_load_cog"), slot);
        telemetry.record(
            slot,
            Origin::Ffi,
            Outcome::Ok,
            Duration::from_micros(10),
            4,
            8,
        );
        telemetry.record(
            slot,
            Origin::Mcp,
            Outcome::PreFailed,
            Duration::from_micros(2),
            0,
            0,
        );
        telemetry.record(
            slot,
            Origin::Mcp,
            Outcome::SandboxDenied,
            Duration::from_micros(1),
            0,
            0,
        );

        let snapshot = telemetry.snapshot();
        let geo = &snapshot.exports[slot];
        assert_eq!(geo.calls, 3);
        assert_eq!(geo.pre_failed, 1);
        assert_eq!(geo.sandbox_denied, 1);
        assert_eq!(geo.bytes_in, 4);
        assert_eq!(geo.failure_rate(Origin::Mcp), Some(1.0));
        assert_eq!(geo.failure_rate(Origin::Ffi), Some(0.0));
        assert_eq!(snapshot.dead_code_candidates(), vec!["math_checksum"]);
        assert_eq!(snapshot.exports[unused].calls, 0);
        assert!(
            snapshot
                .to_otlp_json("test")
                .to_string()
                .contains("tpt_weave.ffi.calls")
        );
        assert!(snapshot.to_dashboard_html().contains("geo_load_cog"));
    }

    #[test]
    fn pass_rate_counts_pre_and_post_checks() {
        let mut telemetry = Telemetry::new();
        let slot = telemetry.register("f");
        telemetry.record(slot, Origin::Ffi, Outcome::Ok, Duration::ZERO, 0, 0);
        telemetry.record(slot, Origin::Ffi, Outcome::PostFailed, Duration::ZERO, 0, 0);
        let export = &telemetry.snapshot().exports[slot];
        // 2 pre checks + 2 post checks, 1 post failure => 3 of 4 passed.
        assert_eq!(export.invariant_pass_rate(), Some(0.75));
    }
}
