//! 시험 자료는 모두 지어낸 것. 모양만 codex-cli 0.179.0의 시험 세션을 따름

use askt_agents::{Error, Limits, Outcome, Record, Tool, What, codex};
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

fn command(command: &str, outcome: Outcome) -> What {
    What::Command {
        command: command.to_owned(),
        outcome,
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
    assert_eq!(record.session_id.as_deref(), Some("c-1"));
    assert_eq!(record.commit.as_deref(), Some("a91f03c"));
    assert_eq!(record.forked_from, None);
    let whats: Vec<What> = record.events.iter().map(|e| e.what.clone()).collect();
    assert_eq!(
        whats,
        [
            What::Person("값을 고쳐 줘".into()),
            What::Ai("읽어 볼게요".into()),
            command("cat a.sh", Outcome::Exited(0)),
            What::Read("/work/repo/sub/a.sh".into()),
            What::Read("/etc/hosts".into()),
            What::Edit("/work/repo/a.sh".into()),
            command("ls nope", Outcome::Exited(2)),
            command("sleep 9", Outcome::NotRun),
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

fn whats(r: &Record) -> Vec<What> {
    r.events.iter().map(|e| e.what.clone()).collect()
}

#[test]
fn a_command_that_did_not_run_has_no_exit_code() {
    let run_as = |status: &str, extra: Value| {
        let mut e = json!({"status": status});
        e.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        run(&[status], e)
    };
    let record = read(&[
        meta(),
        run_as("declined", json!({"exit_code": -1})),
        run_as("failed", json!({"exit_code": -1})),
        run_as("failed", json!({"exit_code": 1})),
        run_as("failed", json!({})),
        run_as("in_progress", json!({})),
        run_as("completed", json!({})),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        [
            command("declined", Outcome::NotRun),
            command("failed", Outcome::Unknown),
            command("failed", Outcome::Exited(1)),
            command("failed", Outcome::Unknown),
            command("in_progress", Outcome::Unknown),
            command("completed", Outcome::Unknown),
        ]
    );
    let err = read(&[meta(), run_as("paused", json!({}))]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Shape {
                at: "item.status",
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn only_a_session_a_person_started_has_persons_words() {
    let with = |fields: Value| {
        let mut m = meta();
        m["payload"]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        whats(&read(&[m, user("글")]).unwrap())[0] == What::Person("글".into())
    };
    let child = json!({"subagent": {"thread_spawn": {"parent_thread_id": "c-0", "depth": 1}}});
    assert!(!with(
        json!({"source": child, "thread_source": "subagent", "parent_thread_id": "c-0"})
    ));
    assert!(!with(json!({"source": child})));
    assert!(!with(json!({"source": "cli", "thread_source": "subagent"})));
    assert!(!with(json!({"source": "cli", "parent_thread_id": "c-0"})));
    assert!(!with(json!({"source": {"something": 1}})));
    assert!(!with(json!({"source": "robot"})));
    assert!(with(
        json!({"source": {"custom": "x"}, "thread_source": "user"})
    ));
    assert!(with(json!({"source": "cli", "thread_source": "user"})));
    assert!(with(json!({"source": "exec"})));
}

#[test]
fn a_change_of_folder_is_followed() {
    let turn = |cwd: &str| row("turn_context", json!({"cwd": cwd}));
    let record = read(&[
        meta(),
        turn("/work/repo"),
        user("첫 일"),
        turn("/work/other"),
        user("다른 저장소 일"),
        run(&["ls"], json!({"exit_code": 0, "cwd": "file:///work/repo"})),
    ])
    .unwrap();
    let at: Vec<(&str, Option<&str>)> = record
        .events
        .iter()
        .map(|e| (e.cwd.as_deref().unwrap(), e.branch.as_deref()))
        .collect();
    assert_eq!(
        at,
        [
            ("/work/repo", Some("main")),
            ("/work/other", None),
            ("/work/repo", Some("main")),
        ]
    );
    assert_eq!(record.commit, None);
    let stayed = read(&[meta(), turn("/work/repo"), user("일")]).unwrap();
    assert_eq!(stayed.commit.as_deref(), Some("a91f03c"));
}

#[test]
fn a_file_address_is_decoded() {
    let at = "file:///work/my%20repo/%ED%95%9C";
    let record = read(&[
        meta(),
        run(
            &["cat", "a"],
            json!({"exit_code": 0, "cwd": at, "parsed_cmd": [{"type": "read", "path": "a"}]}),
        ),
    ])
    .unwrap();
    assert_eq!(
        record.events[1].what,
        What::Read("/work/my repo/한/a".into())
    );
    assert_eq!(record.events[0].cwd.as_deref(), Some("/work/my repo/한"));
    assert_eq!(record.events[0].branch, None);
    for bad in ["file:///a%", "file:///a%zz", "file:///a%ff"] {
        let err = read(&[meta(), run(&["ls"], json!({"cwd": bad}))]).unwrap_err();
        assert!(
            matches!(err, Error::Shape { at: "item.cwd", .. }),
            "{err:?}"
        );
    }
}

#[test]
fn a_moved_file_names_both_paths() {
    let change = |changes: Value| {
        item(json!({"type": "FileChange", "status": "completed", "changes": changes}))
    };
    let record = read(&[
        meta(),
        change(json!({"/w/a": {"type": "update", "move_path": "/w/b"}})),
        change(json!({"/w/c": {"type": "update", "move_path": null}})),
    ])
    .unwrap();
    assert_eq!(
        whats(&record),
        ["/w/a", "/w/b", "/w/c"].map(|p| What::Edit(p.into()))
    );
    let err = read(&[meta(), change(json!({"/a": {"move_path": 3}}))]).unwrap_err();
    assert!(matches!(err, Error::Shape { .. }), "{err:?}");
}

#[test]
fn a_second_session_head_stops() {
    let err = read(&[meta(), user("q"), meta()]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Shape {
                at: "session_meta",
                line: 3,
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn rolled_back_turns_are_left_out() {
    let start = || row("event_msg", json!({"type": "task_started"}));
    let back = |n: u64| {
        row(
            "event_msg",
            json!({"type": "thread_rolled_back", "num_turns": n}),
        )
    };
    let rows = [
        meta(),
        start(),
        user("첫째"),
        start(),
        user("버림"),
        agent("버린 답"),
        back(1),
        start(),
        user("다시"),
    ];
    let record = read(&rows).unwrap();
    assert_eq!(
        whats(&record),
        [What::Person("첫째".into()), What::Person("다시".into())]
    );
    assert_eq!(record.skipped.get("rewound"), Some(&2));
    let err = read(&[meta(), start(), back(2)]).unwrap_err();
    assert!(matches!(err, Error::Shape { .. }), "{err:?}");
}

#[test]
fn a_new_kind_that_could_hold_words_stops() {
    for name in [
        "message", "role", "prompt", "content", "command", "cwd", "text",
    ] {
        let got = read(&[
            meta(),
            row("response_item", json!({"type": "new", name: "x"})),
        ]);
        assert!(got.is_err(), "{name}");
        let got = read(&[meta(), item(json!({"type": "New", name: "x"}))]);
        assert!(got.is_err(), "{name}");
    }
}

#[test]
fn a_version_that_is_not_a_name_is_hidden() {
    let mut m = meta();
    m["payload"]["cli_version"] = json!(SECRET);
    assert_ne!(read(&[m.clone()]).unwrap().tool_version, SECRET);
    let err = read(&[m, row("new", json!({"message": 1}))]).unwrap_err();
    assert!(!format!("{err} {err:?}").contains(SECRET), "{err:?}");
}

#[test]
fn work_given_to_another_agent_is_counted_not_read() {
    let mut rows = vec![meta(), user("질문")];
    for kind in ["CollabAgentToolCall", "ImageView", "Extension"] {
        rows.push(item(
            json!({"type": kind, "prompt": SECRET, "content": SECRET}),
        ));
    }
    rows.push(agent("답"));
    let record = read(&rows).unwrap();
    assert_eq!(record.events.len(), 2);
    assert_eq!(record.unknown.len(), 3, "{:?}", record.unknown);
    assert!(!format!("{record:?}").contains(SECRET));
}

#[test]
fn a_session_of_another_agent_says_so() {
    let with = |fields: Value| {
        let mut m = meta();
        m["payload"]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        read(&[m]).unwrap().agent_session
    };
    let other = json!({"subagent": {"other": "guardian"}});
    assert!(with(
        json!({"source": other, "thread_source": "guardian_review", "parent_thread_id": "c-0"})
    ));
    assert!(with(json!({"thread_source": "guardian_review"})));
    assert!(with(json!({"thread_source": "subagent"})));
    assert!(with(json!({"source": {"subagent": {}}})));
    assert!(with(json!({"parent_thread_id": "c-0"})));
    assert!(!with(json!({"source": "cli", "thread_source": "user"})));
    assert!(!with(
        json!({"source": {"custom": "x"}, "thread_source": "user"})
    ));
}

#[test]
fn what_is_taken_out_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let long = "a".repeat(600);
    fs::write(
        &path,
        format!("{}\n{}\n{}\n", meta(), user(&long), agent(&long)),
    )
    .unwrap();
    let limits = Limits {
        result_bytes: 1000,
        ..Limits::default()
    };
    let got = codex::read(dir.path(), &path, limits);
    assert_eq!(got.unwrap_err(), Error::ResultTooLarge);
}

/// 앞 이력이 다른 파일에 있다는 표시를 내보냄
#[test]
fn the_history_base_is_reported() {
    let mut m = meta();
    m["payload"]["history_base"] =
        json!({"thread_id": "c-0", "end_ordinal_exclusive": 10, "end_byte_offset": 999});
    let base = read(&[m]).unwrap().history_base.unwrap();
    assert_eq!(base.rollout_id, "c-0");
    assert_eq!(base.end_ordinal_exclusive, Some(10));
    assert_eq!(base.end_byte_offset, Some(999));
    assert_eq!(read(&[meta()]).unwrap().history_base, None);
}

#[test]
fn a_plan_and_extensions_are_counted_by_kind() {
    let record = read(&[
        meta(),
        item(json!({"type": "Plan", "text": SECRET})),
        item(json!({"type": "Extension", "kind": "web.search"})),
        item(json!({"type": "Extension", "kind": "web.search"})),
        item(json!({"type": "Extension", "kind": SECRET})),
        item(json!({"type": "Extension"})),
    ])
    .unwrap();
    let counted: Vec<(&str, usize)> = record
        .unknown
        .iter()
        .map(|(k, n)| (k.as_str(), *n))
        .collect();
    assert_eq!(
        counted,
        [
            ("item.type=Extension", 1),
            ("item.type=Extension:(이름이 아닌 값)", 1),
            ("item.type=Extension:web.search", 2),
            ("item.type=Plan", 1),
        ]
    );
    assert!(record.events.is_empty());
}

#[test]
fn internal_sessions_are_agent_sessions() {
    for fields in [
        json!({"source": {"internal": "guardian"}, "thread_source": "user"}),
        json!({"source": {"internal": "memory_consolidation"}}),
        json!({"thread_source": "memory_consolidation"}),
    ] {
        let mut m = meta();
        m["payload"]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let record = read(&[m, user("글")]).unwrap();
        assert!(record.agent_session, "{fields}");
        assert_eq!(record.events[0].what, What::Unattributed("글".into()));
    }
}

/// IDE와 이어지면 열어 둔 파일과 고른 코드가 사람의 글 앞에 붙음
#[test]
fn what_the_ide_put_before_the_request_is_not_the_persons_word() {
    const LINE: &str = "## My request for Codex:";
    let head = "# Context from my IDE setup:\n\n## Open tabs:\n- a.rs: src/a.rs\n";
    let person = |t: &str| vec![What::Person(t.into())];
    let whole = |t: &str| vec![What::Unattributed(t.into())];
    let once = format!("{head}\n{LINE}\n고쳐 줘");
    let chats = format!("## Referenced chats with Codex:\n[]\n{LINE}\n이어서 해 줘");
    let twice = format!("{head}\n## Active selection of the file:\n{LINE}\n지워\n{LINE}\n고쳐 줘");
    let none = format!("{head}\n고쳐 줘");
    let plain = "# Context 이야기를 하자".to_owned();
    for (text, want, counted) in [
        (&once, person("고쳐 줘"), ("attached", 1)),
        (&chats, person("이어서 해 줘"), ("attached", 1)),
        (&twice, whole(&twice), ("ambiguous-context", 1)),
        (&none, whole(&none), ("ambiguous-context", 1)),
        (&plain, person(&plain), ("attached", 0)),
    ] {
        let record = read(&[meta(), user(text)]).unwrap();
        let got: Vec<What> = record.events.iter().map(|e| e.what.clone()).collect();
        assert_eq!(got, want, "{text}");
        let n = record.skipped.get(counted.0).copied().unwrap_or(0);
        assert_eq!(n, counted.1, "{text}");
    }
}

#[test]
fn a_file_a_later_one_continues_from_is_read_only_up_to_that_point() {
    use askt_agents::HistoryBase;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    let numbered = |ordinal: u64, mut row: Value| {
        row["ordinal"] = json!(ordinal);
        row
    };
    let rows = [
        numbered(0, meta()),
        numbered(1, user("남는 말")),
        numbered(2, user("버린 말")),
    ];
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(&path, &body).unwrap();
    let first_two: usize = rows[..2].iter().map(|r| r.to_string().len() + 1).sum();
    let said = |ordinal: Option<u64>, byte: Option<u64>| {
        let base = HistoryBase {
            rollout_id: "r".into(),
            end_ordinal_exclusive: ordinal,
            end_byte_offset: byte,
        };
        let record = codex::read_before(dir.path(), &path, Limits::default(), &base).unwrap();
        record
            .events
            .into_iter()
            .map(|e| e.what)
            .collect::<Vec<_>>()
    };
    let kept = vec![What::Person("남는 말".into())];
    assert_eq!(said(Some(2), None), kept);
    assert_eq!(said(None, Some(first_two as u64)), kept);
    assert_eq!(said(Some(9), Some(first_two as u64)), kept);
    // 자리를 모르면 아무것도 읽지 않고 알림
    let unknown = HistoryBase {
        rollout_id: "r".into(),
        end_ordinal_exclusive: None,
        end_byte_offset: None,
    };
    assert!(codex::read_before(dir.path(), &path, Limits::default(), &unknown).is_err());
    let head = codex::head(dir.path(), &path, Limits::default()).unwrap();
    assert_eq!(
        (head.session_id.as_str(), head.cwd.as_str()),
        ("c-1", "/work/repo")
    );
}
