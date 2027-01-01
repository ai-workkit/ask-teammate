//! 지어낸 저장소, 지어낸 세션, 지어낸 AI의 답

#![allow(dead_code)]

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const COPY: &str = "22222222-aaaa-4bbb-8ccc-000000000002";

pub fn git(dir: &Path, args: &[&str]) -> String {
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

/// 실행 파일을 다른 프로세스가 쓰게 함. 시험 프로세스가 쓰기로 연 파일이 남아
/// 실행이 `ExecutableFileBusy`가 되는 것을 피함(Linux)
pub fn script(path: &Path, content: &str) {
    let mut child = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod +x \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(content.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

/// 이번 호출에 쓴 돈. 원 세션의 $0.627이 더해진 값을 `total_cost_usd`로 알림
pub fn result_costing(dollars: f64, output: Value) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false,
           "total_cost_usd": 0.627 + dollars,
           "model_usage_since_last_result": {"m": {"costUSD": dollars}},
           "structured_output": output})
}

pub fn result(output: Value) -> Value {
    result_costing(0.02, output)
}

pub fn line_one(text: &str) -> Value {
    json!({"path": "src/retry.ts", "first": 1, "last": 1, "text": text})
}

/// 저장소의 지금 코드를 근거로 든 답
pub fn right() -> Value {
    json!({
        "kind": "fact",
        "evidence": [line_one("export const MAX_RETRY = 3;")],
        "claims": [{"text": "MAX_RETRY 값은 3이에요.", "evidence": [1]}],
    })
}

pub fn row(kind: &str, session: &str, cwd: &str, content: Value) -> Value {
    json!({"type": kind, "version": "2.1.358", "sessionId": session, "uuid": format!("{kind}-{content}"),
        "timestamp": "2026-12-01T10:00:00Z", "cwd": cwd, "gitBranch": "main", "isSidechain": false,
        "promptSource": "sdk", "message": {"role": kind, "content": content}})
}

/// 문맥이 `tokens`인 지어낸 대화
pub fn talk(session: &str, cwd: &str, tokens: u64) -> Vec<Value> {
    let mut answer = row(
        "assistant",
        session,
        cwd,
        json!([{"type": "text", "text": "BACKOFF는 지수로 했어요"}]),
    );
    answer["message"]["usage"] = json!({"input_tokens": 10, "output_tokens": 0,
        "cache_read_input_tokens": tokens - 10, "cache_creation_input_tokens": 0});
    vec![
        row("user", session, cwd, json!("BACKOFF는 지수로 하자")),
        answer,
    ]
}

/// 홈 폴더 `home`의, `started`에서 시작한 Claude Code 세션의 기록 파일
pub fn record(home: &Path, session: &str, started: &str, rows: &[Value]) -> PathBuf {
    let folder: String = started
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = home.join(".claude/projects").join(folder);
    fs::create_dir_all(&dir).unwrap();
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    let file = dir.join(format!("{session}.jsonl"));
    fs::write(&file, body).unwrap();
    file
}

/// 모든 옵션이 들은, `work`에서 도는 복사본이 시작할 때 알리는 것
pub fn init(work: &str) -> Value {
    json!({"type": "system", "subtype": "init", "session_id": COPY, "cwd": work,
           "tools": ["Glob", "Grep", "Read", "StructuredOutput"],
           "mcp_servers": [], "slash_commands": [], "skills": [],
           "plugins": [{"name": "p", "source": "p@builtin"}], "permissionMode": "dontAsk"})
}
