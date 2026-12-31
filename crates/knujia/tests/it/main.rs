//! The real program, from the outside.

mod attack;
#[path = "../../../hub/tests/it/hints.rs"]
mod hints;
mod mcp;
mod person;
mod player;
mod plug;
mod storm;
mod stories;
mod truth;
mod team;
mod world;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Runs `knujia` and gives what it printed, and whether it was content.
fn knujia(dir: &Path, words: &[&str], input: &str) -> (String, bool) {
    let mut child = command(dir).args(words).spawn().unwrap();
    // It may be done before it has read everything.
    _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    (String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), out.status.success())
}

/// With a home of its own, and nothing from the agent who runs these tests.
fn command(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_knujia"));
    // Behind a wall, as in a check, only the directory in TMPDIR can be written.
    command.current_dir(dir).env_clear().env("HOME", dir).env("TMPDIR", std::env::temp_dir()).env("KNUJIA_HOME", dir.join("home")).env("KNUJIA_PATIENCE_MS", "60000").env("PATH", "/usr/bin:/bin");
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

#[test]
fn help_names_every_word() {
    let dir = tempfile::tempdir().unwrap();
    let (help, ok) = knujia(dir.path(), &["help"], "");
    assert!(ok);
    for word in ["start", "save", "land", "undo", "say", "task", "review", "show"] {
        assert!(help.contains(&format!("\n  {word} ")), "{word}");
    }
    assert!(!help.contains("recall") && !help.contains("  keep"));
    // What nobody needs by heart is only named, and tells about itself when asked.
    assert!(help.contains(" bring_in, ") && help.contains(" connect, ") && help.lines().count() < 20, "{help}");
    assert!(knujia(dir.path(), &["help", "connect"], "").0.starts_with("knujia connect\n\nTell "));
    let (land, _) = knujia(dir.path(), &["help", "land"], "");
    assert!(land.starts_with("knujia land <summary> <why>\n") && land.contains("--ruled_out"), "{land}");
    assert_eq!(knujia(dir.path(), &["land", "--help"], ""), (land, true));
}

#[test]
fn mistakes_say_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let run = |words: &[&str]| knujia(dir.path(), words, "");
    assert_eq!(run(&["comit"]), ("error: There is no command \"comit\".\nnext:\n- knujia help\n".into(), false));
    assert_eq!(run(&["land", "a"]), ("error: \"why\" is missing.\nnext:\n- The reason. Whoever merges with this later reads it.\n".into(), false));
    for words in [["land", "a", "--json"], ["--json", "land", "a"]] {
        let (json, ok) = run(&words);
        assert!(!ok && json.contains("\"code\": \"bad_input\""), "{json}");
    }
    assert!(run(&["--as", "ann", "bring-inn"]).0.contains("no command \"bring-inn\""));
    assert!(run(&["--as", "ann"]).0.contains("is not part of a Knujia project"));
    assert!(run(&["show"]).0.contains("is not part of a Knujia project"));
}

#[test]
fn a_hook_is_never_in_the_way() {
    let dir = tempfile::tempdir().unwrap();
    for input in ["", "nope", "[]", "{\"hook_event_name\":\"PreToolUse\"}", "{\"hook_event_name\":\"PreToolUse\",\"session_id\":\"x\",\"cwd\":\"/\",\"tool_name\":\"Edit\",\"tool_input\":7}"] {
        assert_eq!(knujia(dir.path(), &["hook"], input), (String::new(), true), "{input}");
    }
}
