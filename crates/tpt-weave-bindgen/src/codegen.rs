//! Emits every binding from the same list of exports.

use crate::{ExportSpec, Param};
use serde_json::{Value, json};
use tpt_weave_gateway::status;
use tpt_weave_strata::{FfiType, Scalar};

/// One generated file, relative to the output directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedFile {
    pub name: String,
    pub contents: String,
}

const HEADER_NAME: &str = "tpt_weave_exports.h";
const CPP_NAME: &str = "tpt_weave_exports.hpp";
const SHIM_NAME: &str = "tpt_weave_ffi.rs";
const PYO3_NAME: &str = "tpt_weave_pyo3.rs";
const NAPI_NAME: &str = "tpt_weave_napi.rs";
const MCP_NAME: &str = "mcp-tools.json";
const MANIFEST_NAME: &str = "manifest.json";

/// Generates all bindings. `host` is the package whose crate hosts the Rust
/// shim; its exports are referenced as `crate::...`, others by crate name.
pub fn generate(exports: &[ExportSpec], host: &str) -> Vec<GeneratedFile> {
    let header = c_header(exports);
    let cpp = cpp_wrapper(exports);
    let shim = rust_shim(exports, host);
    let pyo3 = pyo3_boilerplate(exports, host);
    let napi = napi_boilerplate(exports, host);
    let mcp = mcp_document(exports);
    let manifest = manifest_document(
        exports,
        host,
        &[
            HEADER_NAME,
            CPP_NAME,
            SHIM_NAME,
            PYO3_NAME,
            NAPI_NAME,
            MCP_NAME,
        ],
    );
    vec![
        file(HEADER_NAME, header),
        file(CPP_NAME, cpp),
        file(SHIM_NAME, shim),
        file(PYO3_NAME, pyo3),
        file(NAPI_NAME, napi),
        file(
            MCP_NAME,
            serde_json::to_string_pretty(&mcp).unwrap_or_default() + "\n",
        ),
        file(
            MANIFEST_NAME,
            serde_json::to_string_pretty(&manifest).unwrap_or_default() + "\n",
        ),
    ]
}

fn file(name: &str, contents: String) -> GeneratedFile {
    GeneratedFile {
        name: name.to_string(),
        contents,
    }
}

// ---------------------------------------------------------------------------
// Type mapping

fn ident(package: &str) -> String {
    package.replace('-', "_")
}

/// Path prefix for an export's crate.
fn crate_prefix(export: &ExportSpec, host: &str) -> String {
    if export.package == host {
        "crate".to_string()
    } else {
        ident(&export.package)
    }
}

fn module_path(export: &ExportSpec, host: &str) -> String {
    let mut path = crate_prefix(export, host);
    if !export.module.is_empty() {
        path.push_str("::");
        path.push_str(&export.module);
    }
    path
}

fn fn_path(export: &ExportSpec, host: &str) -> String {
    format!("{}::{}", module_path(export, host), export.name)
}

fn meta_path(export: &ExportSpec, host: &str) -> String {
    format!(
        "{}::TPT_WEAVE_EXPORT_{}",
        module_path(export, host),
        export.name.to_uppercase()
    )
}

fn c_scalar_out(ty: FfiType) -> Option<&'static str> {
    match ty {
        FfiType::Scalar(scalar) => Some(scalar.c_name()),
        FfiType::StrataBuffer => Some("TpttStrataBuffer"),
        _ => None,
    }
}

fn c_params(param: &Param) -> Vec<String> {
    let n = &param.name;
    match param.ty {
        FfiType::Scalar(scalar) => vec![format!("{} {n}", scalar.c_name())],
        FfiType::StrRef | FfiType::BytesRef => {
            vec![format!("const uint8_t* {n}_ptr"), format!("size_t {n}_len")]
        }
        FfiType::StrataBuffer => vec![format!("TpttStrataBuffer {n}")],
        FfiType::Unit => Vec::new(),
    }
}

fn c_prototype(export: &ExportSpec) -> String {
    let mut params = vec![
        "const uint8_t* token_ptr".to_string(),
        "size_t token_len".to_string(),
    ];
    for param in &export.params {
        params.extend(c_params(param));
    }
    if let Some(out) = c_scalar_out(export.ret) {
        params.push(format!("{out}* out"));
    }
    format!("int32_t {}({});", export.c_symbol(), params.join(", "))
}

fn rust_shim_params(param: &Param) -> String {
    let n = &param.name;
    match param.ty {
        FfiType::Scalar(scalar) => format!("{n}: {}", scalar.rust_name()),
        FfiType::StrRef | FfiType::BytesRef => format!("{n}_ptr: *const u8, {n}_len: usize"),
        FfiType::StrataBuffer => format!("{n}: ::tpt_weave_strata::StrataBuffer"),
        FfiType::Unit => String::new(),
    }
}

