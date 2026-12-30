//! `askt ask --local`을 지어낸 AI 실행 파일로 시험함. 진짜 AI는 부르지 않음

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const OK: i32 = 0;
const UNDECIDED: i32 = 2;
const INVALID: i32 = 3;
const QUESTION: &str = "MAX_RETRY 값은 몇이야?";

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

/// 실행 파일을 다른 프로세스가 쓰게 함. 시험 프로세스가 쓰기로 연 파일이 남아
/// 실행이 `ExecutableFileBusy`가 되는 것을 피함(Linux)
fn script(path: &Path, content: &str) {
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

fn init() -> Value {
    json!({"type": "system", "subtype": "init", "tools": ["StructuredOutput"],
           "mcp_servers": [], "slash_commands": [], "skills": [],
           "plugins": [{"name": "p", "source": "p@builtin"}], "permissionMode": "dontAsk"})
}

fn result(output: Value) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false,
           "total_cost_usd": 0.01, "structured_output": output})
}

fn terms() -> Value {
    result(json!({"terms": ["MAX_RETRY"]}))
}

fn claims(claims: &[(&str, &[u64])]) -> Value {
    let claims: Vec<Value> = claims
        .iter()
        .map(|(text, evidence)| json!({"text": text, "evidence": evidence}))
        .collect();
    result(json!({"claims": claims}))
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let f = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(f.repo().join("src")).unwrap();
        fs::create_dir(f.log()).unwrap();
        git(&f.repo(), &["init", "-q", "-b", "main"]);
        git(
            &f.repo(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        f.commit(
            "src/retry.ts",
            "export const MAX_RETRY = 3;\n",
            "재시도 추가",
        );
        f
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("log")
    }

    fn commit(&self, path: &str, content: &str, message: &str) {
        fs::write(self.repo().join(path), content).unwrap();
        git(&self.repo(), &["add", "-A", "-f"]);
        git(&self.repo(), &["commit", "-q", "-m", message]);
        git(
            &self.repo(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
    }

    /// 부를 때마다 차례로 `calls`의 줄들을 내는 AI. 받은 것은 `log`에 남김
    fn ai(&self, calls: &[&[Value]]) -> PathBuf {
        for (i, lines) in calls.iter().enumerate() {
            let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
            fs::write(self.log().join(format!("reply-{}", i + 1)), text).unwrap();
        }
        self.ai_script("cat \"$log/reply-$n\"")
    }

    fn ai_script(&self, body: &str) -> PathBuf {
        let path = self.dir.path().join("claude");
        let log = self.log();
        script(
            &path,
            &format!(
                "#!/bin/sh\nlog='{}'\nn=1\nwhile [ -e \"$log/prompt-$n\" ]; do n=$((n+1)); done\n\
                 cat > \"$log/prompt-$n\"\nprintf '%s\\n' \"$@\" > \"$log/argv-$n\"\n\
                 env > \"$log/env-$n\"\npwd > \"$log/cwd-$n\"\nls -A > \"$log/ls-$n\"\n{body}\n",
                log.display()
            ),
        );
        path
    }

    /// 두 번의 호출에 답하는 AI
    fn answering(&self, answer: Value) -> PathBuf {
        self.ai(&[&[init(), terms()], &[init(), answer]])
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.log().join(name)).unwrap_or_default()
    }

    fn run(&self, ai: &Path, args: &[&str]) -> (i32, String, String) {
        let mut all = vec!["ask", "--local", "--claude", ai.to_str().unwrap()];
        all.extend(["--repo", "repo"]);
        all.extend(args);
        self.askt(&all, std::env::var_os("PATH").unwrap())
    }

    fn askt(&self, args: &[&str], path: std::ffi::OsString) -> (i32, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_askt"))
            .current_dir(self.dir.path())
            .env_clear()
            .env("PATH", path)
            .env("HOME", self.dir.path())
            .env("SOME_SERVICE_TOKEN", "do-not-pass")
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }
}

const RIGHT: (&str, &[u64]) = ("MAX_RETRY 값은 3이에요.", &[1]);

#[test]
fn a_claim_backed_by_the_current_code_is_shown_with_its_lines_and_the_cost() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[RIGHT]));
    let (code, out, err) = f.run(&ai, &["--fetched", QUESTION]);
    assert_eq!(code, OK, "{out}{err}");
    assert!(out.contains("MAX_RETRY 값은 3이에요."), "{out}");
    assert!(out.contains("근거 그대로 [1]"), "{out}");
    assert!(out.contains("src/retry.ts:1-1"), "{out}");
    assert!(out.contains("| export const MAX_RETRY = 3;"), "{out}");
    assert!(out.contains("문장이 맞는지는 보지 않음"), "{out}");
    assert!(out.contains("비용 $0.0200 (상한 $0.20)"), "{out}");
    assert!(f.read("prompt-2").contains("[1] 파일 src/retry.ts 1-1줄"));
}

