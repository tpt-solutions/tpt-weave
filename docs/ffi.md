# FFI and execution gateway

Status and verification for the Phase 21 work (spec2 §4 and §8). Written for
engineers who will add `#[weave_export]` to a crate.

## Declaring an export

```rust
use tpt_weave_macros::weave_export;
use tpt_weave_strata::StrataBuffer;

#[weave_export(
    domain = "geo",
    capability = "load_cog",
    description = "Load a Cloud-Optimized GeoTIFF with zero-copy memory mapping",
    requires = "path.is_valid()",
    ensures = "result.len() > 0"
)]
pub fn load_cog(path: &str) -> StrataBuffer { /* ... */ }
```

- Only free `pub fn`s, not generic, not async, not unsafe.
- Parameters and return values must be FFI-safe (table below).
- `domain` and `capability` are lowercase identifiers. The required
  capability is `domain:capability` (`geo:load_cog`). The MCP tool name is
  `domain_name` (`geo_load_cog`) and the C symbol is `tpt_domain_name`.

The macro leaves the function unchanged and emits a
`TPT_WEAVE_EXPORT_<NAME>` constant with the metadata. Invalid types fail to
compile with the reason.

### Type registry

| Rust | Input | Output | C | MCP schema |
|---|---|---|---|---|
| `bool`, integers, `f32`, `f64` | yes | yes | `bool`, `int32_t`, `double`, ... | boolean / integer / number |
| `&str` | yes (pointer + length) | no | `const uint8_t* x_ptr, size_t x_len` | string |
| `&[u8]` | yes (pointer + length) | no | as `&str` | string, base64 |
| `StrataBuffer` | yes | yes | `TpttStrataBuffer` (`ptr`, `len`) | string, base64 |
| `()` | no | yes | (no result) | none |

Rejected, with the reason reported: `String`, `Vec<T>`, `Box<T>`, `Rc`, `Arc`,
`Cow`, `PathBuf`, ... (owning), `Option`, `HashMap`, `serde_json::Value`, ...
(serializing), `&mut` anything (mutable borrow), returning a borrow, raw
pointers, and any other type not in the table.

## Calling convention (every language)

- The first two arguments are the capability token: `token_ptr`, `token_len`.
- Each function returns a status code (`TpttStatus`, 0 is OK). Codes are in
  `tpt_weave_exports.h` and `tpt_weave_gateway::status`:
  `1` token, `2` denied, `3` precondition, `4` postcondition, `5` input,
  `6` function error, `7` unknown export, `8` internal.
- Results are written through the trailing `out` pointer.
- Each call goes through `Gateway::invoke`: capability check, `requires`, the
  function, `ensures`, telemetry. A failed `requires` never runs the function,
  and a failed `ensures` never releases the result.

## Generated files

`tpt-weave bindgen --host <package> --out <dir>` reads the index and writes:

| File | Purpose |
|---|---|
| `tpt_weave_exports.h` | C header (`extern "C"` prototypes, status enum, `TpttStrataBuffer`) |
| `tpt_weave_exports.hpp` | C++ wrapper (namespace per domain, `tpt::WeaveError`, `tpt::StrataView`) |
| `tpt_weave_ffi.rs` | Rust `extern "C"` shims and `gateway()`, which registers every export. The host includes it as a module. |
| `tpt_weave_pyo3.rs` | PyO3 boilerplate (`#[pyfunction]` and `#[pymodule]`) |
| `tpt_weave_napi.rs` | napi-rs boilerplate (`#[napi]` functions) |
| `mcp-tools.json` | MCP tool list with input and output schemas and `tpt_weave` annotations |
| `manifest.json` | Exports, C prototypes, and MCP schema fingerprints, used by doctor |

`--host` names the crate that includes `tpt_weave_ffi.rs`. Exports in that
crate are referenced as `crate::...`; exports from other packages by crate name.

`tpt-weave bindgen` also records `.tpt-weave/ffi/manifest.json`, which points
at the output directory. `tpt-weave doctor` reads that record.

Exports are read from the source file under the repository root, not from the
index text, because the index stores attributes whitespace-normalized and that
would alter descriptions and contracts.

## Doctor checks

`tpt-weave doctor` adds these checks when the index exists:

- `ffi-types`: every export passes the type registry.
- `ffi-manifest`: every export is recorded in the manifest, no removed exports
  are still listed, and the C header exists.
- `ffi-schema`: the recorded MCP fingerprint and C prototype match the current
  Rust signature and contracts.