fn rust_out_type(ty: FfiType) -> Option<String> {
    match ty {
        FfiType::Scalar(scalar) => Some(scalar.rust_name().to_string()),
        FfiType::StrataBuffer => Some("::tpt_weave_strata::StrataBuffer".to_string()),
        _ => None,
    }
}

/// The `Value` a scalar contributes to contracts. 64-bit unsigned values and
/// floats are compared as floats so nothing wraps.
fn scalar_value(scalar: Scalar, expr: &str) -> String {
    match scalar {
        Scalar::Bool => format!("Value::Bool({expr})"),
        Scalar::U64 | Scalar::Usize | Scalar::F32 | Scalar::F64 => {
            format!("Value::Float({expr} as f64)")
        }
        _ => format!("Value::Int({expr} as i64)"),
    }
}

fn contract_value(param: &Param) -> String {
    let n = &param.name;
    match param.ty {
        FfiType::Scalar(scalar) => scalar_value(scalar, n),
        FfiType::StrRef => format!("Value::Str({n})"),
        FfiType::BytesRef => format!("Value::Bytes({n})"),
        FfiType::StrataBuffer => format!("Value::Bytes({n}.as_slice())"),
        FfiType::Unit => "Value::Bool(true)".to_string(),
    }
}

fn json_schema(ty: FfiType) -> Value {
    match ty {
        FfiType::Scalar(Scalar::Bool) => json!({"type": "boolean"}),
        FfiType::Scalar(Scalar::F32 | Scalar::F64) => json!({"type": "number"}),
        FfiType::Scalar(_) => json!({"type": "integer"}),
        FfiType::StrRef => json!({"type": "string"}),
        FfiType::BytesRef | FfiType::StrataBuffer => byte_array_schema(),
        FfiType::Unit => json!({"type": "null"}),
    }
}

/// Bytes travel as JSON arrays of integers 0..=255 (no base64 needed).
fn byte_array_schema() -> Value {
    json!({"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 255}})
}

/// Results: a buffer is returned as a bounded summary, not the whole payload.
fn json_output_schema(ty: FfiType) -> Value {
    match ty {
        FfiType::StrataBuffer => json!({
            "type": "object",
            "properties": {
                "len": {"type": "integer", "minimum": 0},
                "preview": {
                    "type": "array",
                    "items": {"type": "integer", "minimum": 0, "maximum": 255},
                    "maxItems": tpt_weave_gateway::mcp::PREVIEW_BYTES,
                },
            },
            "required": ["len", "preview"],
        }),
        other => json_schema(other),
    }
}

// ---------------------------------------------------------------------------
// C header

fn c_header(exports: &[ExportSpec]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "/* Generated by tpt-weave bindgen from #[weave_export] symbols. Do not edit.\n \
         * Convention: every function returns a TpttStatus (0 = OK). Inputs are\n \
         * pointer + length pairs (zero-copy borrows). Results are written through the\n \
         * trailing `out` pointer. The first two arguments are the capability token.\n */\n\
         #ifndef TPT_WEAVE_EXPORTS_H\n#define TPT_WEAVE_EXPORTS_H\n\n\
         #include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\n\
         #ifdef __cplusplus\nextern \"C\" {{\n#endif\n\n\
         typedef struct TpttStrataBuffer {{\n    const uint8_t* ptr;\n    size_t len;\n}} TpttStrataBuffer;\n\n\
         typedef enum TpttStatus {{\n    TPTT_OK = {},\n    TPTT_ERR_TOKEN = {},\n    TPTT_ERR_DENIED = {},\n    \
         TPTT_ERR_PRE = {},\n    TPTT_ERR_POST = {},\n    TPTT_ERR_INPUT = {},\n    TPTT_ERR_HANDLER = {},\n    \
         TPTT_ERR_UNKNOWN_EXPORT = {},\n    TPTT_ERR_INTERNAL = {}\n}} TpttStatus;\n\n",
        status::OK,
        status::ERR_TOKEN,
        status::ERR_DENIED,
        status::ERR_PRE,
        status::ERR_POST,
        status::ERR_INPUT,
        status::ERR_HANDLER,
        status::ERR_UNKNOWN_EXPORT,
        status::ERR_INTERNAL,
    ));
    for export in exports {
        out.push_str(&format!(
            "/* {}::{} — capability {}. {} */\n{}\n\n",
            export.package,
            export.name,
            export.required_capability(),
            export.description.replace("*/", "* /"),
            c_prototype(export)
        ));
    }
    out.push_str("#ifdef __cplusplus\n}\n#endif\n\n#endif /* TPT_WEAVE_EXPORTS_H */\n");
    out
}

