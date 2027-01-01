//! 시험 자료는 모두 지어낸 것. 모양만 Claude Code 2.1.358의 시험 세션을 따름

use askt_agents::{Error, Limits, Outcome, Record, Tool, What, claude};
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

fn command(command: &str, outcome: Outcome) -> What {
    What::Command {
        command: command.to_owned(),
        outcome,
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
    assert_eq!(record.session_id.as_deref(), Some("s-1"));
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
            command("ls nope", Outcome::Exited(2)),
            command("git log", Outcome::Exited(0)),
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
    let out = |extra: Value| {
        let mut o = json!({"stdout": "", "stderr": "", "interrupted": false});
        o.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"toolUseResult": o})
    };
    let bash = |id: &str, name: &str| call(id, "Bash", json!({"command": name}));
    let record = read(&[
        call("r", "Read", json!({"file_path": "/etc/x"})),
        result(
            "r",
            true,
            "Permission to use Read has been denied",
            json!({}),
        ),
        bash("a", "denied"),
        result(
            "a",
            true,
            "Permission to use Bash has been denied",
            json!({}),
        ),
        bash("b", "rejected"),
        result(
            "b",
            true,
            "no",
            json!({"permissionDecision": {"decision": "reject"}}),
        ),
        bash("c", "no tool"),
        result(
            "c",
            true,
            "<tool_use_error>Error: No such tool</tool_use_error>",
            json!({}),
        ),
        bash("d", "kind"),
        result("d", true, "x", json!({"toolDenialKind": "permission-rule"})),
        bash("e", "background"),
        result("e", false, "", out(json!({"backgroundTaskId": "b1"}))),
        bash("f", "interrupted"),
        result("f", false, "", out(json!({"interrupted": true}))),
        bash("g", "diff a b"),
        result(
            "g",
            false,
            "1c1",
            out(json!({"returnCodeInterpretation": "Files differ"})),
        ),
        bash("h", "timeout"),
        result(
            "h",
            true,
            "Command timed out",
            json!({"permissionDecision": {"decision": "accept"}}),
        ),
        user(
            json!([{"type": "tool_result", "tool_use_id": "i", "is_error": true,
                    "content": [{"type": "text", "text": "Exit code 2\nx"}]}]),
            json!({}),
        ),
        bash("i", "list content"),
        user(
            json!([{"type": "tool_result", "tool_use_id": "i", "is_error": true,
                    "content": [{"type": "text", "text": "Exit code 2\nx"}]}]),
            json!({}),
        ),
        call("j", "Edit", json!({"file_path": "/work/repo/a"})),
        call("k", "Read", json!({"file_path": "/twice"})),
        call("k", "Read", json!({"file_path": "/twice"})),
        result("k", true, "denied", json!({})),
        bash("l", "no result"),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            command("denied", Outcome::NotRun),
            command("rejected", Outcome::NotRun),
            command("no tool", Outcome::NotRun),
            command("kind", Outcome::NotRun),
            command("background", Outcome::Unknown),
            command("interrupted", Outcome::Unknown),
            command("diff a b", Outcome::Unknown),
            command("timeout", Outcome::Unknown),
            command("list content", Outcome::Exited(2)),
            command("no result", Outcome::Unknown),
        ]
    );
}

/// 줄 사이의 이음(`uuid`, `parentUuid`)을 더함
fn linked(mut row: Value, uuid: &str, parent: Option<&str>) -> Value {
    row["uuid"] = json!(uuid);
    row["parentUuid"] = json!(parent);
    row
}

fn text(t: &str) -> Value {
    ai(json!({"type": "text", "text": t}))
}

#[test]
fn a_rewound_branch_is_not_part_of_the_conversation() {
    let record = read(&[
        linked(says("처음"), "1", None),
        linked(text("답"), "2", Some("1")),
        linked(says("버린 지시"), "3", Some("2")),
        linked(
            call("t", "Bash", json!({"command": "rm old"})),
            "4",
            Some("3"),
        ),
        linked(text("버린 답"), "5", Some("4")),
        linked(says("새 지시"), "6", Some("2")),
        linked(text("새 답"), "7", Some("6")),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            What::Person("처음".into()),
            What::Ai("답".into()),
            What::Person("새 지시".into()),
            What::Ai("새 답".into()),
        ]
    );
    assert_eq!(record.skipped.get("rewound"), Some(&3));
}

