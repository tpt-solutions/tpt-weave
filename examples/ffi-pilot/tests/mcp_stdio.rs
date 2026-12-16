//! End-to-end check of the MCP host over stdio: handshake, tool listing, a
//! successful call through the gateway, and refusals reported as tool errors.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn exchange(stdin: &mut impl Write, lines: &mut impl BufRead, request: Value) -> Value {
    writeln!(stdin, "{request}").expect("write request");
    stdin.flush().expect("flush");
    let mut line = String::new();
    lines.read_line(&mut line).expect("read response");
    serde_json::from_str(&line).expect("response is JSON")
}

#[test]
fn mcp_host_serves_tools_through_the_gateway() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-pilot"))
        .env("PILOT_CLIENT", "test-client")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-pilot");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let init = exchange(
        &mut stdin,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "tpt-weave-ffi-pilot");
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();

    let list = exchange(
        &mut stdin,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    );
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(
        names,
        ["geo_load_cog", "math_checksum", "solver_clamp_step"]
    );

    // Adler-32 of [1, 2, 3] is 0x000D_0007 = 851975.
    let checksum = exchange(
        &mut stdin,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "name": "math_checksum", "arguments": {"data": [1, 2, 3]}}}),
    );
    assert_eq!(checksum["result"]["isError"], false);
    assert_eq!(checksum["result"]["content"][0]["text"], "851975");

    let missing = exchange(
        &mut stdin,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "solver_clamp_step", "arguments": {"value": 5000.0, "min": -1.0, "max": 1.0}}}),
    );
    assert_eq!(missing["result"]["isError"], true);
    assert_eq!(
        missing["result"]["content"][0]["text"],
        "missing argument `step`"
    );

    let unknown = exchange(
        &mut stdin,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
            "name": "nope", "arguments": {}}}),
    );
    assert_eq!(unknown["result"]["isError"], true);
    assert_eq!(
        unknown["result"]["content"][0]["text"],
        "no export named `nope`"
    );

    drop(stdin);
    let status = child.wait().expect("wait for mcp-pilot");
    assert!(status.success(), "mcp-pilot exited with {status}");
}