- `deps-banned`: no `arrow`, `arrow2`, `parquet` or `datafusion` in `Cargo.lock`.
  Skipped when there is no `Cargo.lock`.
- `deps-allowed`: every direct third-party dependency is on the allowlist in
  `tpt-weave-strata` (`ALLOWED_CRATES`).

## Contracts

`requires` and `ensures` use a small expression language (see the
`tpt-weave-verify` crate docs): comparisons, `&&`, `||`, `!`, parentheses,
and the methods `len()`, `is_empty()`, `is_valid()`. Comparisons can take a
literal or another binding (`result >= min`). A violation returns a
counter-example that names the failing clause and the values seen. Unknown
bindings or type mismatches fail closed.

Note: over the C ABI a violation is a status code. The counter-example text
is available from the Rust gateway (`GatewayError::message`) and can be sent
to MCP clients, but the C ABI does not carry it yet.

## MCP calls

The generated shim has `MCP_TOOLS` (the `mcp-tools.json` text) and
`mcp_call(token, tool, arguments)`. `mcp_call` decodes JSON arguments, invokes
the gateway with origin MCP, and returns the result as JSON. Byte inputs are
JSON integer arrays (0–255). A gateway refusal, a failed contract, or an
unknown tool becomes a tool error, not a protocol error.

## Capabilities

`tpt-weave-sandbox` issues tokens with grants such as `geo:load_cog` or
`geo:*`. Tokens are opaque IDs in the issuing process. They are not
cryptographic bearer secrets, so do not hand them to untrusted processes. The
C ABI does not issue tokens; the host application does, in Rust, and passes
them to callers. `examples/ffi-pilot` shows a host-only issuer for tests.

## Telemetry

`tpt-weave-telemetry` keeps fixed atomic counters per export. Recording does
not allocate. A snapshot gives calls, outcomes, invariant pass rate, latency,
bytes moved, failure rate per origin (MCP or FFI), and dead-code candidates
(registered but never called). It can render an OTLP/JSON metrics document
and a single-file HTML table. Neither is delivered anywhere automatically.

## Pilot and verification

`examples/ffi-pilot` is an in-repository host with three exports (`geo::load_cog`,
`math::checksum`, `solver::clamp_step`). The spec names tpt-gis, tpt-kinetix
and tpt-solver as pilots; the first two are not in this workspace, and the
third has not been modified.

What has been run:

- `cargo test --workspace --locked`: all green, including gateway ordering,
  the C ABI shims called from Rust, the type policy, contract evaluation,
  capability checks, and generated-source parsing.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `python examples/ffi-pilot/tests/abi_check.py` after
  `cargo build -p tpt-weave-ffi-pilot`: loads the cdylib with `ctypes` and
  checks OK, zero-copy view contents, precondition, capability denial, forged
  token, checksum value, and scalar contracts.
- Doctor negative runs: a changed contract is reported as `ffi-schema`
  drift; a `String` parameter is reported as an `ffi-types` violation.

What has not been run:

- The C++ wrapper, PyO3 and napi-rs outputs are emitted and parse as Rust
  (`syn`), but nothing compiles them: there is no C++ toolchain here and
  PyO3 and napi-rs are not dependencies of this workspace.
- The JavaScript path is not exercised.
- The MCP host in `examples/ffi-pilot` (`mcp-pilot`, stdio) serves the three
  exports through the gateway. `tests/mcp_stdio.rs` covers the handshake,
  `tools/list`, a successful call, a missing argument, and an unknown export.
  Its protocol version is 2025-06-18; other MCP clients are not tested.
- MCP responses for `StrataBuffer` outputs are summaries (`{len, preview}`),
  not zero-copy references. The spec's choice by client capability is not
  implemented.
- Grants are issued once, at process start, from `PILOT_GRANTS`. Over stdio
  there is one client per process, so this is the connect-time grant.

## Known gaps

- `StrataBuffer` is defined locally as `{ptr, len}`; the tpt-strata layout is
  not in this workspace. Python and JavaScript receive copies (`bytes`, `Buffer`),
  so the zero-copy guarantee holds at the C ABI only.
- The generator builds Rust, C and JSON with format strings. No template
  engine is used.
- The allowed-dependency list is a decision, not the spec's exhaustive list:
  the spec's examples plus the crates this workspace already uses.
- Banned-package detection matches names. Crates maintained by the Apache
  Software Foundation that are not on the list will not be caught.
