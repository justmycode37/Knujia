use crate::knujia;
use serde_json::{Value, json};

/// Sends these messages and gives the answers in the order they came.
fn talk(messages: &[Value]) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    knujia(dir.path(), &["mcp"], &input).0.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn a_program_gets_to_know_us() {
    let answers = talk(&[
        json!({ "jsonrpc": "2.0", "id": "probe", "method": "server/discover" }),
        json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "clientInfo": { "name": "x" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        json!("nonsense"),
    ]);
    assert_eq!(answers[0]["error"]["code"], -32601);
    assert_eq!(answers[1]["result"]["protocolVersion"], "2025-06-18");
    let instructions = answers[1]["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("Edit only in that directory"));
    let tools = answers[2]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    let compact_tools = answers[2]["result"]["tools"].to_string().len();
    let total = compact_tools + instructions.len();
    assert!(total <= 5608, "Tool definitions ({compact_tools}) + guide ({}) = {total} chars (limit 5608).", instructions.len());
    assert_eq!(answers[3]["error"]["code"], -32700);
    assert_eq!(answers.len(), 4);
}

#[test]
fn a_failed_call_says_what_to_do() {
    let call = |id: u32, name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let answers = talk(&[call(1, "policy", json!({})), call(2, "commit", json!({})), call(3, "show", json!({}))]);
    assert_eq!(answers.len(), 3);
    for answer in answers {
        assert_eq!(answer["result"]["isError"], true);
        assert!(answer["result"]["content"][0]["text"].as_str().unwrap().starts_with("error: "), "{answer}");
    }
}
