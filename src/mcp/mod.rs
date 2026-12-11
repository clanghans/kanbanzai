//! `kz mcp`: tools-only MCP server, newline-delimited JSON-RPC 2.0 on stdio.
//! stdout carries protocol messages only, logs go to stderr.
mod tools;

use std::io::{BufRead, Write};

use anyhow::Result;
use serde_json::{Value, json};

use crate::api::Client;
use tools::Server;

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub fn run(client: &Client, orgs: &[String], project: Option<String>) -> Result<()> {
    let server = Server::new(client.clone(), orgs.first().cloned(), project);
    eprintln!(
        "kz mcp: org {}, project {}",
        server
            .org
            .as_deref()
            .unwrap_or("(none, set AZURE_DEVOPS_ORGS)"),
        server
            .project
            .as_deref()
            .unwrap_or("(none, set ADO_PROJECT or pick one in kz)")
    );
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        if let Some(reply) = handle_line(&server, &line?) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// One incoming line to at most one outgoing message.
fn handle_line(server: &Server, line: &str) -> Option<Value> {
    if line.trim().is_empty() {
        return None;
    }
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(error) => return Some(error_reply(&Value::Null, PARSE_ERROR, &error.to_string())),
    };
    let id = message.get("id").cloned();
    let Some(method) = message["method"].as_str() else {
        // Responses to requests we never send are ignored.
        return match id {
            Some(_) if message.get("result").is_some() || message.get("error").is_some() => None,
            id => Some(error_reply(
                &id.unwrap_or(Value::Null),
                INVALID_REQUEST,
                "not a JSON-RPC request",
            )),
        };
    };
    // Notifications (no id) never get a reply, not even for unknown methods.
    let id = id?;
    let params = &message["params"];
    let result = match method {
        "initialize" => Ok(initialize(params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": server.tools})),
        "tools/call" => call_tool(server, params),
        _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => error_reply(&id, code, &message),
    })
}

fn initialize(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or_default();
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|supported| **supported == requested)
        .unwrap_or(&PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "kanbanzai", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// Tool failures are results with `isError`, only malformed calls are JSON-RPC errors.
fn call_tool(server: &Server, params: &Value) -> Result<Value, (i64, String)> {
    let name = params["name"].as_str().ok_or((
        INVALID_PARAMS,
        "tools/call needs a string `name`".to_string(),
    ))?;
    let arguments = match &params["arguments"] {
        Value::Null => json!({}),
        Value::Object(_) => params["arguments"].clone(),
        _ => return Err((INVALID_PARAMS, "`arguments` must be an object".into())),
    };
    let outcome = server
        .call(name, &arguments)
        .ok_or_else(|| (INVALID_PARAMS, format!("unknown tool: {name}")))?;
    let (content, is_error) = match outcome {
        Ok(content) => (content, false),
        Err(error) => (json!({"error": format!("{error:#}")}), true),
    };
    let text = serde_json::to_string_pretty(&content).unwrap_or_default();
    Ok(json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": content,
        "isError": is_error,
    }))
}

fn error_reply(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests;
