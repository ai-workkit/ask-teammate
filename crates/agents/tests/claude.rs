//! 시험 자료는 모두 지어낸 것. 모양만 Claude Code 2.1.358의 시험 세션을 따름

use askt_agents::{Error, Limits, Record, Tool, What, claude};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use tempfile::TempDir;

const SECRET: &str = "비밀스러운-대화-내용";

fn row(kind: &str, extra: Value) -> Value {
    let mut base = json!({
        "type": kind, "version": "2.1.358", "sessionId": "s-1", "uuid": "u",
        "timestamp": "2027-01-04T10:00:00Z", "cwd": "/work/repo", "gitBranch": "main",
        "isSidechain": false,
    });
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

fn user(content: Value, extra: Value) -> Value {
    let mut r = row("user", extra);
    r["message"] = json!({"role": "user", "content": content});
    r
}

fn says(text: &str) -> Value {
    user(json!(text), json!({"promptSource": "sdk"}))
}

fn ai(block: Value) -> Value {
    row(
        "assistant",
        json!({"message": {"role": "assistant", "content": [block]}}),
    )
}

fn call(id: &str, name: &str, input: Value) -> Value {
    ai(json!({"type": "tool_use", "id": id, "name": name, "input": input}))
}

fn result(id: &str, error: bool, content: &str, extra: Value) -> Value {
    user(
        json!([{"type": "tool_result", "tool_use_id": id, "is_error": error, "content": content}]),
        extra,
    )
}

fn attachment(a: Value) -> Value {
    row("attachment", json!({"attachment": a}))
}

fn file(rows: &[Value], tail: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(&path, body + tail).unwrap();
    (dir, path)
}

fn read_with(rows: &[Value], tail: &str, limits: Limits) -> Result<Record, Error> {
    let (dir, path) = file(rows, tail);
    claude::read(dir.path(), &path, limits)
}

fn read(rows: &[Value]) -> Result<Record, Error> {
    read_with(rows, "", Limits::default())
}

fn whats(r: &Record) -> Vec<What> {
    r.events.iter().map(|e| e.what.clone()).collect()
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
        json!({"type": "mode", "mode": "default", "sessionId": "s-1"}),
        attachment(json!({"type": "environment"})),
        says("값을 고쳐 줘"),
        ai(json!({"type": "thinking", "thinking": "", "signature": "x"})),
        ai(json!({"type": "text", "text": "읽어 볼게요"})),
        call("t1", "Read", json!({"file_path": "/work/repo/a.sh"})),
        result("t1", false, "1", json!({})),
        attachment(json!({"type": "queued_command", "commandMode": "prompt", "prompt": "짧게"})),
        attachment(
            json!({"type": "queued_command", "commandMode": "task-notification", "prompt": "알림"}),
        ),
        call("t2", "Edit", json!({"file_path": "/work/repo/a.sh"})),
        result("t2", false, "ok", json!({})),
        call("t3", "Bash", json!({"command": "ls nope"})),
        result("t3", true, "Exit code 2\nls: nope", json!({})),
        call("t4", "Bash", json!({"command": "git log"})),
        result(
            "t4",
            false,
            "abc",
            json!({"toolUseResult": {"interrupted": false}}),
        ),
        call(
            "t5",
            "Grep",
            json!({"pattern": "x", "path": "/work/repo/src"}),
        ),
        result("t5", false, "", json!({})),
        call("t6", "mcp__x__y", json!({"q": 1})),
        result("t6", false, "", json!({})),
        row("system", json!({"subtype": "compact_boundary"})),
        user(json!("요약 글"), json!({"isCompactSummary": true})),
        user(json!("훅이 넣은 글"), json!({"isMeta": true})),
        user(json!("<command-name>/compact</command-name>"), json!({})),
        user(
            json!("<local-command-stdout>Compacted </local-command-stdout>"),
            json!({}),
        ),
        user(
            json!("<task-notification>"),
            json!({"promptSource": "system"}),
        ),
    ])
    .unwrap();

    assert_eq!(record.tool, Tool::ClaudeCode);
    assert_eq!(record.tool_version, "2.1.358");
    assert_eq!(record.session_id, "s-1");
    assert_eq!(record.commit, None);
    assert!(!record.cut_tail);
    assert_eq!(
        whats(&record),
        [
            What::Person("값을 고쳐 줘".into()),
            What::Ai("읽어 볼게요".into()),
            What::Read("/work/repo/a.sh".into()),
            What::Unattributed("짧게".into()),
            What::Edit("/work/repo/a.sh".into()),
            command("ls nope", Some(2)),
            command("git log", Some(0)),
            What::Read("/work/repo/src".into()),
            What::Summary("요약 글".into()),
        ]
    );
    let first = &record.events[0];
    assert_eq!(first.at, "2027-01-04T10:00:00Z");
    assert_eq!(first.cwd.as_deref(), Some("/work/repo"));
    assert_eq!(first.branch.as_deref(), Some("main"));
}