// ---------------------------------------------------------------------------
// C++ wrapper

fn cpp_wrapper(exports: &[ExportSpec]) -> String {
    let mut out = String::new();
    out.push_str(
        "// Generated by tpt-weave bindgen from #[weave_export] symbols. Do not edit.\n\
         // Every call throws tpt::WeaveError on a non-OK status. Returned StrataView\n\
         // values are non-owning: they are valid while the producer keeps the memory alive.\n\
         #pragma once\n\n\
         #include <cstddef>\n#include <cstdint>\n#include <stdexcept>\n#include <string>\n\
         #include <string_view>\n\n#include \"tpt_weave_exports.h\"\n\n\
         namespace tpt {\n\n\
         class WeaveError : public std::runtime_error {\n\
         public:\n    WeaveError(int32_t status, const std::string& function)\n        \
         : std::runtime_error(function + \" failed with status \" + std::to_string(status)), status_(status) {}\n    \
         int32_t status() const noexcept { return status_; }\n\
         private:\n    int32_t status_;\n};\n\n\
         class StrataView {\n\
         public:\n    StrataView(const uint8_t* data, size_t size) noexcept : data_(data), size_(size) {}\n    \
         const uint8_t* data() const noexcept { return data_; }\n    size_t size() const noexcept { return size_; }\n\
         private:\n    const uint8_t* data_;\n    size_t size_;\n};\n\n\
         inline void check(int32_t status, const char* function) {\n    \
         if (status != TPTT_OK) {\n        throw WeaveError(status, function);\n    }\n}\n\n",
    );
    let mut domains: Vec<&str> = exports.iter().map(|e| e.domain.as_str()).collect();
    domains.sort_unstable();
    domains.dedup();
    for domain in domains {
        out.push_str(&format!("namespace {domain} {{\n\n"));
        for export in exports.iter().filter(|e| e.domain == domain) {
            out.push_str(&cpp_function(export));
            out.push('\n');
        }
        out.push_str(&format!("}}  // namespace {domain}\n\n"));
    }
    out.push_str("}  // namespace tpt\n");
    out
}

fn cpp_function(export: &ExportSpec) -> String {
    let mut params = vec!["std::string_view token".to_string()];
    let mut args = vec![
        "reinterpret_cast<const uint8_t*>(token.data())".to_string(),
        "token.size()".to_string(),
    ];
    for param in &export.params {
        let n = &param.name;
        match param.ty {
            FfiType::Scalar(scalar) => {
                params.push(format!("{} {n}", cpp_scalar(scalar)));
                args.push(n.clone());
            }
            FfiType::StrRef => {
                params.push(format!("std::string_view {n}"));
                args.push(format!("reinterpret_cast<const uint8_t*>({n}.data())"));
                args.push(format!("{n}.size()"));
            }
            FfiType::BytesRef => {
                params.push(format!("tpt::StrataView {n}"));
                args.push(format!("{n}.data()"));
                args.push(format!("{n}.size()"));
            }
            FfiType::StrataBuffer => {
                params.push(format!("tpt::StrataView {n}"));
                args.push(format!("{n}.data()"));
                args.push(format!("{n}.size()"));
            }
            FfiType::Unit => {}
        }
    }
    let (ret_type, out_decl, ret_stmt) = match export.ret {
        FfiType::Unit => ("void".to_string(), String::new(), String::new()),
        FfiType::Scalar(scalar) => (
            cpp_scalar(scalar).to_string(),
            format!("    {} out{{}};\n", cpp_scalar(scalar)),
            "    return out;\n".to_string(),
        ),
        FfiType::StrataBuffer => (
            "tpt::StrataView".to_string(),
            "    TpttStrataBuffer out{};\n".to_string(),
            "    return StrataView(out.ptr, out.len);\n".to_string(),
        ),
        _ => ("void".to_string(), String::new(), String::new()),
    };
    if c_scalar_out(export.ret).is_some() {
        args.push("&out".to_string());
    }
    let qualified = format!("tpt::{}::{}", export.domain, export.name);
    format!(
        "/// {} — capability {}:{}.\ninline {ret_type} {}({}) {{\n{out_decl}    check({}({}), \"{qualified}\");\n{ret_stmt}}}\n",
        export.description.replace('\n', " "),
        export.domain,
        export.capability,
        export.name,
        params.join(", "),
        export.c_symbol(),
        args.join(", "),
    )
}

fn cpp_scalar(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::Bool => "bool",
        other => other.c_name(),
    }
}

