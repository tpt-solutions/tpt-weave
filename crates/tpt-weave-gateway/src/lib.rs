//! The execution path every exported call takes (spec2 §6).
//!
//! ```text
//! token ──▶ sandbox (capability) ──▶ requires ──▶ body ──▶ ensures ──▶ result
//!                  │                      │                  │
//!                  └──────────── telemetry (every outcome) ──┘
//! ```
//!
//! MCP clients and generated C ABI shims both go through [`Gateway::invoke`], so
//! the checks and the counters are the same for every language. A failed check
//! never runs the body (pre) and never returns the result (post).

pub mod ffi;
pub mod mcp;

use std::collections::HashMap;
use std::fmt;
use std::time::Instant;

use tpt_weave_sandbox::{Capability, SandboxError, SandboxPolicy};
pub use tpt_weave_strata::ExportMeta;
pub use tpt_weave_strata::StrataBuffer;
pub use tpt_weave_telemetry::Origin;
use tpt_weave_telemetry::{Outcome, Snapshot, Telemetry};
pub use tpt_weave_verify::{Contract, ContractKind, Counterexample, Value, VerifyError};

/// Status codes returned by every generated C ABI function.
///
/// The values are part of the generated header (`tpt_weave_exports.h`); do not renumber.
pub mod status {
    pub const OK: i32 = 0;
    pub const ERR_TOKEN: i32 = 1;
    pub const ERR_DENIED: i32 = 2;
    pub const ERR_PRE: i32 = 3;
    pub const ERR_POST: i32 = 4;
    pub const ERR_INPUT: i32 = 5;
    pub const ERR_HANDLER: i32 = 6;
    pub const ERR_UNKNOWN_EXPORT: i32 = 7;
    pub const ERR_INTERNAL: i32 = 8;
}

/// Why a call did not return a result.
#[derive(Debug)]
pub enum GatewayError {
    UnknownExport(String),
    Sandbox(SandboxError),
    PreCondition(Counterexample),
    PostCondition(Counterexample),
    /// A contract could not be evaluated (unknown binding, type mismatch).
    Contract(String),
    /// The function itself reported an error.
    Handler(String),
    /// An argument was missing or had the wrong JSON type (MCP path).
    Input(String),
}

impl GatewayError {
    /// The C ABI status code for this error.
    pub fn status_code(&self) -> i32 {
        match self {
            GatewayError::UnknownExport(_) => status::ERR_UNKNOWN_EXPORT,
            GatewayError::Sandbox(SandboxError::UnknownToken) => status::ERR_TOKEN,
            GatewayError::Sandbox(_) => status::ERR_DENIED,
            GatewayError::PreCondition(_) => status::ERR_PRE,
            GatewayError::PostCondition(_) => status::ERR_POST,
            GatewayError::Contract(_) => status::ERR_PRE,
            GatewayError::Handler(_) => status::ERR_HANDLER,
            GatewayError::Input(_) => status::ERR_INPUT,
        }
    }

    /// The telemetry outcome for this error.
    fn outcome(&self) -> Option<Outcome> {
        Some(match self {
            GatewayError::UnknownExport(_) => return None,
            GatewayError::Sandbox(_) => Outcome::SandboxDenied,
            GatewayError::PreCondition(_) => Outcome::PreFailed,
            GatewayError::PostCondition(_) => Outcome::PostFailed,
            GatewayError::Contract(_) | GatewayError::Handler(_) => Outcome::HandlerFailed,
            // Rejected before the call started, so it is not counted.
            GatewayError::Input(_) => return None,
        })
    }

    /// A message suitable for an agent to read and act on.
    pub fn message(&self) -> String {
        match self {
            GatewayError::UnknownExport(name) => format!("no export named `{name}`"),
            GatewayError::Sandbox(error) => error.to_string(),
            GatewayError::PreCondition(counter) | GatewayError::PostCondition(counter) => {
                let bindings: Vec<String> = counter
                    .bindings
                    .iter()
                    .map(|(name, value)| format!("{name} = {value}"))
                    .collect();
                format!(
                    "{} violated: `{}` failed at `{}` (bindings: {})",
                    match counter.kind {
                        ContractKind::Pre => "requires",
                        ContractKind::Post => "ensures",
                    },
                    counter.expression,
                    counter.failing_clause,
                    bindings.join(", ")
                )
            }
            GatewayError::Contract(message)
            | GatewayError::Handler(message)
            | GatewayError::Input(message) => message.clone(),
        }
    }
}

