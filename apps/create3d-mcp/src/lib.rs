//! Create3D for AI agents, over the Model Context Protocol.
//!
//! The program `create3d-mcp` answers JSON-RPC messages on stdin. Compiled for
//! `wasm32-wasip1-threads`, the same code runs in Node.js instead: `node/` passes each message to
//! [`c3d_reply`], so that one download works on every system.

#![warn(missing_docs)]
// Exported names are what JavaScript calls. Other unsafe code is only in `memory`.
#![allow(unsafe_code)]

mod brief;
#[cfg(any(target_family = "wasm", test))]
mod memory;
mod tools;

#[cfg(target_family = "wasm")]
#[global_allocator]
static MEMORY: memory::Memory = memory::Memory::new();

use std::cell::RefCell;

use serde_json::{json, Value};

/// Start of the line that tells about a breakdown. `node/thread.js` looks for it.
const BREAKDOWN: &str = "create3d broke down";

/// Tell in one line on stderr what broke down, and while doing what.
pub fn explain_breakdowns() {
    std::panic::set_hook(Box::new(|info| {
        let message = info.payload().downcast_ref::<&str>().copied();
        let message = message.or_else(|| info.payload().downcast_ref::<String>().map(|s| &**s));
        eprintln!(
            "{}",
            breakdown(
                c3d_core::parallel::doing().as_deref(),
                message.unwrap_or("unknown"),
                info.location().map(ToString::to_string).as_deref(),
            )
        );
    }));
}

fn breakdown(part: Option<&str>, message: &str, place: Option<&str>) -> String {
    let part = part.map_or(String::new(), |part| {
        format!(" while building part `{part}`")
    });
    let place = place.map_or(String::new(), |place| format!(" ({place})"));
    format!("{BREAKDOWN}{part}: {}{place}", message.replace('\n', " "))
}

const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Answer one line of input, if it needs an answer.
pub fn reply(line: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(message) => handle(&message),
        Err(err) => Some(failure(Value::Null, -32700, &format!("parse error: {err}"))),
    }
}

/// Answer one message; notifications and responses get no reply.
fn handle(message: &Value) -> Option<Value> {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        let is_response = message.get("result").is_some() || message.get("error").is_some();
        return (!is_response).then(|| failure(Value::Null, -32600, "invalid request"));
    };
    let id = message.get("id")?.clone();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOLS
                .into_iter()
                .find(|v| *v == asked)
                .unwrap_or(PROTOCOLS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "create3d", "version": env!("CARGO_PKG_VERSION") },
                "instructions": tools::INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools::definitions() }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(arguments) => arguments.clone(),
            };
            match tools::call(name, arguments) {
                None => return Some(failure(id, -32602, &format!("unknown tool: {name}"))),
                Some(Ok(content)) => json!({ "content": content, "isError": false }),
                Some(Err(message)) => json!({
                    "content": [{ "type": "text", "text": message }],
                    "isError": true,
                }),
            }
        }
        _ => return Some(failure(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn failure(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

thread_local! {
    /// The message from JavaScript, then the answer to it.
    static BUFFER: RefCell<Vec<u8>> = RefCell::default();
}

/// Use this many threads besides this one, which waits for them. JavaScript must have them ready.
#[no_mangle]
pub extern "C" fn c3d_threads(count: usize) {
    explain_breakdowns();
    c3d_core::parallel::set_threads(count);
}

/// Make room for a message of `length` bytes and return where to write it.
#[no_mangle]
pub extern "C" fn c3d_message(length: usize) -> *mut u8 {
    BUFFER.with_borrow_mut(|buffer| {
        *buffer = vec![0; length];
        buffer.as_mut_ptr()
    })
}

/// Answer the message. Returns the length of the answer in bytes, 0 if there is none.
#[no_mangle]
pub extern "C" fn c3d_reply() -> usize {
    BUFFER.with_borrow_mut(|buffer| {
        let answer = reply(&String::from_utf8_lossy(buffer));
        *buffer = answer.map_or(Vec::new(), |answer| answer.to_string().into_bytes());
        buffer.len()
    })
}

/// Where the answer starts.
#[no_mangle]
pub extern "C" fn c3d_answer() -> *const u8 {
    BUFFER.with_borrow(|buffer| buffer.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakdowns_are_told_in_one_line() {
        assert_eq!(
            breakdown(Some("leg"), "one of\nthem: 1", Some("local.rs:55:36")),
            "create3d broke down while building part `leg`: one of them: 1 (local.rs:55:36)"
        );
        assert_eq!(breakdown(None, "no", None), "create3d broke down: no");
        assert!(include_str!("../node/thread.js").contains(BREAKDOWN));
    }
}