// ---------------------------------------------------------------------------
// Rust C ABI shim and gateway

fn rust_shim(exports: &[ExportSpec], host: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "//! Generated by tpt-weave bindgen from #[weave_export] symbols. Do not edit.\n\
         //!\n\
         //! Every exported function goes through `gateway().invoke`, which applies the\n\
         //! capability check, `requires`, the body, `ensures` and telemetry in that order.\n\
         #![allow(unused_imports, unused_unsafe, clippy::all)]\n\n\
         use std::sync::OnceLock;\n\n\
         use tpt_weave_gateway::{Gateway, Origin, Value, ffi, status};\n\n\
         static GATEWAY: OnceLock<Gateway> = OnceLock::new();\n\n\
         /// The gateway with every export registered. Issue capability tokens through `gateway().sandbox()`.\n\
         pub fn gateway() -> &'static Gateway {\n    GATEWAY.get_or_init(|| {\n        let mut gateway = Gateway::new();\n",
    );
    for export in exports {
        out.push_str(&format!(
            "        gateway\n            .register({})\n            .expect(\"generated export metadata is valid\");\n",
            meta_path(export, host)
        ));
    }
    out.push_str("        gateway\n    })\n}\n\n");
    for export in exports {
        out.push_str(&rust_shim_fn(export, host));
        out.push('\n');
    }
    out.push_str(&rust_mcp_dispatch(exports, host));
    out
}

/// `MCP_TOOLS` and `mcp_call`: the MCP side of the same gateway path.
fn rust_mcp_dispatch(exports: &[ExportSpec], host: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "/// The MCP tool list (`tools/list`), as generated from the exports.\n\
         pub const MCP_TOOLS: &str = include_str!(\"mcp-tools.json\");\n\n\
         /// Calls an export by MCP tool name (`tools/call`).\n\
         ///\n\
         /// Arguments are decoded from JSON and the call goes through the gateway with\n\
         /// origin MCP, so the capability check, contracts and telemetry all apply.\n\
         /// Results are JSON; byte results are summaries.\n\
         pub fn mcp_call(\n    token: &str,\n    tool: &str,\n    arguments: &serde_json::Value,\n) -> Result<serde_json::Value, ::tpt_weave_gateway::GatewayError> {\n    \
         use tpt_weave_gateway::mcp;\n\n    unsafe {\n        match tool {\n",
    );
    for export in exports {
        out.push_str(&rust_mcp_arm(export, host));
    }
    out.push_str(
        "            other => Err(::tpt_weave_gateway::GatewayError::UnknownExport(other.to_string())),\n        }\n    }\n}\n",
    );
    out
}

fn rust_mcp_arm(export: &ExportSpec, host: &str) -> String {
    let mut decode = String::new();
    let mut inputs = Vec::new();
    let mut call_args = Vec::new();
    for param in &export.params {
        let n = &param.name;
        let line = match param.ty {
            FfiType::Scalar(Scalar::Bool) => {
                format!("let {n} = mcp::arg_bool(arguments, \"{n}\")?;")
            }
            FfiType::Scalar(Scalar::F32 | Scalar::F64) => {
                format!(
                    "let {n} = mcp::arg_f64(arguments, \"{n}\")? as {};",
                    param_rust(param)
                )
            }
            FfiType::Scalar(
                Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 | Scalar::Usize,
            ) => {
                format!(
                    "let {n} = mcp::arg_u64(arguments, \"{n}\")? as {};",
                    param_rust(param)
                )
            }
            FfiType::Scalar(_) => {
                format!(
                    "let {n} = mcp::arg_i64(arguments, \"{n}\")? as {};",
                    param_rust(param)
                )
            }
            FfiType::StrRef => format!("let {n} = mcp::arg_str(arguments, \"{n}\")?;"),
            FfiType::BytesRef => format!(
                "let {n}_bytes = mcp::arg_bytes(arguments, \"{n}\")?;\n            let {n} = {n}_bytes.as_slice();"
            ),
            FfiType::StrataBuffer => format!(
                "let {n}_bytes = mcp::arg_bytes(arguments, \"{n}\")?;\n            let {n} = ::tpt_weave_strata::StrataBuffer::from_slice(&{n}_bytes);"
            ),
            FfiType::Unit => continue,
        };
        decode.push_str(&format!("                {line}\n"));
        inputs.push(format!("(\"{n}\", {})", contract_value(param)));
        call_args.push(n.clone());
    }
    let call = format!("{}({})", fn_path(export, host), call_args.join(", "));
    let inputs_expr = if inputs.is_empty() {
        "&[]".to_string()
    } else {
        format!("&[{}]", inputs.join(", "))
    };
    let invoke = |body: String, view: &str| {
        format!(
            "gateway().invoke(\n                    token,\n                    \"{}\",\n                    Origin::Mcp,\n                    {inputs_expr},\n                    {body},\n                    {view},\n                )",
            export.name
        )
    };
    let tail = match export.ret {
        FfiType::Unit => format!(
            "                {};\n                Ok(serde_json::Value::Null)\n",
            invoke(format!("|| {{ {call}; Ok(()) }}"), "|_| None")
        ),
        FfiType::Scalar(scalar) => {
            let view = match scalar {
                Scalar::Bool => "|result| Some(Value::Bool(*result))".to_string(),
                other => format!("|result| Some({})", scalar_value(other, "*result")),
            };
            format!(
                "                let result = {}?;\n                Ok(serde_json::Value::from(result))\n",
                invoke(format!("|| Ok({call})"), &view)
            )
        }
        _ => format!(
            "                let result = {}?;\n                Ok(mcp::buffer_summary(&result))\n",
            invoke(
                format!("|| Ok({call})"),
                "|result| Some(Value::Bytes(result.as_slice()))"
            )
        ),
    };
    format!(
        "            \"{}\" => {{\n{decode}{tail}            }}\n",
        export.tool_name()
    )
}

