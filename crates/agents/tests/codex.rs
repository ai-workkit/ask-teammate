//! 시험 자료는 모두 지어낸 것. 모양만 codex-cli 0.179.0의 시험 세션을 따름

use askt_agents::{Error, Limits, Record, Tool, What, codex};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;

const SECRET: &str = "비밀스러운-대화-내용";

fn row(kind: &str, payload: Value) -> Value {
    json!({"timestamp": "2027-01-04T10:00:00Z", "ordinal": 1, "type": kind, "payload": payload})
}

fn meta() -> Value {
    row(
        "session_meta",
        json!({"id": "c-1", "cli_version": "0.179.0", "cwd": "/work/repo",
               "git": {"commit_hash": "a91f03c", "branch": "main"}}),
    )
}

fn item(item: Value) -> Value {
    row("event_msg", json!({"type": "item_completed", "item": item}))
}

fn user(text: &str) -> Value {
    item(json!({"type": "UserMessage", "content": [{"type": "text", "text": text}]}))
}

fn agent(text: &str) -> Value {
    item(json!({"type": "AgentMessage", "content": [{"type": "Text", "text": text}]}))
}

fn run(command: &[&str], extra: Value) -> Value {
    let mut i = json!({"type": "CommandExecution", "command": command,
                       "cwd": "file:///work/repo/sub", "parsed_cmd": [], "status": "completed"});
    i.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    item(i)
}

fn read(rows: &[Value]) -> Result<Record, Error> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(&path, body).unwrap();
    codex::read(dir.path(), &path, Limits::default())
}

fn command(command: &str, exit_code: Option<i32>) -> What {
    What::Command {
        command: command.to_owned(),
        exit_code,
    }
}

#[test]
fn reads_words_paths_and_commands() {
    let record = read(&[
        meta(),
        row("event_msg", json!({"type": "task_started"})),
        row("turn_context", json!({"cwd": "/work/repo"})),
        row("world_state", json!({})),
        row(
            "response_item",
            json!({"type": "message", "role": "developer", "content": []}),
        ),
        user("값을 고쳐 줘"),
        agent("읽어 볼게요"),
        run(
            &["/bin/zsh", "-lc", "cat a.sh"],
            json!({"exit_code": 0, "parsed_cmd": [
                {"type": "read", "path": "a.sh"},
                {"type": "read", "path": "/etc/hosts"},
                {"type": "unknown", "cmd": "x"},
            ]}),
        ),
        item(json!({"type": "ContextCompaction"})),
        row(
            "compacted",
            json!({"message": "", "replacement_history": []}),
        ),
        item(json!({"type": "FileChange", "status": "completed",
                    "changes": {"/work/repo/a.sh": {"type": "update"}}})),
        item(json!({"type": "FileChange", "status": "declined",
                    "changes": {"/work/repo/b.sh": {"type": "update"}}})),
        run(
            &["ls", "nope"],
            json!({"exit_code": 2, "status": "failed",
                                     "parsed_cmd": [{"type": "read", "path": "nope"}]}),
        ),
        run(&["sleep", "9"], json!({"status": "declined"})),
        row("event_msg", json!({"type": "task_complete"})),
        row("token_usage_record", json!({})),
    ])
    .unwrap();

    assert_eq!(record.tool, Tool::Codex);
    assert_eq!(record.tool_version, "0.179.0");
    assert_eq!(record.session_id, "c-1");
    assert_eq!(record.commit.as_deref(), Some("a91f03c"));
    assert_eq!(record.forked_from, None);
    let whats: Vec<What> = record.events.iter().map(|e| e.what.clone()).collect();
    assert_eq!(
        whats,
        [
            What::Person("값을 고쳐 줘".into()),
            What::Ai("읽어 볼게요".into()),
            command("cat a.sh", Some(0)),
            What::Read("/work/repo/sub/a.sh".into()),
            What::Read("/etc/hosts".into()),
            What::Edit("/work/repo/a.sh".into()),
            command("ls nope", Some(2)),
            command("sleep 9", None),
        ]
    );
    assert_eq!(record.events[0].cwd.as_deref(), Some("/work/repo"));
    assert_eq!(record.events[2].cwd.as_deref(), Some("/work/repo/sub"));
    assert_eq!(record.events[0].branch.as_deref(), Some("main"));
}

#[test]
fn a_forked_session_names_its_parent() {
    let mut m = meta();
    m["payload"]["forked_from_id"] = json!("c-0");
    m["payload"].as_object_mut().unwrap().remove("git");
    let record = read(&[m, user("질문")]).unwrap();
    assert_eq!(record.forked_from.as_deref(), Some("c-0"));
    assert_eq!(record.commit, None);
}

