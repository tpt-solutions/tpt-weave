//! `tpt-weave bindgen` — generate polyglot bindings from `#[weave_export]` symbols.

use super::Rendered;
use crate::args::Cli;
use crate::error::CliError;
use crate::workspace::Workspace;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::PathBuf;
use tpt_weave_bindgen::{STATE_DIR, extract, generate, record_state, write};
use tpt_weave_graph::{GraphError, RepositoryGraph, graph_path};

pub fn run(cli: &Cli, out: Option<&str>, host: Option<&str>) -> Result<Rendered, CliError> {
    let root = Workspace::canonical_root(&cli.path)?;
    let graph = match RepositoryGraph::load(graph_path(&root)) {
        Ok(graph) => graph,
        Err(GraphError::SchemaMismatch { .. }) | Err(_) => {
            return Err(CliError::not_found(
                "no usable index; run `tpt-weave index` first",
            ));
        }
    };

    let extraction = extract(&graph, &root);
    if !extraction.diagnostics.is_empty() {
        let details: Vec<String> = extraction
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect();
        return Err(CliError::internal(format!(
            "{} #[weave_export] symbol(s) violate the zero-copy FFI policy: {}",
            details.len(),
            details.join("; ")
        )));
    }

    let packages: BTreeSet<&str> = extraction
        .exports
        .iter()
        .map(|export| export.package.as_str())
        .collect();
    if extraction.exports.is_empty() {
        return Ok(Rendered::new(
            "no #[weave_export] functions found; nothing generated",
            json!({"exports": 0, "files": []}),
        ));
    }
    let host = match host {
        Some(host) => host.to_string(),
        None if packages.len() == 1 => packages
            .iter()
            .next()
            .copied()
            .unwrap_or_default()
            .to_string(),
        None => {
            return Err(CliError::usage(format!(
                "exports come from {} packages; choose the hosting crate with --host <package>",
                packages.len()
            )));
        }
    };
    if !packages.contains(host.as_str()) {
        return Err(CliError::usage(format!(
            "--host `{host}` does not export anything; exporting packages: {}",
            packages.iter().copied().collect::<Vec<_>>().join(", ")
        )));
    }

    let out_dir: PathBuf = match out {
        Some(dir) => PathBuf::from(dir),
        None => root.join(".tpt-weave").join("ffi"),
    };
    let files = generate(&extraction.exports, &host);
    let written = write(&out_dir, &files).map_err(|error| {
        CliError::internal(format!("cannot write {}: {error}", out_dir.display()))
    })?;
    record_state(&root.join(STATE_DIR), &out_dir, &files)
        .map_err(|error| CliError::internal(format!("cannot record bindgen state: {error}")))?;

    let human = format!(
        "generated {} file(s) for {} export(s) hosted by `{host}` in {}",
        written.len(),
        extraction.exports.len(),
        out_dir.display()
    );
    let json = json!({
        "exports": extraction.exports.len(),
        "host": host,
        "out": out_dir.display().to_string(),
        "files": written,
    });
    Ok(Rendered::new(human, json).with_detail(format!(
        "exports: {}",
        extraction
            .exports
            .iter()
            .map(|export| export.tool_name())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}