/// Rust spelling of a scalar parameter's type.
fn param_rust(param: &Param) -> &'static str {
    match param.ty {
        FfiType::Scalar(scalar) => scalar.rust_name(),
        _ => "",
    }
}

fn rust_shim_fn(export: &ExportSpec, host: &str) -> String {
    let mut params = vec![
        "token_ptr: *const u8".to_string(),
        "token_len: usize".to_string(),
    ];
    for param in &export.params {
        let text = rust_shim_params(param);
        if !text.is_empty() {
            params.push(text);
        }
    }
    let out_type = rust_out_type(export.ret);
    if let Some(ty) = &out_type {
        params.push(format!("out: *mut {ty}"));
    }

    let mut body = String::new();
    if out_type.is_some() {
        body.push_str(
            "        if out.is_null() {\n            return status::ERR_INPUT;\n        }\n",
        );
    }
    body.push_str(
        "        let token = match ffi::token(token_ptr, token_len) {\n            Ok(value) => value,\n            Err(code) => return code,\n        };\n",
    );
    let mut inputs = Vec::new();
    let mut call_args = Vec::new();
    for param in &export.params {
        let n = &param.name;
        match param.ty {
            FfiType::StrRef => body.push_str(&format!(
                "        let {n} = match ffi::str_arg({n}_ptr, {n}_len, status::ERR_INPUT) {{\n            Ok(value) => value,\n            Err(code) => return code,\n        }};\n"
            )),
            FfiType::BytesRef => body.push_str(&format!(
                "        let {n} = match ffi::bytes_arg({n}_ptr, {n}_len, status::ERR_INPUT) {{\n            Ok(value) => value,\n            Err(code) => return code,\n        }};\n"
            )),
            _ => {}
        }
        inputs.push(format!("(\"{n}\", {})", contract_value(param)));
        call_args.push(n.clone());
    }
    let call = format!("{}({})", fn_path(export, host), call_args.join(", "));
    let inputs_expr = if inputs.is_empty() {
        "&[]".to_string()
    } else {
        format!("&[{}]", inputs.join(", "))
    };
    let (body_expr, view, on_ok) = match export.ret {
        FfiType::Unit => (
            format!("|| {{ {call}; Ok(()) }}"),
            "|_| None".to_string(),
            "status::OK".to_string(),
        ),
        FfiType::Scalar(scalar) => (
            format!("|| Ok({call})"),
            match scalar {
                Scalar::Bool => "|result| Some(Value::Bool(*result))".to_string(),
                other => format!("|result| Some({})", scalar_value(other, "*result")),
            },
            "ffi::write_out(out, result)".to_string(),
        ),
        FfiType::StrataBuffer => (
            format!("|| Ok({call})"),
            "|result| Some(Value::Bytes(result.as_slice()))".to_string(),
            "ffi::write_out(out, result)".to_string(),
        ),
        _ => (
            "|| Ok(())".to_string(),
            "|_| None".to_string(),
            "status::OK".to_string(),
        ),
    };
    let ok_pattern = if out_type.is_some() { "result" } else { "_" };
    body.push_str(&format!(
        "        match gateway().invoke(\n            token,\n            \"{}\",\n            Origin::Ffi,\n            {inputs_expr},\n            {body_expr},\n            {view},\n        ) {{\n            Ok({ok_pattern}) => {on_ok},\n            Err(error) => error.status_code(),\n        }}\n",
        export.name
    ));

    format!(
        "/// `{}::{}` — capability `{}`. {}\n#[unsafe(no_mangle)]\npub unsafe extern \"C\" fn {}({}) -> i32 {{\n    unsafe {{\n{}    }}\n}}\n",
        export.package,
        export.name,
        export.required_capability(),
        export.description.replace('\n', " "),
        export.c_symbol(),
        params.join(", "),
        body,
    )
}

