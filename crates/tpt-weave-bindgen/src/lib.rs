//! `tpt-weave bindgen` — generates polyglot bindings from `#[weave_export]` (spec2 §4.1, Phase 21.2).
//!
//! The input is the repository symbol graph (`tpt-weave-graph`). Every free
//! `pub fn` carrying `#[weave_export(...)]` is validated against the FFI type
//! registry and turned into an [`ExportSpec`]. [`generate`] then emits, from
//! that one list:
//!
//! * `tpt_weave_exports.h` — C header (`extern "C"` signatures, status codes),
//! * `tpt_weave_exports.hpp` — C++ wrapper (namespaces per domain, exceptions),
//! * `tpt_weave_ffi.rs` — the `extern "C"` shims and the gateway that every call goes through,
//! * `tpt_weave_pyo3.rs` — PyO3 boilerplate,
//! * `tpt_weave_napi.rs` — napi-rs boilerplate,
//! * `mcp-tools.json` — MCP tool schemas,
//! * `manifest.json` — what was generated, used by `tpt-weave doctor`.

mod codegen;
mod doctor;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use syn::parse::Parser;
use tpt_weave_core::SymbolKind;
use tpt_weave_graph::RepositoryGraph;
use tpt_weave_rust::{SymbolRecord, Visibility};
use tpt_weave_strata::{ExportAttr, FfiType, classify_param, classify_return};

pub use codegen::{GeneratedFile, expected_fingerprints, generate};
pub use doctor::{Finding, doctor_findings, policy_findings};

/// Where `tpt-weave bindgen` records its state, relative to the repository root.
pub const STATE_DIR: &str = ".tpt-weave/ffi";

/// Parameter names the generated shims use for themselves.
pub const RESERVED_PARAM_NAMES: &[&str] = &[
    "token",
    "token_ptr",
    "token_len",
    "out",
    "result",
    "gateway",
];

/// One validated export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSpec {
    pub name: String,
    pub package: String,
    /// `::`-separated module path inside the package; empty at the crate root.
    pub module: String,
    pub domain: String,
    pub capability: String,
    pub description: String,
    pub requires: Option<String>,
    pub ensures: Option<String>,
    pub params: Vec<Param>,
    pub ret: FfiType,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: FfiType,
}

impl ExportSpec {
    /// The capability a client must hold: `domain:capability`.
    pub fn required_capability(&self) -> String {
        format!("{}:{}", self.domain, self.capability)
    }

    /// MCP tool name (`domain_name`).
    pub fn tool_name(&self) -> String {
        format!("{}_{}", self.domain, self.name)
    }

    /// C symbol (`tpt_domain_name`).
    pub fn c_symbol(&self) -> String {
        format!("tpt_{}_{}", self.domain, self.name)
    }
}

/// Why a symbol could not become an export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub symbol: String,
    pub package: String,
    pub file: String,
    pub line: u32,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{} `{}` ({}): {}",
            self.file, self.line, self.symbol, self.package, self.message
        )
    }
}

/// The exports found in a graph, plus the reasons some were rejected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extraction {
    pub exports: Vec<ExportSpec>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Finds every `#[weave_export]` function in `graph`.