/// 거절됐거나 결과가 없는 호출은 읽었다고, 끝났다고 하지 않음
#[test]
fn only_what_happened_is_reported() {
    let record = read(&[
        call("t1", "Read", json!({"file_path": "/etc/x"})),
        result(
            "t1",
            true,
            "Permission to use Read has been denied",
            json!({}),
        ),
        call("t2", "Bash", json!({"command": "rm x"})),
        result(
            "t2",
            true,
            "Permission to use Bash has been denied",
            json!({}),
        ),
        call("t3", "Bash", json!({"command": "sleep 9"})),
        result(
            "t3",
            false,
            "",
            json!({"toolUseResult": {"interrupted": false, "backgroundTaskId": "b1"}}),
        ),
        call("t4", "Edit", json!({"file_path": "/work/repo/a"})),
        call("t5", "Bash", json!({"command": "make"})),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            command("rm x", None),
            command("sleep 9", None),
            command("make", None)
        ]
    );
}

#[test]
fn an_unknown_shape_stops_and_says_where_without_the_content() {
    let cases = [
        (
            json!({"type": "new-row", "message": {"role": "user", "content": SECRET}}),
            "type",
            "new-row",
        ),
        (
            attachment(json!({"type": "new_attachment", "prompt": SECRET})),
            "attachment.type",
            "new_attachment",
        ),
        (
            attachment(
                json!({"type": "queued_command", "commandMode": "new-mode", "prompt": SECRET}),
            ),
            "attachment.commandMode",
            "new-mode",
        ),
        (
            attachment(
                json!({"type": "queued_command", "commandMode": "prompt", "prompt": SECRET, "origin": {"kind": "robot"}}),
            ),
            "origin.kind",
            "robot",
        ),
        (
            ai(json!({"type": "new_block", "text": SECRET})),
            "message.content.type",
            "new_block",
        ),
        (
            user(json!(SECRET), json!({"promptSource": "telepathy"})),
            "promptSource",
            "telepathy",
        ),
        (
            user(json!(SECRET), json!({"origin": {"kind": "robot"}})),
            "origin.kind",
            "robot",
        ),
        (
            user(json!([{"type": "new_block"}]), json!({})),
            "message.content.type",
            "new_block",
        ),
        (
            ai(json!({"type": "text", "text": {"k": SECRET}})),
            "message.content.text",
            "묶음",
        ),
        (
            ai(json!({"type": SECRET})),
            "message.content.type",
            "(이름이 아닌 값)",
        ),
        (
            row("user", json!({"isSidechain": true})),
            "isSidechain",
            "true",
        ),
    ];
    for (bad, at, found) in cases {
        let err = read(&[says("앞 줄"), bad]).unwrap_err();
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
                    ("2.1.358", 2, at, found)
                );
            }
            other => panic!("{at}: {other:?}"),
        }
    }
}

#[test]
fn unrelated_new_kinds_are_counted_not_read() {
    let mut rows = vec![says("앞 줄")];
    // 대화형에서 본 종류. 아는 것이라 세지 않음
    for kind in [
        "permission-mode",
        "ai-title",
        "pr-link",
        "curious-sprout",
        "file-history-snapshot",
        "file-history-delta",
        "artifact-autoreact-ledger",
    ] {
        rows.push(json!({"type": kind, "sessionId": "s-1"}));
    }
    for kind in [
        "task_status",
        "auto_mode",
        "auto_mode_rules",
        "account_memory_recall",
        "invoked_skills",
        "edited_text_file",
        "command_permissions",
        "memory_location_notice",
        "silent_turn_reminder",
    ] {
        rows.push(attachment(json!({"type": kind})));
    }
    rows.push(json!({"type": "tomorrow-row", "x": SECRET}));
    rows.push(json!({"type": "tomorrow-row"}));
    rows.push(json!({"type": SECRET}));
    rows.push(attachment(
        json!({"type": "tomorrow_attachment", "content": "x"}),
    ));
    rows.push(user(
        json!([{"type": "image", "source": {}}]),
        json!({"promptSource": "typed"}),
    ));
    rows.push(ai(json!({"type": "redacted_thinking", "data": "x"})));
    let record = read(&rows).unwrap();
    assert_eq!(whats(&record), [What::Person("앞 줄".into())]);
    let counted: Vec<(&str, usize)> = record
        .unknown
        .iter()
        .map(|(k, n)| (k.as_str(), *n))
        .collect();
    assert_eq!(
        counted,
        [
            ("attachment.type=tomorrow_attachment", 1),
            ("content.type=image", 1),
            ("type=(이름이 아닌 값)", 1),
            ("type=tomorrow-row", 2),
        ]
    );
}