#[test]
fn an_unknown_shape_stops_and_says_where_without_the_content() {
    let cases = [
        (
            row("new_row", json!({"message": SECRET})),
            "type",
            "new_row",
        ),
        (
            row("event_msg", json!({"type": "new_event", "message": SECRET})),
            "payload.type",
            "new_event",
        ),
        (
            row("response_item", json!({"type": "new_item", "role": "user"})),
            "payload.type",
            "new_item",
        ),
        (
            item(json!({"type": "NewItem", "content": [{"type": "Text", "text": SECRET}]})),
            "item.type",
            "NewItem",
        ),
        (
            item(json!({"type": "FileChange", "status": "maybe", "changes": {}})),
            "item.status",
            "maybe",
        ),
        (
            item(json!({"type": "UserMessage", "content": [{"type": "new_block"}]})),
            "item.content.type",
            "new_block",
        ),
        (
            item(json!({"type": "AgentMessage", "content": [{"type": "Text", "text": 3}]})),
            "item.content.text",
            "수",
        ),
        (run(&[], json!({"command": SECRET})), "item.command", "글"),
        (
            run(&["a"], json!({"exit_code": SECRET})),
            "item.exit_code",
            "글",
        ),
        (
            item(json!({"type": "FileChange", "status": "completed", "changes": [SECRET]})),
            "item.changes",
            "목록",
        ),
    ];
    for (bad, at, found) in cases {
        let err = read(&[meta(), bad]).unwrap_err();
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(SECRET), "{shown}");
        match err {
            Error::Shape {
                version,
                line,
                at: a,
                found: f,
                ..
            } => {
                assert_eq!(
                    (version.as_str(), line, a, f.as_str()),
                    ("0.179.0", 2, at, found)
                );
            }
            other => panic!("{at}: {other:?}"),
        }
    }
}

#[test]
fn a_record_must_start_with_the_session() {
    for rows in [vec![user("x")], vec![]] {
        let err = read(&rows).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Shape {
                    at: "session_meta",
                    ..
                }
            ),
            "{err:?}"
        );
    }
}

/// 대화를 담는 자리가 바뀌면 빈 기록이 되지 않고 멈춤
#[test]
fn answers_only_outside_the_known_place_stop() {
    let answer = row(
        "response_item",
        json!({"type": "message", "role": "assistant", "content": []}),
    );
    let err = read(&[meta(), answer]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Shape {
                at: "item_completed",
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn files_outside_the_record_folder_are_refused() {
    let outside = tempfile::tempdir().unwrap();
    let path = outside.path().join("r.jsonl");
    fs::write(&path, format!("{}\n", meta())).unwrap();
    let root = tempfile::tempdir().unwrap();
    let link = root.path().join("link.jsonl");
    symlink(&path, &link).unwrap();
    let got = codex::read(root.path(), &link, Limits::default());
    assert_eq!(got.unwrap_err(), Error::Outside);
}

#[test]
fn unrelated_new_kinds_are_counted_not_read() {
    let mut rows = vec![meta(), user("질문"), agent("답")];
    for kind in [
        "custom_tool_call",
        "custom_tool_call_output",
        "function_call",
        "function_call_output",
        "reasoning",
        "message",
        "additional_tools",
        "configuration_update",
        "compaction",
    ] {
        rows.push(row("response_item", json!({"type": kind})));
    }
    rows.push(row("event_msg", json!({"type": "raw_response_completed"})));
    rows.push(row(
        "event_msg",
        json!({"type": "tomorrow_event", "x": SECRET}),
    ));
    rows.push(row("response_item", json!({"type": "tomorrow_item"})));
    rows.push(row("tomorrow_row", json!({})));
    for kind in ["McpToolCall", "WebSearch", "McpToolCall"] {
        rows.push(item(json!({"type": kind, "result": SECRET})));
    }
    rows.push(item(
        json!({"type": "UserMessage", "content": [{"type": "local_image"}]}),
    ));
    let record = read(&rows).unwrap();
    assert_eq!(record.events.len(), 2);
    let counted: Vec<(&str, usize)> = record
        .unknown
        .iter()
        .map(|(k, n)| (k.as_str(), *n))
        .collect();
    assert_eq!(
        counted,
        [
            ("content.type=local_image", 1),
            ("event_msg=tomorrow_event", 1),
            ("item.type=McpToolCall", 2),
            ("item.type=WebSearch", 1),
            ("response_item=tomorrow_item", 1),
            ("type=tomorrow_row", 1),
        ]
    );
}

/// `source`가 묶음이면 하위 에이전트일 수 있어 사람의 말로 적지 않음
#[test]
fn a_session_started_by_an_agent_has_no_persons_words() {
    let mut m = meta();
    m["payload"]["source"] = json!({"subagent": {}});
    let record = read(&[m, user("시킨 일")]).unwrap();
    assert_eq!(record.events[0].what, What::Unattributed("시킨 일".into()));
    for source in ["cli", "exec", "vscode"] {
        let mut m = meta();
        m["payload"]["source"] = json!(source);
        let record = read(&[m, user("사람")]).unwrap();
        assert_eq!(
            record.events[0].what,
            What::Person("사람".into()),
            "{source}"
        );
    }
}