///
/// The attribute arguments are read from the source file under `root`, so string
/// literals keep their exact text. The graph stores attributes whitespace-normalized,
/// which would alter descriptions and contracts. If the file cannot be read or parsed,
/// the stored text is used instead.
pub fn extract(graph: &RepositoryGraph, root: &Path) -> Extraction {
    let mut out = Extraction::default();
    let mut sources: HashMap<String, Option<syn::File>> = HashMap::new();
    for symbol in &graph.symbols {
        if symbol.id.kind != SymbolKind::Function {
            continue;
        }
        let Some(stored) = export_attr(symbol) else {
            continue;
        };
        let attr = source_attr(root, symbol, &mut sources).unwrap_or(stored);
        let spec = match attr {
            Ok(attr) => build_spec(symbol, attr),
            Err(message) => Err(vec![message]),
        };
        match spec {
            Ok(spec) => out.exports.push(spec),
            Err(messages) => {
                for message in messages {
                    out.diagnostics.push(diagnostic(symbol, message));
                }
            }
        }
    }
    out.exports
        .sort_by(|a, b| (&a.domain, &a.name, &a.package).cmp(&(&b.domain, &b.name, &b.package)));

    // Two exports cannot share a C symbol or an MCP tool name.
    let mut seen: Vec<(String, usize)> = Vec::new();
    let mut duplicates = Vec::new();
    for (index, export) in out.exports.iter().enumerate() {
        let key = export.c_symbol();
        if let Some((_, first)) = seen.iter().find(|(name, _)| *name == key) {
            duplicates.push((
                index,
                format!("duplicates the C symbol `{key}` of export #{first}"),
            ));
        } else {
            seen.push((key, index));
        }
    }
    for (index, message) in duplicates.into_iter().rev() {
        let export = out.exports.remove(index);
        out.diagnostics.push(Diagnostic {
            symbol: export.name.clone(),
            package: export.package.clone(),
            file: export.file.clone(),
            line: export.line,
            message,
        });
    }
    out
}

/// Reads the `#[weave_export]` arguments of `symbol` from its source file.
fn source_attr(
    root: &Path,
    symbol: &SymbolRecord,
    sources: &mut HashMap<String, Option<syn::File>>,
) -> Option<Result<ExportAttr, String>> {
    let parsed = sources
        .entry(symbol.file.clone())
        .or_insert_with(|| {
            let text = std::fs::read_to_string(root.join(&symbol.file)).ok()?;
            syn::parse_file(&text).ok()
        })
        .as_ref()?;
    let mut found: Option<&syn::ItemFn> = None;
    find_fn(&parsed.items, &symbol.id.name, symbol.line, &mut found);
    let item = found?;
    for attr in &item.attrs {
        if attr
            .path()
            .segments
            .last()
            .is_some_and(|last| last.ident == "weave_export")
        {
            return Some(
                attr.parse_args::<ExportAttr>()
                    .map_err(|error| format!("invalid #[weave_export]: {error}")),
            );
        }
    }
    None
}

fn find_fn<'a>(items: &'a [syn::Item], name: &str, line: u32, found: &mut Option<&'a syn::ItemFn>) {
    for item in items {
        match item {
            syn::Item::Fn(item_fn) if item_fn.sig.ident == name => {
                let item_line = item_fn.sig.ident.span().start().line as u32;
                if item_line == line || found.is_none() {
                    *found = Some(item_fn);
                }
            }
            syn::Item::Mod(module) => {
                if let Some((_, inner)) = &module.content {
                    find_fn(inner, name, line, found);
                }
            }
            _ => {}
        }
    }
}

fn diagnostic(symbol: &SymbolRecord, message: String) -> Diagnostic {
    Diagnostic {
        symbol: symbol.id.name.clone(),
        package: symbol.id.package.clone(),
        file: symbol.file.clone(),
        line: symbol.line,
        message,
    }
}

/// `None` if the symbol has no `weave_export` attribute; `Some(Err)` if it is malformed.
fn export_attr(symbol: &SymbolRecord) -> Option<Result<ExportAttr, String>> {
    for text in &symbol.attributes {
        if !text.contains("weave_export") {
            continue;
        }
        let parsed = syn::Attribute::parse_outer
            .parse_str(text)
            .map_err(|error| format!("cannot parse `{text}`: {error}"));
        let attrs = match parsed {
            Ok(attrs) => attrs,
            Err(message) => return Some(Err(message)),
        };
        for attr in attrs {
            // Accept both `#[weave_export]` and `#[tpt_weave_macros::weave_export]`.
            if attr
                .path()
                .segments
                .last()
                .is_some_and(|last| last.ident == "weave_export")
            {
                return Some(
                    attr.parse_args::<ExportAttr>()
                        .map_err(|error| format!("invalid #[weave_export]: {error}")),
                );
            }
        }
    }
    None
}