#[test]
fn only_a_human_origin_is_a_persons_word() {
    let from = |kind: &str, extra: Value| {
        let mut r = user(json!(format!("{kind} 글")), extra);
        r["origin"] = json!({"kind": kind});
        r
    };
    let queued = |mode: &str, origin: Value, text: &str| {
        attachment(
            json!({"type": "queued_command", "commandMode": mode, "origin": origin, "prompt": text}),
        )
    };
    let record = read(&[
        from("human", json!({"promptSource": "typed"})),
        from("human", json!({"promptSource": "suggestion_accepted"})),
        from("human", json!({"promptSource": "queued"})),
        from("human", json!({"promptSource": "system"})),
        from("peer", json!({"promptSource": "typed"})),
        from("task-notification", json!({"promptSource": "system"})),
        from("auto-continuation", json!({})),
        user(json!("typed"), json!({"promptSource": "typed"})),
        user(json!("sdk"), json!({"promptSource": "sdk"})),
        user(json!("system"), json!({"promptSource": "system"})),
        user(json!("이름 없는 글"), json!({})),
        user(
            json!([{"type": "text", "text": "[Request interrupted by user]"}]),
            json!({}),
        ),
        user(
            json!([{"type": "text", "text": "다른 에이전트"}]),
            json!({"origin": {"kind": "peer"}}),
        ),
        queued("prompt", json!({"kind": "human"}), "끼어든 사람"),
        queued("prompt", json!({"kind": "peer"}), "끼어든 에이전트"),
        queued(
            "task-notification",
            json!({"kind": "task-notification"}),
            "알림",
        ),
        queued("prompt", Value::Null, "끼어든 누군가"),
        attachment(
            json!({"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "human"},
                          "prompt": [{"type": "text", "text": "그림과 함께"}, {"type": "image"}]}),
        ),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            What::Person("human 글".into()),
            What::Suggested("human 글".into()),
            What::Person("human 글".into()),
            What::Person("human 글".into()),
            What::Person("typed".into()),
            What::Person("sdk".into()),
            What::Unattributed("이름 없는 글".into()),
            What::Person("끼어든 사람".into()),
            What::Unattributed("끼어든 누군가".into()),
            What::Person("그림과 함께".into()),
        ]
    );
    assert_eq!(record.skipped.get("peer"), Some(&3));
    assert_eq!(record.skipped.get("task-notification"), Some(&2));
    assert_eq!(record.skipped.get("auto-continuation"), Some(&1));
    assert_eq!(record.skipped.get("system"), Some(&1));
}

#[test]
fn a_line_still_being_written_is_left_out() {
    let cut = format!("{{\"type\":\"user\",\"message\":\"{SECRET}");
    let record = read_with(&[says("앞 줄")], &cut, Limits::default()).unwrap();
    assert!(record.cut_tail);
    assert_eq!(whats(&record), [What::Person("앞 줄".into())]);
}

#[test]
fn a_broken_line_in_the_middle_stops() {
    let tail = format!("{{\"a\":\"{SECRET}\n{}\n", says("뒤"));
    let err = read_with(&[says("앞")], &tail, Limits::default()).unwrap_err();
    assert!(!format!("{err} {err:?}").contains(SECRET));
    assert!(matches!(err, Error::Broken { line: 2, .. }), "{err:?}");
}

#[test]
fn size_and_depth_are_bounded() {
    let small = |line_bytes, total_bytes| Limits {
        line_bytes,
        total_bytes,
    };
    let rows = [says(&"가".repeat(200))];
    assert_eq!(
        read_with(&rows, "", small(100, 1 << 20)).unwrap_err(),
        Error::LineTooLong { line: 1 }
    );
    let rows = [says("a"), says("b"), says("c")];
    assert_eq!(
        read_with(&rows, "", small(1 << 20, 500)).unwrap_err(),
        Error::TooLarge
    );
    let deep = format!("{}{}\n", "[".repeat(100_000), "]".repeat(100_000));
    let err = read_with(&[], &deep, Limits::default()).unwrap_err();
    assert!(matches!(err, Error::Broken { line: 1, .. }), "{err:?}");
}

#[test]
fn files_outside_the_record_folder_are_refused() {
    let (outside, path) = file(&[says("밖")], "");
    let root = tempfile::tempdir().unwrap();
    let link = root.path().join("link.jsonl");
    symlink(&path, &link).unwrap();
    let folder = root.path().join("folder");
    symlink(outside.path(), &folder).unwrap();
    for p in [path.clone(), link, folder.join("s.jsonl")] {
        let got = claude::read(root.path(), &p, Limits::default());
        assert_eq!(got.unwrap_err(), Error::Outside, "{p:?}");
    }
    fs::create_dir(root.path().join("d")).unwrap();
    let got = claude::read(root.path(), &root.path().join("d"), Limits::default());
    assert_eq!(got.unwrap_err(), Error::NotAFile);
}

#[test]
fn a_file_without_a_session_is_an_unknown_shape() {
    let err = read(&[json!({"type": "mode", "sessionId": "s"})]).unwrap_err();
    assert!(matches!(err, Error::Shape { .. }), "{err:?}");
}