// ---------------------------------------------------------------------------
// PyO3 and napi-rs boilerplate

fn pyo3_boilerplate(exports: &[ExportSpec], host: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "//! Generated by tpt-weave bindgen (PyO3 boilerplate). Do not edit.\n\
         //!\n\
         //! Requires the host crate to depend on `pyo3` and to expose the generated\n\
         //! `tpt_weave_ffi` module at the crate root. Results are copied into `bytes`;\n\
         //! a zero-copy `memoryview` needs a buffer-protocol type (not generated yet).\n\
         #![allow(unused_imports)]\n\n\
         use pyo3::exceptions::PyValueError;\n\
         use pyo3::prelude::*;\n\
         use pyo3::types::PyBytes;\n\
         use tpt_weave_gateway::{Origin, Value};\n\n\
         use crate::tpt_weave_ffi::gateway;\n\n",
    );
    let mut names = Vec::new();
    for export in exports {
        names.push(format!("py_{}", export.tool_name()));
        let returns_bytes = matches!(export.ret, FfiType::StrataBuffer);
        let py_param = if returns_bytes { "py" } else { "_py" };
        let mut params = vec![
            format!("{py_param}: Python<'py>"),
            "token: &str".to_string(),
        ];
        for param in &export.params {
            let n = &param.name;
            params.push(match param.ty {
                FfiType::Scalar(scalar) => format!("{n}: {}", scalar.rust_name()),
                FfiType::StrRef => format!("{n}: &str"),
                FfiType::BytesRef | FfiType::StrataBuffer => format!("{n}: &[u8]"),
                FfiType::Unit => continue,
            });
        }
        let mut inputs = Vec::new();
        let mut call_args = Vec::new();
        for param in &export.params {
            let n = &param.name;
            inputs.push(format!("(\"{n}\", {})", pyo3_value(param)));
            call_args.push(match param.ty {
                FfiType::StrataBuffer => {
                    format!("::tpt_weave_strata::StrataBuffer::from_slice({n})")
                }
                _ => n.clone(),
            });
        }
        let call = format!("{}({})", fn_path(export, host), call_args.join(", "));
        let inputs_expr = if inputs.is_empty() {
            "&[]".to_string()
        } else {
            format!("&[{}]", inputs.join(", "))
        };
        let (ret, body_expr, view, tail) = match export.ret {
            FfiType::Unit => (
                "PyResult<()>".to_string(),
                format!("|| {{ {call}; Ok(()) }}"),
                "|_| None".to_string(),
                "    Ok(())\n".to_string(),
            ),
            FfiType::Scalar(scalar) => {
                let rust = scalar.rust_name();
                (
                    format!("PyResult<{rust}>"),
                    format!("|| Ok({call})"),
                    match scalar {
                        Scalar::Bool => "|result| Some(Value::Bool(*result))".to_string(),
                        other => format!("|result| Some({})", scalar_value(other, "*result")),
                    },
                    "    Ok(result)\n".to_string(),
                )
            }
            _ => (
                "PyResult<Bound<'py, PyBytes>>".to_string(),
                format!("|| Ok({call})"),
                "|result| Some(Value::Bytes(unsafe { result.as_slice() }))".to_string(),
                "    Ok(PyBytes::new(py, unsafe { result.as_slice() }))\n".to_string(),
            ),
        };
        out.push_str(&format!(
            "/// Python `{}(token, ...)` — capability `{}`.\n#[pyfunction(name = \"{}\")]\npub fn py_{}<'py>({}) -> {ret} {{\n    let result = gateway()\n        .invoke(token, \"{}\", Origin::Ffi, {inputs_expr}, {body_expr}, {view})\n        .map_err(|error| PyValueError::new_err(error.message()))?;\n{tail}}}\n\n",
            export.tool_name(),
            export.required_capability(),
            export.tool_name(),
            export.tool_name(),
            params.join(", "),
            export.name,
        ));
    }
    out.push_str(
        "#[pymodule]\npub fn tpt_weave_exports(m: &Bound<'_, PyModule>) -> PyResult<()> {\n",
    );
    for name in &names {
        out.push_str(&format!(
            "    m.add_function(wrap_pyfunction!({name}, m)?)?;\n"
        ));
    }
    out.push_str("    Ok(())\n}\n");
    out
}