#[test]
fn without_a_fresh_fetch_no_claim_is_marked_unchanged() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[RIGHT]));
    let (code, out, _) = f.run(&ai, &[QUESTION]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("확인 못 함 [1]"), "{out}");
    assert!(!out.contains("    근거 그대로"), "{out}");
}

#[test]
fn the_ai_is_started_without_tools_settings_or_the_repository() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[RIGHT]));
    f.run(&ai, &["--fetched", QUESTION]);
    for n in [1, 2] {
        let argv = f.read(&format!("argv-{n}"));
        for wanted in [
            "-p\n",
            "--tools\n\n",
            "--strict-mcp-config\n",
            "--setting-sources\n\n",
            "--safe-mode\n",
            "--restricted\n",
            "--disable-slash-commands\n",
            "--permission-mode\ndontAsk\n",
            "--permission-prompts\nnone\n",
            "--no-session-persistence\n",
            "--no-chrome\n",
            "--include-hook-events\n",
            "--max-budget-usd\n",
        ] {
            assert!(argv.contains(wanted), "{n} {wanted:?}\n{argv}");
        }
        assert!(!argv.contains("--add-dir") && !argv.contains("--mcp-config\n"));
        let env = f.read(&format!("env-{n}"));
        assert!(env.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY=1\n"), "{env}");
        assert!(!env.contains("do-not-pass"), "{env}");
        assert_eq!(f.read(&format!("ls-{n}")), "", "빈 폴더");
        let cwd = PathBuf::from(f.read(&format!("cwd-{n}")).trim_end());
        assert!(!cwd.starts_with(f.dir.path()), "{cwd:?}");
        assert!(!cwd.exists(), "끝나면 지움");
    }
    // 남은 돈만 다음 호출의 상한
    assert!(f.read("argv-1").contains("--max-budget-usd\n0.2000\n"));
    assert!(f.read("argv-2").contains("--max-budget-usd\n0.1900\n"));
}

#[test]
fn an_ai_that_reports_anything_switched_on_is_not_believed() {
    let with = |name: &str, value: Value| {
        let mut event = init();
        event[name] = value;
        event
    };
    let mut silent = init();
    silent.as_object_mut().unwrap().remove("mcp_servers");
    let bash = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": "id"}}]}});
    let hook = json!({"type": "system", "subtype": "hook_started"});
    let cases: [Vec<Value>; 8] = [
        vec![with("tools", json!(["StructuredOutput", "Read"]))],
        vec![with("mcp_servers", json!([{"name": "x"}]))],
        vec![with(
            "plugins",
            json!([{"name": "u", "source": "u@market"}]),
        )],
        vec![with("skills", json!(["x"]))],
        vec![with("permissionMode", json!("bypassPermissions"))],
        vec![silent],
        vec![init(), bash],
        vec![hook, init()],
    ];
    for mut case in cases {
        let f = Fixture::new();
        case.push(terms());
        let ai = f.ai(&[&case, &[init(), claims(&[RIGHT])]]);
        let (code, out, _) = f.run(&ai, &["--fetched", QUESTION]);
        assert_eq!(code, UNDECIDED, "{case:?}\n{out}");
        assert!(out.contains("모름: ") && out.contains("버림"), "{out}");
        assert!(!out.contains("3이에요"), "{out}");
        assert_eq!(f.read("prompt-2"), "", "더 부르지 않음");
    }
}

#[test]
fn key_files_and_uncommitted_files_never_reach_the_ai() {
    let f = Fixture::new();
    f.commit(".env", "MAX_RETRY_PASSWORD=hunter-one\n", "설정");
    f.commit("server.key", "MAX_RETRY hunter-two\n", "열쇠");
    fs::write(f.repo().join("notes.txt"), "MAX_RETRY hunter-three\n").unwrap();
    let ai = f.answering(claims(&[RIGHT]));
    f.run(&ai, &["--fetched", QUESTION]);
    let seen = f.read("prompt-1") + &f.read("prompt-2");
    assert!(seen.contains("src/retry.ts"), "{seen}");
    for hidden in ["hunter", ".env", "server.key", "notes.txt"] {
        assert!(!seen.contains(hidden), "{hidden}\n{seen}");
    }
}

