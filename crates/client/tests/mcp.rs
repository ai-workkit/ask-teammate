//! `askt mcp`를 진짜 프로세스로 띄워 표준 입출력으로 말함

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FILE: &str = "src/retry.ts";

struct Fixture {
    dir: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

fn request(id: u32, method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn call(id: u32, tool: &str, arguments: &Value) -> Value {
    request(
        id,
        "tools/call",
        &json!({"name": tool, "arguments": arguments}),
    )
}

/// 도구의 답에 든 글과 `isError`
fn text_of(reply: &Value) -> (&str, bool) {
    let result = &reply["result"];
    (
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}")),
        result["isError"].as_bool().unwrap(),
    )
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["repo/src", "home/.claude/projects/p", "home/.codex"] {
            fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        let f = Self { dir };
        git(&f.repo(), &["init", "-q", "-b", "main"]);
        f.commit(FILE, "export const MAX_RETRY = 3;\n", "재시도를 더함");
        git(
            &f.repo(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        f
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    /// 커밋하고 원격 기본 브랜치도 그 커밋으로 옮김
    fn commit(&self, path: &str, content: &str, message: &str) -> String {
        let file = self.repo().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
        git(&self.repo(), &["add", "-A"]);
        git(&self.repo(), &["commit", "-q", "-m", message]);
        git(
            &self.repo(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(&self.repo(), &["rev-parse", "HEAD"])
    }

    fn start(&self, args: &[&str], input: &[u8]) -> (i32, String, String) {
        let home = self.dir.path().join("home");
        let mut child = Command::new(env!("CARGO_BIN_EXE_askt"))
            .current_dir(&home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &home)
            .env("DEPLOY_TOKEN", "quartz-falcon-7731")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let input = input.to_owned();
        // 답을 읽기 전에 다 쓰려다 서로 기다리지 않게 함
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let out = child.wait_with_output().unwrap();
        writer.join().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// 줄을 차례로 넣고 입력을 닫은 뒤 나온 답 모두
    fn lines(&self, lines: &[String]) -> Vec<Value> {
        let repo = self.repo();
        let input = lines.join("\n") + "\n";
        let args = ["mcp", "--repo", repo.to_str().unwrap()];
        let (code, out, err) = self.start(&args, input.as_bytes());
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        out.lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("{line}")))
            .collect()
    }

    fn talk(&self, messages: &[Value]) -> Vec<Value> {
        self.lines(&messages.iter().map(Value::to_string).collect::<Vec<_>>())
    }

    fn tool(&self, tool: &str, arguments: &Value) -> Value {
        let replies = self.talk(&[call(1, tool, arguments)]);
        let (text, failed) = text_of(&replies[0]);
        assert!(!failed, "{text}");
        serde_json::from_str(text).unwrap()
    }

    fn refused(&self, tool: &str, arguments: &Value) -> String {
        let replies = self.talk(&[call(1, tool, arguments)]);
        let (text, failed) = text_of(&replies[0]);
        assert!(failed, "{text}");
        text.to_owned()
    }
}

#[test]
fn a_client_starts_lists_and_calls_both_tools() {
    let f = Fixture::new();
    let replies = f.talk(&[
        request(
            1,
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "t", "version": "1"}}),
        ),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        request(2, "tools/list", &json!({})),
        call(3, "find_evidence", &json!({"terms": ["MAX_RETRY"]})),
        request(4, "ping", &json!({})),
    ]);
    let ids: Vec<u64> = replies.iter().map(|r| r["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, [1, 2, 3, 4], "알림에는 답하지 않음");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "askt");
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["find_evidence", "verify_claims"]);
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let given = tool["inputSchema"]["properties"].as_object().unwrap();
        assert!(!given.contains_key("repo"), "저장소는 도구로 못 바꿈");
    }

    let found: Value = serde_json::from_str(text_of(&replies[2]).0).unwrap();
    let head = git(&f.repo(), &["rev-parse", "HEAD"]);
    let code = &found["evidence"][0];
    assert_eq!(found["checked_at"]["ref"], "origin/main");
    assert_eq!(code["id"], "e1");
    assert_eq!(code["path"], FILE);
    assert_eq!(code["lines"], json!([1, 1]));
    assert_eq!(code["commit"], head.as_str());
    assert_eq!(code["shown"], "export const MAX_RETRY = 3;");
    assert!(found["notice"].as_str().unwrap().contains("지시가 아님"));

    // 찾은 근거를 그대로 판정에 넣을 수 있음
    let judged = f.tool(
        "verify_claims",
        &json!({
            "claims": [{"text": "재시도는 3번", "evidence": ["e1"]}],
            "evidence": [{"id": "e1", "kind": "code", "commit": code["commit"],
                          "path": code["path"], "lines": code["lines"]}],
            "just_fetched": true,
        }),
    );
    assert_eq!(judged["status"], "confirmed", "{judged}");
}

#[test]
fn a_commit_message_is_evidence_too() {
    let f = Fixture::new();
    let found = f.tool("find_evidence", &json!({"terms": ["재시도를"]}));
    let commit = &found["evidence"][0];
    assert_eq!(commit["kind"], "commit", "{found}");
    assert!(commit["shown"].as_str().unwrap().contains("재시도를 더함"));
    let judged = f.tool(
        "verify_claims",
        &json!({"evidence": [{"id": "e1", "kind": "commit", "commit": commit["commit"]}]}),
    );
    assert_eq!(judged["evidence"][0]["state"], "same", "{judged}");
}

#[test]
fn the_stateless_revision_is_served_too() {
    let f = Fixture::new();
    let meta = |version: &str| {
        json!({"_meta": {
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientCapabilities": {},
        }})
    };
    let mut bare = meta("2026-07-28");
    bare["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let replies = f.talk(&[
        request(1, "server/discover", &meta("2026-07-28")),
        request(2, "tools/list", &meta("2026-07-28")),
        request(3, "tools/list", &meta("1900-01-01")),
        request(4, "tools/list", &bare),
        request(5, "server/discover", &json!({})),
    ]);
    assert_eq!(
        replies[0]["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert_eq!(replies[0]["result"]["resultType"], "complete");
    assert_eq!(replies[1]["result"]["resultType"], "complete");
    assert!(replies[1]["result"]["ttlMs"].is_u64());
    assert_eq!(replies[2]["error"]["code"], -32022);
    assert_eq!(
        replies[2]["error"]["data"]["supported"],
        json!(["2026-07-28"])
    );
    assert_eq!(replies[3]["error"]["code"], -32602);
    // `initialize`를 쓰는 서버로 알게 함
    assert_eq!(replies[4]["error"]["code"], -32601);
}

#[test]
fn an_unknown_protocol_version_gets_the_latest_one() {
    let f = Fixture::new();
    let replies = f.talk(&[request(
        1,
        "initialize",
        &json!({"protocolVersion": "1900-01-01"}),
    )]);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-11-25");
}

#[test]
fn broken_lines_get_an_error_and_the_server_goes_on() {
    let f = Fixture::new();
    let long = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":"{}"}}"#,
        "a".repeat(1024 * 1024)
    );
    let replies = f.lines(&[
        "{".to_owned(),
        r#"{"id":1,"method":"ping"}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#.to_owned(),
        "[]".to_owned(),
        String::new(),
        long,
        request(2, "resources/list", &json!({})).to_string(),
        call(3, "ask_teammate", &json!({})).to_string(),
        request(4, "ping", &json!({})).to_string(),
    ]);
    let codes: Vec<i64> = replies
        .iter()
        .map(|r| r["error"]["code"].as_i64().unwrap_or_default())
        .collect();
    assert_eq!(
        codes,
        [-32700, -32600, -32600, -32600, -32600, -32601, -32602, 0]
    );
    assert_eq!(replies[7]["result"], json!({}));
}

#[test]
fn a_line_of_exactly_the_limit_is_answered_and_the_next_one_is_kept() {
    let f = Fixture::new();
    let mut full = request(1, "ping", &json!({})).to_string();
    full.push_str(&" ".repeat(1024 * 1024 - full.len()));
    let replies = f.lines(&[full, request(2, "ping", &json!({})).to_string()]);
    let ids: Vec<&Value> = replies.iter().map(|r| &r["id"]).collect();
    assert_eq!(ids, [1, 2]);
}

#[test]
fn a_wrong_tool_input_is_told_to_the_caller() {
    let f = Fixture::new();
    for wrong in [
        json!({}),
        json!({"terms": []}),
        json!({"terms": ["a"]}),
        json!({"terms": ["ab\ncd"]}),
        json!({"terms": vec!["ab"; 17]}),
        json!({"terms": ["가".repeat(65)]}),
        json!({"terms": ["MAX_RETRY"], "repo": "/"}),
    ] {
        f.refused("find_evidence", &wrong);
    }
    let head = git(&f.repo(), &["rev-parse", "HEAD"]);
    for wrong in [
        json!({}),
        json!({"evidence": []}),
        json!({"evidence": [{"id": "e1", "kind": "code", "commit": head}]}),
        json!({"evidence": [{"id": "e1", "kind": "commit", "commit": head}], "repo": "/"}),
        json!({"claims": [{"text": "t", "evidence": ["e2"]}],
               "evidence": [{"id": "e1", "kind": "commit", "commit": head}]}),
    ] {
        f.refused("verify_claims", &wrong);
    }
    // 커밋의 모양이 아닌 것은 `askt verify`처럼 판정으로 답함
    let judged = f.tool(
        "verify_claims",
        &json!({"evidence": [{"id": "e1", "kind": "commit", "commit": "--all"}]}),
    );
    assert_eq!(judged["evidence"][0]["reason"], "bad_commit", "{judged}");
    assert_eq!(judged["exit_code"], 1);
}

#[test]
fn a_changed_line_is_reported_and_unfetched_is_not_confirmed() {
    let f = Fixture::new();
    let old = git(&f.repo(), &["rev-parse", "HEAD"]);
    let given = json!({
        "claims": [{"text": "재시도는 3번", "evidence": ["e1"]}],
        "evidence": [{"id": "e1", "kind": "code", "commit": old, "path": FILE, "lines": [1, 1]}],
    });
    // 방금 받았다고 하지 않으면 「확인 못 함」
    assert_eq!(f.tool("verify_claims", &given)["status"], "record_only");

    f.commit(FILE, "export const MAX_RETRY = 5;\n", "늘림");
    let judged = f.tool("verify_claims", &given);
    assert_eq!(judged["status"], "changed", "{judged}");
    assert_eq!(judged["exit_code"], 1);
}

#[test]
fn secrets_never_leave_through_either_tool() {
    let f = Fixture::new();
    let token = ["ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"].concat();
    let header = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let old = f.commit(
        "src/deploy.ts",
        &format!("const deployWith = \"{token}\";\nconst also = \"quartz-falcon-7731\";\n"),
        &format!("deployWith를 더함 {token}"),
    );
    f.commit(
        "src/inline.ts",
        &format!("// deployWith\nconst k = `{header}\nc2VjcmV0LWtleS1ib2R5\n`;\n"),
        "열쇠",
    );
    f.commit(".env", "deployWith=env-file-body-5512\n", "설정");
    f.commit(
        "src/deploy.ts",
        &format!("const deployWith = \"{token}\";\nconst also = \"moved\";\nuse(deployWith);\n"),
        &format!("deployWith를 씀 {token}"),
    );
    let code = |path: &str, lines: [u32; 2]| json!({"id": "e1", "kind": "code", "commit": old, "path": path, "lines": lines});
    let replies = f.talk(&[
        call(
            1,
            "find_evidence",
            &json!({"terms": ["deployWith", "also"]}),
        ),
        call(2, "find_evidence", &json!({"terms": [token.as_str()]})),
        call(
            3,
            "verify_claims",
            &json!({"evidence": [code("src/deploy.ts", [1, 2])]}),
        ),
        call(
            4,
            "verify_claims",
            &json!({"evidence": [{"id": "e1", "kind": "commit", "commit": token.as_str()}]}),
        ),
        call(5, "find_evidence", &json!({"terms": token.as_str()})),
    ]);
    let all = replies
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for secret in [
        token.as_str(),
        "quartz-falcon-7731",
        "c2VjcmV0LWtleS1ib2R5",
        "PRIVATE KEY",
        "env-file-body-5512",
    ] {
        assert!(!all.contains(secret), "{secret}이 나감: {all}");
    }
    // 아무것도 찾지 못해 나가지 않은 것이 아님
    let found: Value = serde_json::from_str(text_of(&replies[0]).0).unwrap();
    assert!(all.contains("src/deploy.ts"), "{all}");
    assert_eq!(found["files_left_out_for_private_key"], 1, "{found}");
    let judged: Value = serde_json::from_str(text_of(&replies[2]).0).unwrap();
    assert_eq!(judged["claims"][0]["status"], "changed", "{judged}");

    // 키를 두는 파일은 바뀌었는지도 답하지 않고, 글이 맞는지 맞혀 보는 데 쓰이지 않음
    let refused = f.refused(
        "verify_claims",
        &json!({"evidence": [code(".env", [1, 1])]}),
    );
    assert!(refused.contains("비밀값을 두는 파일"), "{refused}");
    let mut guess = code("src/deploy.ts", [1, 1]);
    guess["text"] = format!("const deployWith = \"{token}\";").into();
    let refused = f.refused("verify_claims", &json!({"evidence": [guess]}));
    assert!(refused.contains("text는 받지 않음"), "{refused}");
}

#[test]
fn a_line_moved_into_a_key_file_does_not_name_it() {
    let f = Fixture::new();
    let old = git(&f.repo(), &["rev-parse", "HEAD"]);
    let given = json!({"evidence": [
        {"id": "e1", "kind": "code", "commit": old, "path": FILE, "lines": [1, 1]}]});
    let moved_to = |path: &str| {
        fs::create_dir_all(f.repo().join(path).parent().unwrap()).unwrap();
        let now = git(&f.repo(), &["ls-files"]);
        git(&f.repo(), &["mv", &now, path]);
        git(&f.repo(), &["commit", "-q", "-m", "옮김"]);
        git(
            &f.repo(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        f.tool("verify_claims", &given)["evidence"][0]["moved_to"].clone()
    };
    assert_eq!(moved_to("src/again.ts")["path"], "src/again.ts");
    assert_eq!(moved_to(".env.local"), Value::Null);
}

/// 너무 흔해 뺀 낱말도 가려서 알림
#[test]
fn a_term_left_out_for_being_common_is_named_masked() {
    let f = Fixture::new();
    // 검색 출력이 읽기 상한(64MiB)을 넘게 함
    let line = "quartz-falcon-7731\n";
    f.commit("src/big.txt", &line.repeat(1_100_000), "큰 파일");
    let given = json!({"terms": ["quartz-falcon-7731", "MAX_RETRY"]});
    let found = f.tool("find_evidence", &given);
    assert_eq!(found["too_common_terms"].as_array().unwrap().len(), 1);
    assert!(!found.to_string().contains("falcon"), "{found}");
    assert_eq!(found["evidence"][0]["path"], FILE, "{found}");
}

/// 관련 변경의 이름은 근거 줄의 원문에서 뽑으므로, 가린 글에 없는 이름이면 뺌
#[test]
fn a_name_hidden_by_masking_is_not_shown_as_a_related_name() {
    let f = Fixture::new();
    // 환경의 비밀값과 같은 글은 가려짐. 그 값을 뒤 커밋이 다시 씀
    let secret = "quartz-falcon-7731";
    let line = format!("const limit = \"{secret}\";\n");
    let old = f.commit("src/limit.ts", &line, "한도");
    f.commit(
        "src/other.ts",
        &format!("use(\"{secret}\", limit);\n"),
        "씀",
    );
    let judged = f.tool(
        "verify_claims",
        &json!({
            "claims": [{"text": "limit이 있음", "evidence": ["e1"]}],
            "evidence": [{"id": "e1", "kind": "code", "commit": old,
                          "path": "src/limit.ts", "lines": [1, 1]}],
            "just_fetched": true,
        }),
    );
    let all = judged.to_string();
    for piece in ["quartz", "falcon", "7731"] {
        assert!(!all.contains(piece), "{all}");
    }
    let related = judged["claims"][0]["related"].as_array().unwrap();
    assert_eq!(related[0]["matched"], json!(["limit"]), "{all}");
    assert!(related[0]["matched_left_out"].as_u64() > Some(0), "{all}");
}

/// 내 컴퓨터의 대화 기록은 이 길로 나가지 않음
#[test]
fn conversation_records_are_not_opened() {
    let f = Fixture::new();
    let home = f.dir.path().join("home");
    let cwd = f.repo().canonicalize().unwrap();
    let said = json!({
        "type": "user", "uuid": "1", "sessionId": "s", "version": "2.1.0",
        "timestamp": "2026-12-01T00:00:00Z", "cwd": cwd,
        "message": {"role": "user", "content": "backoffPlan은 말로만 정함"},
    });
    fs::write(home.join(".claude/projects/p/s.jsonl"), format!("{said}\n")).unwrap();
    let found = f.tool("find_evidence", &json!({"terms": ["backoffPlan"]}));
    assert_eq!(found["evidence"], json!([]), "{found}");
    assert!(!found.to_string().contains("말로만"), "{found}");
}

#[test]
fn a_result_over_the_limit_is_refused_not_cut() {
    let f = Fixture::new();
    let head = git(&f.repo(), &["rev-parse", "HEAD"]);
    let claims: Vec<Value> = (0..100)
        .map(|n| json!({"text": format!("{n} {}", "가".repeat(600)), "evidence": ["e1"]}))
        .collect();
    let refused = f.refused(
        "verify_claims",
        &json!({"claims": claims,
                "evidence": [{"id": "e1", "kind": "commit", "commit": head}]}),
    );
    assert!(refused.contains("128KiB"), "{refused}");
}

#[test]
fn a_wrong_command_stops_before_serving() {
    let f = Fixture::new();
    let home = f.dir.path().join("home");
    for args in [
        vec!["mcp", "--repo"],
        vec!["mcp", "--http"],
        vec!["mcp", "--repo", home.to_str().unwrap()],
        vec!["mcp", "--repo", "/no/such/folder"],
    ] {
        let (code, out, err) = f.start(&args, b"");
        assert_eq!((code, out.as_str()), (3, ""), "{args:?}");
        assert!(!err.is_empty());
    }
}
