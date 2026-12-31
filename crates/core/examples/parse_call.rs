//! Parses newline-delimited `{"tool": "...", "args": {...}}` calls through Knujia's real parser.

use knujia_core::commands::{Call, Mark};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let out = check(&line);
        _ = writeln!(stdout, "{out}");
    }
}

fn check(line: &str) -> Value {
    let Ok(input) = serde_json::from_str::<Value>(line) else {
        return json!({ "ok": false, "code": "bad_json", "error": "Input is not valid JSON." });
    };
    let Some(tool) = input.get("tool").and_then(Value::as_str) else {
        return json!({ "ok": false, "code": "no_tool", "error": "Missing tool name." });
    };
    let args = input.get("args").cloned().unwrap_or_else(|| json!({}));
    match Call::read(tool, args) {
        Ok(call) if call.command().is(Mark::Person) || call.command().is(Mark::Internal) => {
            json!({ "ok": false, "code": "unknown_command", "error": format!("There is no tool \"{tool}\".") })
        }
        Ok(call) => {
            let args = match &call {
                Call::Start(a) => serde_json::to_value(a),
                Call::Save(a) => serde_json::to_value(a),
                Call::Land(a) => serde_json::to_value(a),
                Call::Undo(a) => serde_json::to_value(a),
                Call::Say(a) => serde_json::to_value(a),
                Call::Task(a) => serde_json::to_value(a),
                Call::Review(a) => serde_json::to_value(a),
                Call::Show(a) => serde_json::to_value(a),
                _ => Ok(json!({})),
            }
            .unwrap_or_else(|_| json!({}));
            json!({ "ok": true, "tool": call.command().name, "args": args })
        }
        Err(err) => json!({ "ok": false, "code": err.code, "error": err.message }),
    }
}