impl fmt::Display for GatewayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for GatewayError {}

/// One registered export with its parsed contracts.
#[derive(Debug)]
struct Registered {
    meta: ExportMeta,
    capability: Capability,
    requires: Option<Contract>,
    ensures: Option<Contract>,
    slot: usize,
}

/// The gateway for one host process.
#[derive(Debug, Default)]
pub struct Gateway {
    sandbox: SandboxPolicy,
    telemetry: Telemetry,
    exports: HashMap<&'static str, Registered>,
}

impl Gateway {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an export. Fails if its capability or contracts are malformed.
    pub fn register(&mut self, meta: ExportMeta) -> Result<(), GatewayError> {
        let capability =
            Capability::parse(&meta.required_capability()).map_err(GatewayError::Sandbox)?;
        let parse = |source: Option<&str>| -> Result<Option<Contract>, GatewayError> {
            source
                .map(|text| {
                    Contract::parse(text)
                        .map_err(|error| GatewayError::Contract(format!("{}: {error}", meta.name)))
                })
                .transpose()
        };
        let requires = parse(meta.requires)?;
        let ensures = parse(meta.ensures)?;
        let slot = self.telemetry.register(meta.name);
        self.exports.insert(
            meta.name,
            Registered {
                meta,
                capability,
                requires,
                ensures,
                slot,
            },
        );
        Ok(())
    }

    /// The token registry. Issue and revoke tokens here.
    pub fn sandbox(&self) -> &SandboxPolicy {
        &self.sandbox
    }

    /// Metadata of a registered export.
    pub fn meta(&self, name: &str) -> Option<&ExportMeta> {
        self.exports.get(name).map(|export| &export.meta)
    }

    /// Current telemetry counters.
    pub fn telemetry(&self) -> Snapshot {
        self.telemetry.snapshot()
    }