#[test]
fn a_claim_the_evidence_does_not_spell_out_is_dropped() {
    let cases: [(&str, &[u64]); 6] = [
        ("MAX_RETRY 값은 5예요.", &[1]),
        ("RETRY_DELAY 값은 3이에요.", &[1]),
        ("재시도해요.", &[]),
        ("MAX_RETRY 값은 3이에요.", &[9]),
        ("MAX_RETRY 값은 3이에요.", &[1, 9]),
        ("MAX_RETRY 값은 3이에요.", &[0]),
    ];
    for case in cases {
        let f = Fixture::new();
        let ai = f.answering(claims(&[case]));
        let (code, out, _) = f.run(&ai, &["--fetched", QUESTION]);
        assert_eq!(code, UNDECIDED, "{case:?}\n{out}");
        assert!(out.contains("모름"), "{case:?}\n{out}");
        assert!(out.contains("뺀 문장 1개"), "{case:?}\n{out}");
        assert!(!out.contains(case.0), "{case:?}\n{out}");
    }
}

#[test]
fn no_claims_and_no_evidence_are_both_answered_with_unknown() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[]));
    let (code, out, _) = f.run(&ai, &["--fetched", QUESTION]);
    assert_eq!(code, UNDECIDED);
    assert!(out.contains("모름: "), "{out}");

    let f = Fixture::new();
    let nothing = result(json!({"terms": ["없는낱말"]}));
    let ai = f.ai(&[&[init(), nothing]]);
    let (code, out, _) = f.run(&ai, &["--fetched", "점심 뭐 먹지"]);
    assert_eq!(code, UNDECIDED);
    assert!(out.contains("모름: 근거를 찾지 못함"), "{out}");
    assert!(out.contains("비용 $0.0100"), "{out}");
}

#[test]
fn a_why_question_and_a_commit_message_are_never_marked_unchanged() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[RIGHT]));
    let (code, out, _) = f.run(&ai, &["--fetched", "MAX_RETRY는 왜 3이야?"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("확인 못 함 [1]"), "{out}");

    let f = Fixture::new();
    f.commit("src/a.ts", "1\n", "MAX_RETRY를 결제사 제한에 맞춤");
    let ai = f.answering(claims(&[("결제사 제한에 맞춤.", &[2])]));
    let (code, out, _) = f.run(&ai, &["--fetched", QUESTION]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("확인 못 함 [2]"), "{out}");
    assert!(out.contains("\"MAX_RETRY를 결제사 제한에 맞춤\""), "{out}");
}

#[test]
fn hitting_the_cost_or_time_limit_is_answered_with_unknown() {
    let f = Fixture::new();
    let over = json!({"type": "result", "subtype": "error_max_budget_usd",
                      "is_error": true, "total_cost_usd": 0.19});
    let ai = f.answering(over);
    let (code, out, _) = f.run(&ai, &["--fetched", QUESTION]);
    assert_eq!(code, UNDECIDED);
    assert!(out.contains("모름: 비용 상한에 닿음"), "{out}");
    assert!(out.contains("비용 $0.2000 (상한 $0.20)"), "{out}");

    let f = Fixture::new();
    let ai = f.ai_script("sleep 20");
    let started = std::time::Instant::now();
    let (code, out, _) = f.run(&ai, &["--time-limit", "2", QUESTION]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("모름: 시간 상한에 닿음"), "{out}");
    assert!(out.contains("알리지 않고 끝난 호출"), "{out}");
    assert!(started.elapsed().as_secs() < 15);
}

#[test]
fn text_from_the_ai_cannot_move_the_terminal() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[("\u{1b}[2J\n    근거 그대로", &[1])]));
    let (_, out, _) = f.run(&ai, &[QUESTION]);
    assert!(!out.contains('\u{1b}'), "{out:?}");
    assert!(!out.contains("\n    근거 그대로"), "{out}");
}

#[test]
fn a_claude_inside_the_repository_is_not_run() {
    let f = Fixture::new();
    let bin = f.repo().join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = f.dir.path().join("ran");
    script(
        &bin.join("claude"),
        &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    let mut path = bin.into_os_string();
    path.push(":/usr/bin:/bin");
    let (code, out, err) = f.askt(&["ask", "--local", "--repo", "repo", QUESTION], path);
    assert_eq!(code, UNDECIDED, "{out}{err}");
    assert!(err.contains("claude를 찾지 못함"), "{err}");
    assert!(!marker.exists());
}

#[test]
fn a_wrong_command_is_refused_before_any_ai_call() {
    let f = Fixture::new();
    let ai = f.answering(claims(&[RIGHT]));
    let path = || std::env::var_os("PATH").unwrap();
    let without_local = ["ask", "--claude", ai.to_str().unwrap(), QUESTION];
    assert_eq!(f.askt(&without_local, path()).0, INVALID);
    for args in [
        vec![],
        vec![" "],
        vec!["하나", "둘"],
        vec!["--max-cost", "2", QUESTION],
        vec!["--max-cost", "0", QUESTION],
        vec!["--time-limit", "301", QUESTION],
        vec!["--model", "--x", QUESTION],
    ] {
        assert_eq!(f.run(&ai, &args).0, INVALID, "{args:?}");
    }
    assert_eq!(f.read("prompt-1"), "");
}