#[test]
fn rewinding_the_first_prompt_drops_the_first_branch() {
    let record = read(&[
        linked(says("버린 처음"), "1", None),
        linked(text("버린 답"), "2", Some("1")),
        linked(says("다시 처음"), "3", None),
    ])
    .unwrap();
    assert_eq!(whats(&record), [What::Person("다시 처음".into())]);
}

/// 나란히 부른 도구의 결과 줄은 옆으로 갈라지지만 버린 갈래가 아님
#[test]
fn parallel_tool_calls_are_not_a_rewind() {
    let record = read(&[
        linked(says("둘 다"), "1", None),
        linked(call("a", "Bash", json!({"command": "one"})), "2", Some("1")),
        linked(call("b", "Bash", json!({"command": "two"})), "3", Some("2")),
        linked(result("a", false, "", json!({})), "4", Some("2")),
        linked(text("끝"), "5", Some("4")),
    ])
    .unwrap();
    assert_eq!(record.events.len(), 4, "{:?}", whats(&record));
}

#[test]
fn compaction_and_a_missing_parent_keep_the_earlier_part() {
    let boundary = |uuid: &str, logical: &str| {
        let mut r = linked(
            row("system", json!({"subtype": "compact_boundary"})),
            uuid,
            None,
        );
        if !logical.is_empty() {
            r["logicalParentUuid"] = json!(logical);
        }
        r
    };
    // 이어지는 경계와, 앞을 가리키지 못하는 경계
    for logical in ["2", "gone", ""] {
        let record = read(&[
            linked(says("압축 전"), "1", None),
            linked(text("답"), "2", Some("1")),
            boundary("3", logical),
            linked(
                user(json!("요약"), json!({"isCompactSummary": true})),
                "4",
                Some("3"),
            ),
            linked(says("압축 뒤"), "5", Some("4")),
        ])
        .unwrap();
        assert_eq!(record.events.len(), 4, "{logical}: {:?}", whats(&record));
    }
}

#[test]
fn an_api_error_is_not_an_answer() {
    let mut failed = text("API Error: 529 Overloaded");
    failed["isApiErrorMessage"] = json!(true);
    let record = read(&[says("q"), failed]).unwrap();
    assert_eq!(whats(&record), [What::Person("q".into())]);
}

#[test]
fn the_session_is_named_only_when_it_can_be_told() {
    let parent = |mut r: Value| {
        r["sessionId"] = json!("parent");
        r
    };
    let derived = json!({"type": "derived-from", "sessionId": "s-1", "sessions": []});
    // 파일 이름은 s.jsonl
    let id = |rows: &[Value]| read(rows).unwrap().session_id;
    assert_eq!(id(&[says("a"), says("b")]).as_deref(), Some("s-1"));
    assert_eq!(id(&[parent(says("a")), says("b")]), None);
    assert_eq!(id(&[parent(says("a")), derived.clone()]), None);
    let mut own = says("b");
    own["sessionId"] = json!("s");
    assert_eq!(id(&[parent(says("a")), own]).as_deref(), Some("s"));
}

#[test]
fn a_version_that_is_not_a_name_is_hidden() {
    let mut r = says("a");
    r["version"] = json!(SECRET);
    let err = read(&[r.clone(), json!({"type": "new", "message": 1})]).unwrap_err();
    assert!(!format!("{err} {err:?}").contains(SECRET), "{err:?}");
    assert_ne!(read(&[r]).unwrap().tool_version, SECRET);
}