    /// Runs one call through the full pipeline.
    ///
    /// * `inputs` are the named arguments, used by `requires` and by `ensures`.
    /// * `body` is the underlying function.
    /// * `result_view` exposes the result to `ensures` as `result`; return `None`
    ///   for functions with no result.
    pub fn invoke<T>(
        &self,
        token: &str,
        export: &str,
        origin: Origin,
        inputs: &[(&str, Value<'_>)],
        body: impl FnOnce() -> Result<T, String>,
        result_view: impl for<'r> Fn(&'r T) -> Option<Value<'r>>,
    ) -> Result<T, GatewayError> {
        let registered = self
            .exports
            .get(export)
            .ok_or_else(|| GatewayError::UnknownExport(export.to_string()))?;
        let started = Instant::now();
        let bytes_in = input_bytes(inputs);
        let record = |outcome: Outcome, bytes_out: u64| {
            self.telemetry.record(
                registered.slot,
                origin,
                outcome,
                started.elapsed(),
                bytes_in,
                bytes_out,
            );
        };
        let fail = |error: GatewayError| {
            if let Some(outcome) = error.outcome() {
                record(outcome, 0);
            }
            error
        };

        // 1. Capability check before anything else runs.
        if let Err(error) = self.sandbox.authorize(token, &registered.capability) {
            return Err(fail(GatewayError::Sandbox(error)));
        }

        // 2. Pre-condition.
        if let Some(contract) = &registered.requires {
            match contract.check(ContractKind::Pre, inputs) {
                Ok(()) => {}
                Err(VerifyError::Violated(counter)) => {
                    return Err(fail(GatewayError::PreCondition(*counter)));
                }
                Err(error) => return Err(fail(GatewayError::Contract(error.to_string()))),
            }
        }

        // 3. The function itself.
        let value = match body() {
            Ok(value) => value,
            Err(message) => return Err(fail(GatewayError::Handler(message))),
        };

        // 4. Post-condition, checked before the result is released.
        let mut bytes_out = 0;
        if let Some(contract) = &registered.ensures {
            let mut bindings: Vec<(&str, Value<'_>)> = inputs.to_vec();
            if let Some(result) = result_view(&value) {
                bytes_out = value_bytes(&result);
                bindings.push(("result", result));
            }
            match contract.check(ContractKind::Post, &bindings) {
                Ok(()) => {}
                Err(VerifyError::Violated(counter)) => {
                    return Err(fail(GatewayError::PostCondition(*counter)));
                }
                Err(error) => return Err(fail(GatewayError::Contract(error.to_string()))),
            }
        } else if let Some(result) = result_view(&value) {
            bytes_out = value_bytes(&result);
        }

        record(Outcome::Ok, bytes_out);
        Ok(value)
    }
}

fn value_bytes(value: &Value<'_>) -> u64 {
    match value {
        Value::Str(text) => text.len() as u64,
        Value::Bytes(bytes) => bytes.len() as u64,
        _ => 8,
    }
}

fn input_bytes(inputs: &[(&str, Value<'_>)]) -> u64 {
    inputs.iter().map(|(_, value)| value_bytes(value)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: ExportMeta = ExportMeta {
        name: "load_cog",
        domain: "geo",
        capability: "load_cog",
        description: "test export",
        requires: Some("path.is_valid()"),
        ensures: Some("result.len() > 0"),
    };

    static DATA: [u8; 4] = *b"COG!";

    fn gateway_with_token(grants: &[&str]) -> (Gateway, String) {
        let mut gateway = Gateway::new();
        gateway.register(META).unwrap();
        let token = gateway
            .sandbox()
            .issue("test", grants.iter().copied())
            .unwrap();
        (gateway, token)
    }

    #[test]
    fn successful_call_runs_all_stages_and_records_ok() {
        let (gateway, token) = gateway_with_token(&["geo:load_cog"]);
        let inputs = [("path", Value::Str("satellite.tif"))];
        let result = gateway
            .invoke(
                &token,
                "load_cog",
                Origin::Mcp,
                &inputs,
                || Ok(&DATA[..]),
                |r| Some(Value::Bytes(r)),
            )
            .unwrap();
        assert_eq!(result, &DATA[..]);
        let snapshot = gateway.telemetry();
        assert_eq!(snapshot.exports[0].ok, 1);
        assert_eq!(snapshot.exports[0].mcp_calls, 1);
    }

    #[test]
    fn denied_token_never_reaches_the_body() {
        let (gateway, _token) = gateway_with_token(&["geo:other"]);
        let other = gateway.sandbox().issue("agent", ["geo:other"]).unwrap();
        let mut ran = false;
        let error = gateway
            .invoke(
                &other,
                "load_cog",
                Origin::Ffi,
                &[("path", Value::Str("a"))],
                || {
                    ran = true;
                    Ok(())
                },
                |_| None,
            )
            .unwrap_err();
        assert!(!ran);
        assert_eq!(error.status_code(), status::ERR_DENIED);
        assert_eq!(gateway.telemetry().exports[0].sandbox_denied, 1);
    }

    #[test]
    fn failed_precondition_never_runs_the_body() {
        let (gateway, token) = gateway_with_token(&["geo:load_cog"]);
        let mut ran = false;
        let error = gateway
            .invoke(
                &token,
                "load_cog",
                Origin::Mcp,
                &[("path", Value::Str(""))],
                || {
                    ran = true;
                    Ok(())
                },
                |_| None,
            )
            .unwrap_err();
        assert!(!ran);
        assert_eq!(error.status_code(), status::ERR_PRE);
        assert!(error.message().contains("path.is_valid()"));
    }

    #[test]
    fn failed_postcondition_withholds_the_result() {
        let (gateway, token) = gateway_with_token(&["geo:load_cog"]);
        let empty: &[u8] = &[];
        let error = gateway
            .invoke(
                &token,
                "load_cog",
                Origin::Ffi,
                &[("path", Value::Str("a"))],
                || Ok(empty),
                |r| Some(Value::Bytes(r)),
            )
            .unwrap_err();
        assert_eq!(error.status_code(), status::ERR_POST);
        assert_eq!(gateway.telemetry().exports[0].post_failed, 1);
    }

    #[test]
    fn unknown_export_is_rejected() {
        let gateway = Gateway::new();
        let error = gateway
            .invoke("x", "missing", Origin::Mcp, &[], || Ok(()), |_| None)
            .unwrap_err();
        assert_eq!(error.status_code(), status::ERR_UNKNOWN_EXPORT);
    }
}