fn pyo3_value(param: &Param) -> String {
    let n = &param.name;
    match param.ty {
        FfiType::StrataBuffer => format!("Value::Bytes({n})"),
        _ => contract_value(param),
    }
}

fn napi_boilerplate(exports: &[ExportSpec], host: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "//! Generated by tpt-weave bindgen (napi-rs boilerplate). Do not edit.\n\
         //!\n\
         //! Requires the host crate to depend on `napi` and `napi-derive`. Results are\n\
         //! copied into a Node `Buffer`; zero-copy hand-off is not generated yet.\n\
         #![allow(unused_imports)]\n\n\
         use napi::bindgen_prelude::{Buffer, Uint8Array};\n\
         use napi_derive::napi;\n\
         use tpt_weave_gateway::{Origin, Value};\n\n\
         use crate::tpt_weave_ffi::gateway;\n\n",
    );
    for export in exports {
        let mut params = vec!["token: String".to_string()];
        for param in &export.params {
            let n = &param.name;
            params.push(match param.ty {
                FfiType::Scalar(Scalar::Bool) => format!("{n}: bool"),
                FfiType::Scalar(Scalar::F32 | Scalar::F64) => format!("{n}: f64"),
                FfiType::Scalar(_) => format!("{n}: i64"),
                FfiType::StrRef => format!("{n}: String"),
                FfiType::BytesRef | FfiType::StrataBuffer => format!("{n}: Uint8Array"),
                FfiType::Unit => continue,
            });
        }
        let mut inputs = Vec::new();
        let mut call_args = Vec::new();
        for param in &export.params {
            let n = &param.name;
            let (input, arg) = match param.ty {
                FfiType::Scalar(Scalar::Bool) => (format!("Value::Bool({n})"), n.clone()),
                FfiType::Scalar(Scalar::F32) => {
                    (format!("Value::Float({n})"), format!("{n} as f32"))
                }
                FfiType::Scalar(Scalar::F64) => (format!("Value::Float({n})"), n.clone()),
                FfiType::Scalar(scalar) => (
                    format!("Value::Int({n})"),
                    format!("{n} as {}", scalar.rust_name()),
                ),
                FfiType::StrRef => (format!("Value::Str(&{n})"), format!("&{n}")),
                FfiType::BytesRef => (format!("Value::Bytes(&{n})"), format!("&{n}")),
                FfiType::StrataBuffer => (
                    format!("Value::Bytes(&{n})"),
                    format!("::tpt_weave_strata::StrataBuffer::from_slice(&{n})"),
                ),
                FfiType::Unit => continue,
            };
            inputs.push(format!("(\"{n}\", {input})"));
            call_args.push(arg);
        }
        let call = format!("{}({})", fn_path(export, host), call_args.join(", "));
        let inputs_expr = if inputs.is_empty() {
            "&[]".to_string()
        } else {
            format!("&[{}]", inputs.join(", "))
        };
        let (ret, body_expr, view, tail) = match export.ret {
            FfiType::Unit => (
                "napi::Result<()>".to_string(),
                format!("|| {{ {call}; Ok(()) }}"),
                "|_| None".to_string(),
                "    Ok(())\n".to_string(),
            ),
            FfiType::Scalar(scalar) => {
                let (napi_ty, cast) = match scalar {
                    Scalar::Bool => ("bool", String::new()),
                    Scalar::F32 | Scalar::F64 => ("f64", String::new()),
                    _ => ("i64", " as i64".to_string()),
                };
                (
                    format!("napi::Result<{napi_ty}>"),
                    format!("|| Ok({call})"),
                    match scalar {
                        Scalar::Bool => "|result| Some(Value::Bool(*result))".to_string(),
                        other => format!("|result| Some({})", scalar_value(other, "*result")),
                    },
                    format!("    Ok(result{cast})\n"),
                )
            }
            _ => (
                "napi::Result<Buffer>".to_string(),
                format!("|| Ok({call})"),
                "|result| Some(Value::Bytes(unsafe { result.as_slice() }))".to_string(),
                "    Ok(Buffer::from(unsafe { result.as_slice() }.to_vec()))\n".to_string(),
            ),
        };
        out.push_str(&format!(
            "/// JavaScript `{}(token, ...)` — capability `{}`.\n#[napi(js_name = \"{}\")]\npub fn js_{}({}) -> {ret} {{\n    let result = gateway()\n        .invoke(&token, \"{}\", Origin::Ffi, {inputs_expr}, {body_expr}, {view})\n        .map_err(|error| napi::Error::from_reason(error.message()))?;\n{tail}}}\n\n",
            export.tool_name(),
            export.required_capability(),
            export.tool_name(),
            export.tool_name(),
            params.join(", "),
            export.name,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// MCP schemas and manifest

fn mcp_tool(export: &ExportSpec) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for param in &export.params {
        properties.insert(param.name.clone(), json_schema(param.ty));
        required.push(param.name.clone());
    }
    let mut tool = json!({
        "name": export.tool_name(),
        "description": export.description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": {
            "tpt_weave": {
                "capability": export.required_capability(),
                "requires": export.requires,
                "ensures": export.ensures,
                "c_symbol": export.c_symbol(),
            }
        },
    });
    if export.ret != FfiType::Unit {
        tool["outputSchema"] = json_output_schema(export.ret);
    }
    tool
}

fn mcp_document(exports: &[ExportSpec]) -> Value {
    json!({
        "schema": 1,
        "tools": exports.iter().map(mcp_tool).collect::<Vec<_>>(),
    })
}

fn manifest_document(exports: &[ExportSpec], host: &str, files: &[&str]) -> Value {
    let entries: Vec<Value> = exports
        .iter()
        .map(|export| {
            let tool = mcp_tool(export);
            let fingerprint = tpt_weave_core::hash::fnv1a64_hex(tool.to_string().as_bytes());
            json!({
                "name": export.name,
                "tool": export.tool_name(),
                "package": export.package,
                "module": export.module,
                "domain": export.domain,
                "capability": export.required_capability(),
                "c_symbol": export.c_symbol(),
                "c_prototype": c_prototype(export),
                "mcp_fnv": fingerprint,
                "file": export.file,
                "line": export.line,
            })
        })
        .collect();
    json!({
        "schema": 1,
        "generator": "tpt-weave-bindgen",
        "host": host,
        "files": files,
        "exports": entries,
    })
}

/// The MCP-schema fingerprint and C prototype the manifest should record for `export`.
pub fn expected_fingerprints(export: &ExportSpec) -> (String, String) {
    let tool = mcp_tool(export);
    (
        tpt_weave_core::hash::fnv1a64_hex(tool.to_string().as_bytes()),
        c_prototype(export),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export(name: &str, params: Vec<Param>, ret: FfiType) -> ExportSpec {
        ExportSpec {
            name: name.to_string(),
            package: "demo-host".to_string(),
            module: "geo".to_string(),
            domain: "geo".to_string(),
            capability: name.to_string(),
            description: "test export".to_string(),
            requires: Some("path.is_valid()".to_string()),
            ensures: Some("result.len() > 0".to_string()),
            params,
            ret,
            file: "src/geo.rs".to_string(),
            line: 1,
        }
    }

    fn sample() -> Vec<ExportSpec> {
        vec![
            export(
                "load_cog",
                vec![Param {
                    name: "path".to_string(),
                    ty: FfiType::StrRef,
                }],
                FfiType::StrataBuffer,
            ),
            export(
                "checksum",
                vec![Param {
                    name: "data".to_string(),
                    ty: FfiType::BytesRef,
                }],
                FfiType::Scalar(Scalar::U32),
            ),
            export(
                "reset",
                vec![Param {
                    name: "flag".to_string(),
                    ty: FfiType::Scalar(Scalar::Bool),
                }],
                FfiType::Unit,
            ),
        ]
    }

    #[test]
    fn c_prototypes_follow_the_convention() {
        let specs = sample();
        assert_eq!(
            c_prototype(&specs[0]),
            "int32_t tpt_geo_load_cog(const uint8_t* token_ptr, size_t token_len, const uint8_t* path_ptr, size_t path_len, TpttStrataBuffer* out);"
        );
        assert_eq!(
            c_prototype(&specs[2]),
            "int32_t tpt_geo_reset(const uint8_t* token_ptr, size_t token_len, bool flag);"
        );
    }

    #[test]
    fn generated_rust_and_python_sources_parse() {
        for file in generate(&sample(), "demo-host") {
            if file.name.ends_with(".rs") {
                syn::parse_file(&file.contents)
                    .unwrap_or_else(|error| panic!("{} does not parse: {error}", file.name));
            }
            if file.name.ends_with(".json") {
                serde_json::from_str::<Value>(&file.contents)
                    .unwrap_or_else(|error| panic!("{} is not JSON: {error}", file.name));
            }
        }
    }

    #[test]
    fn host_crate_exports_use_crate_paths() {
        let specs = sample();
        assert!(fn_path(&specs[0], "demo-host").starts_with("crate::geo::"));
        assert!(fn_path(&specs[0], "other-host").starts_with("demo_host::geo::"));
    }
}
