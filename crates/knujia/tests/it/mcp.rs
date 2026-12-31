use crate::knujia;
use knujia_core::Hash;
use serde_json::{Value, json};

/// Sends these messages and gives the answers in the order they came.
fn talk(messages: &[Value]) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".knujia")).unwrap();
    std::fs::write(dir.path().join(".knujia/config.json"), json!({ "hub": "http://127.0.0.1:9", "project": "p" }).to_string()).unwrap();
    // As if it had been connected before there were marks.
    let folder = dir.path().canonicalize().unwrap();
    let place = dir.path().join("home/places").join(&Hash::of(folder.as_os_str().as_encoded_bytes()).to_string()[..16]);
    std::fs::create_dir_all(place.parent().unwrap()).unwrap();
    std::fs::write(place, json!(folder).to_string()).unwrap();
    talk_in(dir.path(), messages)
}

fn talk_in(dir: &std::path::Path, messages: &[Value]) -> Vec<Value> {
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    knujia(dir, &["mcp"], &input).0.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn in_a_folder_that_is_not_connected_nobody_is_kept_from_git() {
    let dir = tempfile::tempdir().unwrap();
    let hello = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {} });
    let answers = talk_in(dir.path(), &[hello, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })]);
    assert!(answers[0]["result"]["instructions"].as_str().unwrap().ends_with("Git is fine."));
    assert_eq!(answers[1]["result"]["tools"], json!([]));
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
    assert!(instructions.contains("Knujia replaces Git"));
    let tools = answers[2]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    let compact_tools = answers[2]["result"]["tools"].to_string().len();
    let total = compact_tools + instructions.len();
    assert!(total <= 5350, "Tool definitions ({compact_tools}) + guide ({}) = {total} chars (limit 5350).", instructions.len());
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