fn build_spec(symbol: &SymbolRecord, attr: ExportAttr) -> Result<ExportSpec, Vec<String>> {
    let mut problems = Vec::new();
    let name = symbol.id.name.clone();

    if symbol.visibility != Visibility::Public {
        problems.push("weave_export functions must be `pub`".to_string());
    }

    let signature = match parse_signature(&symbol.signature) {
        Ok(signature) => Some(signature),
        Err(message) => {
            problems.push(message);
            None
        }
    };

    let mut params = Vec::new();
    let mut ret = FfiType::Unit;
    if let Some(signature) = signature {
        if !signature.generics.params.is_empty() {
            problems.push("weave_export functions must not be generic".to_string());
        }
        for input in &signature.inputs {
            match input {
                syn::FnArg::Receiver(_) => {
                    problems.push("weave_export functions must be free functions".to_string());
                }
                syn::FnArg::Typed(pat_type) => {
                    let param_name = match pat_type.pat.as_ref() {
                        syn::Pat::Ident(ident) => ident.ident.to_string(),
                        _ => {
                            problems.push("parameters must be plain identifiers".to_string());
                            continue;
                        }
                    };
                    if RESERVED_PARAM_NAMES.contains(&param_name.as_str()) {
                        problems.push(format!(
                            "parameter name `{param_name}` is reserved by the generated shims"
                        ));
                    }
                    match classify_param(&pat_type.ty) {
                        Ok(ty) => params.push(Param {
                            name: param_name,
                            ty,
                        }),
                        Err(violation) => problems
                            .push(format!("parameter `{param_name}`: {}", violation.message)),
                    }
                }
            }
        }
        match classify_return(&signature.output) {
            Ok(found) => ret = found,
            Err(violation) => problems.push(format!("return type: {}", violation.message)),
        }
    }

    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(ExportSpec {
        name,
        package: symbol.id.package.clone(),
        module: symbol.id.module.clone(),
        domain: attr.domain,
        capability: attr.capability,
        description: attr.description,
        requires: attr.requires,
        ensures: attr.ensures,
        params,
        ret,
        file: symbol.file.clone(),
        line: symbol.line,
    })
}

/// Parses the normalized signature stored in the graph (`pub fn f(x:&str)->u32`).
fn parse_signature(text: &str) -> Result<syn::Signature, String> {
    let start = text
        .find("fn ")
        .or_else(|| text.find("fn("))
        .ok_or_else(|| format!("cannot find `fn` in signature `{text}`"))?;
    syn::parse_str::<syn::Signature>(&text[start..])
        .map_err(|error| format!("cannot parse signature `{text}`: {error}"))
}

/// Writes generated files into `out_dir`, replacing previous output.
pub fn write(out_dir: &Path, files: &[GeneratedFile]) -> std::io::Result<Vec<String>> {
    std::fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();
    for file in files {
        std::fs::write(out_dir.join(&file.name), &file.contents)?;
        written.push(file.name.clone());
    }
    Ok(written)
}

/// Records where the output went, in `state_dir/manifest.json`, which `doctor` reads.
///
/// The recorded manifest is the generated one plus an `out` field giving the
/// output directory, so the bindings can live anywhere (for example beside the host crate).
pub fn record_state(
    state_dir: &Path,
    out_dir: &Path,
    files: &[GeneratedFile],
) -> std::io::Result<()> {
    let manifest = files
        .iter()
        .find(|file| file.name == "manifest.json")
        .ok_or_else(|| std::io::Error::other("generated manifest is missing"))?;
    let mut value: serde_json::Value = serde_json::from_str(&manifest.contents)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    value["out"] = serde_json::Value::String(out_dir.display().to_string());
    std::fs::create_dir_all(state_dir)?;
    let text = serde_json::to_string_pretty(&value)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    std::fs::write(state_dir.join("manifest.json"), text + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_parser_accepts_normalized_text() {
        let sig = parse_signature("pub fn load_cog(path:&str)->StrataBuffer").unwrap();
        assert_eq!(sig.ident, "load_cog");
        assert_eq!(sig.inputs.len(), 1);
    }

    #[test]
    fn reserved_names_cover_shim_locals() {
        assert!(RESERVED_PARAM_NAMES.contains(&"token"));
        assert!(RESERVED_PARAM_NAMES.contains(&"gateway"));
    }
}