#[test]
fn a_fifo_is_refused_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f");
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    let (tx, rx) = std::sync::mpsc::channel();
    let root = dir.path().to_owned();
    std::thread::spawn(move || {
        tx.send(claude::read(&root, &path, Limits::default()))
            .unwrap()
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("멈춤");
    assert_eq!(got.unwrap_err(), Error::NotAFile);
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
        (json!({"type": "new-row", "cwd": "/x"}), "type", "new-row"),
        (
            json!({"type": "new-row", "command": SECRET}),
            "type",
            "new-row",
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
    rows.push(attachment(json!({"type": "tomorrow_attachment", "n": 1})));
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
        ..Limits::default()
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

#[test]
fn what_is_taken_out_is_bounded() {
    let limits = Limits {
        result_bytes: 1000,
        ..Limits::default()
    };
    let long = "a".repeat(600);
    assert!(read_with(&[says(&long)], "", limits).is_ok());
    let got = read_with(&[says(&long), says(&long)], "", limits);
    assert_eq!(got.unwrap_err(), Error::ResultTooLarge);
    // 짧은 일이 많아도 걸림
    let many: Vec<Value> = (0..50).map(|_| says("x")).collect();
    assert_eq!(
        read_with(&many, "", limits).unwrap_err(),
        Error::ResultTooLarge
    );
}

/// 312MB짜리 실제 세션이 있어 올린 값
#[test]
fn a_file_of_a_gigabyte_is_allowed() {
    assert_eq!(Limits::default().total_bytes, 1 << 30);
    assert_eq!(Limits::default().result_bytes, 256 << 20);
}

fn human(content: Value) -> Value {
    user(
        content,
        json!({"promptSource": "typed", "origin": {"kind": "human"}}),
    )
}

fn person(t: &str) -> What {
    What::Person(t.into())
}

#[test]
fn what_a_tool_attached_is_not_the_persons_word() {
    let record = read(&[
        human(json!([
            {"type": "text", "text": "<ide_selection>The user selected:\npassword=1</ide_selection>"},
            {"type": "text", "text": "<ide_opened_file>열었음</ide_opened_file>고쳐 줘"},
        ])),
        human(json!("앞 <terminal name=\"a\">출력</terminal> 뒤")),
        human(json!("<browser>쪽</browser><browser_instruction>지시</browser_instruction>")),
        human(json!("<bash-stdout>out</bash-stdout><bash-stderr></bash-stderr>")),
        user(json!("<local-command-stdout>out</local-command-stdout>"), json!({})),
        user(json!("<local-command-caveat>주의</local-command-caveat>"), json!({})),
        user(json!("<bash-input>ls -a</bash-input>"), json!({})),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            person("고쳐 줘"),
            person("앞"),
            person("뒤"),
            command("ls -a", Outcome::Unknown),
        ]
    );
    assert_eq!(record.skipped.get("attached"), Some(&5));
    assert_eq!(record.skipped.get("command-output"), Some(&4));
}

#[test]
fn pasted_text_is_kept_apart_from_what_the_person_typed() {
    let record = read(&[
        human(json!(
            "이거 봐\n<pasted_content id=\"a1\">\n남의 글 <div></div>\n</pasted_content id=\"a1\">\n어때?"
        )),
        human(json!("<pasted_content>id 없음</pasted_content>")),
        human(json!(
            "<pasted_content id=\"k\">a</pasted_content id=\"k\">내 말<pasted_content id=\"k\">b</pasted_content id=\"k\">"
        )),
        user(
            json!("<pasted_content id=\"c\">x</pasted_content id=\"c\">"),
            json!({"origin": {"kind": "peer"}}),
        ),
    ])
    .unwrap();
    let pasted = |s: &str| What::Pasted(s.into());
    assert_eq!(
        whats(&record),
        [
            person("이거 봐"),
            pasted("남의 글 <div></div>"),
            person("어때?"),
            pasted("id 없음"),
            pasted("a"),
            person("내 말"),
            pasted("b"),
        ]
    );
}

#[test]
fn old_and_new_attachments_do_not_stop() {
    let mut rows = vec![says("q")];
    for kind in ["agent-name", "data-flow-incomplete"] {
        rows.push(json!({"type": kind, "sessionId": "s-1"}));
    }
    for (kind, field) in [
        ("file", "content"),
        ("task_reminder", "content"),
        ("nested_memory", "content"),
        ("hook_cancelled", "command"),
        ("batching_reminder_sent", "x"),
        ("bash_output_audience_note", "x"),
        ("session_cron_carry", "x"),
    ] {
        rows.push(attachment(json!({"type": kind, field: "x"})));
    }
    let known = read(&rows).unwrap();
    assert!(known.unknown.is_empty(), "{:?}", known.unknown);
    rows.push(attachment(
        json!({"type": "tomorrow", "content": SECRET, "prompt": SECRET, "role": "user"}),
    ));
    let record = read(&rows).unwrap();
    assert_eq!(whats(&record), [person("q")]);
    assert_eq!(record.unknown.get("attachment.type=tomorrow"), Some(&1));
}

#[test]
fn a_summary_is_not_a_persons_turn() {
    let mut boundary = linked(
        row("system", json!({"subtype": "compact_boundary"})),
        "5",
        None,
    );
    boundary["logicalParentUuid"] = json!("4");
    let record = read(&[
        linked(says("P1"), "1", None),
        linked(text("A2"), "2", Some("1")),
        linked(says("P3"), "3", Some("2")),
        linked(text("A4"), "4", Some("3")),
        boundary,
        linked(
            user(json!("요약"), json!({"isCompactSummary": true})),
            "6",
            Some("5"),
        ),
        linked(says("P7"), "7", Some("4")),
    ])
    .unwrap();
    assert_eq!(record.events.len(), 6, "{:?}", whats(&record));
}

#[test]
fn a_new_top_level_row_with_words_inside_stops() {
    for row in [
        json!({"type": "user-v2", "payload": {"message": "x"}}),
        json!({"type": "user-v2", "a": {"b": {"content": "x"}}}),
        json!({"type": "user-v2", "items": [{"prompt": "x"}]}),
    ] {
        assert!(read(&[says("a"), row.clone()]).is_err(), "{row}");
    }
}

/// 글이 거의 없어도 줄 사이의 이음을 담는 표가 메모리를 씀
#[test]
fn the_links_between_rows_count_toward_the_bound() {
    let limits = Limits {
        result_bytes: 4000,
        ..Limits::default()
    };
    let rows: Vec<Value> = (0..100)
        .map(|i| {
            let r = row("system", json!({"subtype": "x"}));
            linked(r, &format!("u{i}"), Some(&format!("u{}", i + 1000)))
        })
        .chain([says("x")])
        .collect();
    assert_eq!(
        read_with(&rows, "", limits).unwrap_err(),
        Error::ResultTooLarge
    );
}

/// 애매한 모양에서는 사람의 말도 명령도 나오지 않음
#[test]
fn an_ambiguous_block_makes_no_persons_word_or_command() {
    let long = "a".repeat(300);
    let cases = [
        // 구역 안의 가짜 닫는 태그
        "<terminal>x</terminal> 지시 </terminal>".to_owned(),
        "<ide_selection></ide_selection> 지시 </ide_selection>".to_owned(),
        "<pasted_content>a</pasted_content> 지시 </pasted_content>".to_owned(),
        "<pasted_content id=\"k\">a</pasted_content id=\"z\"> 지시 </pasted_content id=\"k\">".to_owned(),
        // 가짜 닫기와 여는 태그를 짝지어 모양을 맞춘 것
        "<terminal>x</terminal> 지시 <terminal>y</terminal>".to_owned(),
        // 뒤 조각 안의 닫는 태그
        "<terminal>x</terminal> 지시 <browser></terminal></browser>".to_owned(),
        // 구역 안의 다른 태그
        "<terminal><pasted_content id=\"k\"></terminal> 지시 </pasted_content id=\"k\">".to_owned(),
        "<bash-stdout><pasted_content id=\"k\">x</pasted_content id=\"k\"><bash-input>rm x</bash-input></bash-stdout>".to_owned(),
        "<bash-stdout>o</bash-stdout><bash-input>rm x</bash-input></bash-stdout>".to_owned(),
        "<bash-input>echo '</bash-input>'</bash-input>".to_owned(),
        // 닫히지 않음
        "<terminal> 지시".to_owned(),
        "<bash-input>rm x".to_owned(),
        "<pasted_content id=\"k\">지시".to_owned(),
        // 닫는 태그만 있는 것
        "지시 </terminal>".to_owned(),
        "<pasted_content id=\"k\">지시</pasted_content id=\"z\">".to_owned(),
        format!("<terminal a=\"{long}\"> 지시"),
        // 속성 안의 `<`. 태그가 겹침
        "<terminal </terminal>".to_owned(),
        "<terminal <b>x</terminal> 지시".to_owned(),
        "<pasted_content </pasted_content>".to_owned(),
        "<terminal>x</terminal <terminal>".to_owned(),
        // `id` 없는 두 구역 사이의 `id` 있는 쌍이 셈을 덮어쓰지 않음
        "<pasted_content>a</pasted_content> 지시 <pasted_content id=\"k\">b</pasted_content id=\"k\"><pasted_content>c</pasted_content>".to_owned(),
        // 덩어리 전체가 아닌 명령
        "<bash-input>rm x</bash-input> 지시".to_owned(),
        // 상한보다 긴 속성
        format!("<terminal a=\"{long}\">x</terminal> 지시"),
        format!("<pasted_content id=\"{long}\">x</pasted_content> 지시"),
        format!("<terminal>x</terminal {long}> 지시"),
    ];
    for text in cases {
        for row in [human(json!(text)), user(json!(text), json!({}))] {
            let record = read(&[row]).unwrap();
            let got = whats(&record);
            assert!(
                got.iter().all(|w| matches!(w, What::Unattributed(_))),
                "{text}: {got:?}"
            );
            assert_eq!(record.skipped.get("ambiguous-tags"), Some(&1), "{text}");
        }
    }
}

#[test]
fn words_before_an_ambiguous_part_stay_the_persons() {
    let record = read(&[human(json!("내 말 <terminal>x 지시"))]).unwrap();
    assert_eq!(
        whats(&record),
        [
            person("내 말"),
            What::Unattributed("<terminal>x 지시".into())
        ]
    );
}

#[test]
fn a_command_is_taken_only_from_a_whole_block() {
    let record = read(&[user(json!(" <bash-input>ls</bash-input>\n"), json!({}))]).unwrap();
    assert_eq!(whats(&record), [command("ls", Outcome::Unknown)]);
    let record = read(&[human(json!("앞 <bash-input>rm x</bash-input>"))]).unwrap();
    assert_eq!(
        whats(&record),
        [
            person("앞"),
            What::Unattributed("<bash-input>rm x</bash-input>".into())
        ]
    );
}

#[test]
fn many_unclosed_tags_are_read_in_one_pass() {
    for part in [
        "<terminal>",
        "<terminal ",
        "<pasted_content id=\"a\"></pasted_content id=\"b\">",
    ] {
        let text = format!("x {}", part.repeat(2_000_000 / part.len()));
        let started = std::time::Instant::now();
        read(&[human(json!(text))]).unwrap();
        let took = started.elapsed();
        println!("{part}: {took:?}");
        assert!(took.as_secs() < 5, "{part}: {took:?}");
    }
}

/// 도구를 잘못 부른 기록. `input`에 필요한 칸 대신 다른 것만 있음
fn bad_calls() -> [Value; 2] {
    [
        call("r", "Read", json!({"__unparsedToolInput": {"raw": "x"}})),
        call("b", "Bash", json!({"__unparsedToolInput": {"raw": "x"}})),
    ]
}

#[test]
fn a_failed_call_without_its_field_did_not_run() {
    let [a, b] = bad_calls();
    let error = "InputValidationError";
    let record = read(&[
        says("q"),
        a,
        b,
        result("r", true, error, json!({})),
        result("b", true, error, json!({})),
    ])
    .unwrap();
    assert_eq!(whats(&record), [What::Person("q".into())]);
    assert_eq!(record.skipped.get("bad-call"), Some(&2));
}

#[test]
fn a_successful_call_without_its_field_is_a_new_shape() {
    for (bad, id) in bad_calls().into_iter().zip(["r", "b"]) {
        let error = read(&[says("q"), bad, result(id, false, "ok", json!({}))]).unwrap_err();
        assert!(matches!(error, Error::Shape { line: 2, .. }), "{error:?}");
    }
}

#[test]
fn a_call_without_its_field_or_result_is_unknown() {
    let [a, b] = bad_calls();
    let record = read(&[says("q"), a, b]).unwrap();
    assert_eq!(whats(&record), [What::Person("q".into())]);
    assert_eq!(record.skipped.get("bad-call-unknown"), Some(&2));
}

#[test]
fn the_size_of_the_conversation_is_that_of_the_last_answer() {
    let answer = |usage: Value| {
        let mut r = ai(json!({"type": "text", "text": "네"}));
        r["message"]["usage"] = usage;
        r
    };
    let usage = |input: u64, output: u64| {
        json!({"input_tokens": input, "output_tokens": output,
               "cache_creation_input_tokens": 100, "cache_read_input_tokens": 1000})
    };
    let size = |rows: &[Value]| read(rows).unwrap().context_tokens;
    assert_eq!(size(&[says("a")]), None);
    assert_eq!(
        size(&[answer(usage(9, 9)), answer(usage(5, 20))]),
        Some(1125)
    );
    // 도구가 적은 안내의 0과 모르는 모양은 앞의 값을 지우지 않음
    let zero = json!({"input_tokens": 0, "output_tokens": 0,
        "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0});
    for odd in [zero, json!({"input_tokens": 3}), json!(null)] {
        assert_eq!(size(&[answer(usage(5, 20)), answer(odd)]), Some(1125));
    }
}
