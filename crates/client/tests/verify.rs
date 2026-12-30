//! `askt verify`를 저장소 밖 폴더에서 실행 파일로 부름

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const OK: i32 = 0;
const STALE: i32 = 1;
const UNDECIDED: i32 = 2;
const INVALID: i32 = 3;

const FILE: &str = "src/retry.ts";

struct Fixture {
    dir: tempfile::TempDir,
    first: String,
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

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir(dir.path().join("elsewhere")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let mut f = Self {
            dir,
            first: String::new(),
        };
        f.first = f.commit(FILE, "export const MAX_RETRY = 3;\n");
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
    fn commit(&self, path: &str, content: &str) -> String {
        fs::write(self.repo().join(path), content).unwrap();
        git(&self.repo(), &["add", "-A"]);
        git(&self.repo(), &["commit", "-q", "-m", "변경"]);
        git(
            &self.repo(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(&self.repo(), &["rev-parse", "HEAD"])
    }

    fn code(&self, id: &str) -> Value {
        json!({"id": id, "kind": "code", "commit": self.first, "path": FILE, "lines": [1, 1]})
    }

    fn input(&self) -> Value {
        json!({"claims": [{"text": "재시도는 3번이에요.", "evidence": ["e1"]}],
               "evidence": [self.code("e1")]})
    }

    /// 저장소 밖 폴더에 실행 파일을 옮겨 놓고 부름
    fn run(&self, args: &[&str], stdin: &[u8]) -> (i32, String, String) {
        let elsewhere = self.dir.path().join("elsewhere");
        let askt = elsewhere.join("askt");
        if !askt.exists() {
            fs::copy(env!("CARGO_BIN_EXE_askt"), &askt).unwrap();
        }
        let mut child = loop {
            let spawned = Command::new(&askt)
                .current_dir(&elsewhere)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            match spawned {
                Ok(child) => break child,
                // 다른 시험이 막 복사한 파일을 아직 쥐고 있을 수 있음(Linux)
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => panic!("{e}"),
            }
        };
        let _ = child.stdin.take().unwrap().write_all(stdin);
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    fn verify(&self, input: &Value, extra: &[&str]) -> (i32, String, String) {
        let repo = self.repo();
        let mut args = vec!["verify", "--repo", repo.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.run(&args, input.to_string().as_bytes())
    }

    /// `--fetched --json`의 종료 코드와 결과
    fn judged(&self, input: &Value) -> (i32, Value) {
        let (code, out, err) = self.verify(input, &["--fetched", "--json"]);
        let value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
        (code, value)
    }
}

#[test]
fn unchanged_evidence_exits_zero() {
    let f = Fixture::new();
    let (code, got) = f.judged(&f.input());
    assert_eq!(code, OK, "{got}");
    assert_eq!(got["status"], "confirmed");
    assert_eq!(got["claims"][0]["status"], "confirmed");
    assert_eq!(got["evidence"][0]["state"], "same");
    assert_eq!(got["checked_at"]["ref"], "origin/main");
    assert_eq!(got["checked_at"]["commit"], f.first.as_str());
}

#[test]
fn a_changed_value_exits_one() {
    let f = Fixture::new();
    f.commit(FILE, "export const MAX_RETRY = 5;\n");
    let (code, got) = f.judged(&f.input());
    assert_eq!(code, STALE, "{got}");
    assert_eq!(got["status"], "changed");
    assert_eq!(got["evidence"][0]["state"], "changed");
}

#[test]
fn made_up_evidence_and_paths_outside_the_repository_exit_one() {
    let f = Fixture::new();
    fs::write(f.dir.path().join("secret"), "top-secret\n").unwrap();
    for path in ["src/none.ts", "../secret", "/etc/hosts"] {
        let mut input = f.input();
        input["evidence"][0]["path"] = path.into();
        let (code, got) = f.judged(&input);
        assert_eq!(code, STALE, "{path} {got}");
        assert_eq!(got["claims"][0]["status"], "unknown", "{path}");
        assert!(!got.to_string().contains("top-secret"));
    }
}

#[test]
fn what_cannot_be_judged_never_exits_zero() {
    let f = Fixture::new();
    // 원격을 방금 받았다는 말이 없음
    let (code, out, _) = f.verify(&f.input(), &["--json"]);
    assert_eq!(code, UNDECIDED, "{out}");
    let got: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(got["claims"][0]["status"], "record_only");
    assert_eq!(got["claims"][0]["caveats"], json!(["stale_target"]));

    // 근거 없는 문장, 기록뿐인 근거, 이 판이 모르는 종류, 없는 커밋
    for input in [
        json!({"claims": [{"text": "아마 3번", "evidence": []}], "evidence": []}),
        json!({"evidence": [{"id": "e1", "kind": "record"}]}),
        json!({"evidence": [{"id": "e1", "kind": "hologram"}]}),
        json!({"evidence": [{"id": "e1", "kind": "commit", "commit": "0123456789abcdef"}]}),
        json!({"evidence": [{"id": "e1", "kind": "test", "commit": f.first, "exit_code": 0}]}),
        json!({"evidence": [{"id": "e1", "kind": "commit", "commit": f.first}]}),
    ] {
        let (code, got) = f.judged(&input);
        assert_eq!(code, UNDECIDED, "{input} {got}");
        assert_ne!(got["status"], "confirmed", "{input}");
    }
}

#[test]
fn unread_related_commits_are_listed_until_they_are_read() {
    let f = Fixture::new();
    let related = f.commit("src/use.ts", "loop(MAX_RETRY + 2);\n");
    let (code, got) = f.judged(&f.input());
    assert_eq!(code, UNDECIDED, "{got}");
    assert_eq!(got["claims"][0]["related"][0]["commit"], related.as_str());
    assert_eq!(got["claims"][0]["related"][0]["read"], false);
    let (_, text, _) = f.verify(&f.input(), &["--fetched"]);
    assert!(text.contains("읽지 않은 관련 변경 1개"), "{text}");
    assert!(text.contains(&related[..12]), "{text}");

    let mut input = f.input();
    input["read"] = json!([related]);
    let (code, got) = f.judged(&input);
    assert_eq!(code, OK, "{got}");
    assert_eq!(got["claims"][0]["related"][0]["read"], true);
}

#[test]
fn the_worst_claim_decides_the_exit_code() {
    let f = Fixture::new();
    f.commit("b", "x = 1\n");
    let second = f.commit("b", "x = 2\n");
    let input = json!({"evidence": [
        f.code("e1"),
        {"id": "e2", "kind": "record"},
        {"id": "e3", "kind": "code", "commit": second, "path": "b", "lines": [9, 9]},
    ]});
    let (code, got) = f.judged(&input);
    assert_eq!(code, STALE, "{got}");
    assert_eq!(got["claims"].as_array().unwrap().len(), 3);
    assert_eq!(got["status"], "unknown");
}

#[test]
fn the_text_does_not_say_the_answer_is_right() {
    let f = Fixture::new();
    let (code, text, _) = f.verify(&f.input(), &["--fetched"]);
    assert_eq!(code, OK, "{text}");
    assert!(text.contains("[근거 그대로]"), "{text}");
    assert!(text.contains("문장이 맞는지는 보지 않음"), "{text}");
    let list = json!({"evidence": [f.code("e1")]});
    let (_, listed, _) = f.verify(&list, &["--fetched"]);
    assert!(listed.contains("[근거 그대로] 근거 e1"), "{listed}");
    for word in ["확인됨", "맞음", "정답", "confirmed"] {
        assert!(!text.contains(word), "{word}: {text}");
    }
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let f = Fixture::new();
    let nasty = "\u{1b}[2J\u{9b}31m\u{202e}\r\u{7f}\u{e0041}";
    let inputs = [
        json!({"claims": [{"text": nasty, "evidence": [nasty]}],
               "evidence": [{"id": nasty, "kind": nasty, "commit": nasty, "path": nasty}]}),
        json!({"evidence": [{"id": "e", "kind": "code", "commit": f.first, "path": nasty, "lines": [1, 1]}]}),
        json!({ nasty: 1, "evidence": [] }),
    ];
    for input in inputs {
        for extra in [&["--fetched"][..], &["--fetched", "--json"]] {
            let (code, out, err) = f.verify(&input, extra);
            assert_ne!(code, OK);
            for c in out.chars().chain(err.chars()) {
                assert!(
                    c == '\n' || !(c.is_control() || matches!(c, '\u{202e}' | '\u{e0041}')),
                    "{c:?} in {out:?} {err:?}"
                );
            }
        }
    }
}

#[test]
fn invalid_input_exits_three_with_nothing_on_stdout() {
    let f = Fixture::new();
    let code_without_lines =
        json!({"evidence": [{"id": "e1", "kind": "code", "commit": f.first, "path": FILE}]});
    let mut twice = f.input();
    twice["evidence"] = json!([f.code("e1"), f.code("e1")]);
    let mut dangling = f.input();
    dangling["claims"][0]["evidence"] = json!(["e2"]);
    let mut unused = f.input();
    unused["evidence"] = json!([f.code("e1"), f.code("e2")]);
    let mut misspelled = f.input();
    misspelled["evidence"][0]["txet"] = "x".into();
    let mut version = f.input();
    version["v"] = 2.into();
    let mut short_read = f.input();
    short_read["read"] = json!(["abc1234"]);
    let many = json!({"evidence": (0..101).map(|i| f.code(&format!("e{i}"))).collect::<Vec<_>>()});
    for input in [
        json!({"evidence": []}),
        json!({"claims": [], "evidence": [f.code("e1")]}),
        json!([]),
        code_without_lines,
        twice,
        dangling,
        unused,
        misspelled,
        version,
        short_read,
        many,
    ] {
        let (code, out, err) = f.verify(&input, &["--fetched"]);
        assert_eq!(code, INVALID, "{input} {out}{err}");
        assert!(out.is_empty() && err.starts_with("askt: "), "{out}{err}");
    }

    let repo = f.repo();
    let repo = repo.to_str().unwrap();
    let mut huge = f.input().to_string().into_bytes();
    huge.resize(1024 * 1024 + 1, b' ');
    for (args, stdin) in [
        (vec!["verify", "--repo", repo], &b"not json"[..]),
        (vec!["verify", "--repo", repo], &huge),
        (vec!["verify", "--repo", repo, "/dev/zero"], b""),
        (vec!["verify", "--repo", repo, "no-such-file"], b""),
        (vec!["verify", "--repo", "."], b"{}"),
        (vec!["verify", "--nope"], b""),
        (vec!["ask"], b""),
        (vec![], b""),
    ] {
        let (code, out, _) = f.run(&args, stdin);
        assert_eq!(code, INVALID, "{args:?}");
        assert!(out.is_empty(), "{args:?} {out}");
    }
}

#[test]
fn the_list_can_come_from_a_file_and_a_repository_without_a_default_branch_is_undecided() {
    let f = Fixture::new();
    let file = f.dir.path().join("elsewhere/list.json");
    fs::write(&file, f.input().to_string()).unwrap();
    let repo = f.repo();
    let args = [
        "verify",
        "--fetched",
        "--repo",
        repo.to_str().unwrap(),
        "list.json",
    ];
    assert_eq!(f.run(&args, b"").0, OK);

    git(&repo, &["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
    let (code, out, err) = f.run(&args, b"");
    assert_eq!(code, UNDECIDED, "{err}");
    assert!(out.is_empty() && err.contains("기본 브랜치"), "{err}");
    assert!(err.contains("git remote set-head origin -a"), "{err}");
}

#[test]
fn the_text_says_why_it_could_not_confirm() {
    let f = Fixture::new();
    let (_, text, _) = f.verify(&f.input(), &[]);
    assert!(text.contains("방금 받았는지 알 수 없음"), "{text}");

    let mut gone = f.input();
    gone["evidence"][0]["commit"] = "0123456789abcdef".into();
    gone["evidence"][0]["text"] = "export const MAX_RETRY = 3;".into();
    let (code, text, _) = f.verify(&gone, &["--fetched"]);
    assert_eq!(code, UNDECIDED, "{text}");
    assert!(
        text.contains("근거 커밋이 없어 기록한 글로만 견줌"),
        "{text}"
    );

    // 기본 브랜치와 이어지지 않은 이력이라 대신 삼을 커밋이 없음
    git(&f.repo(), &["switch", "-q", "--orphan", "feat"]);
    fs::create_dir_all(f.repo().join("src")).unwrap();
    fs::write(f.repo().join(FILE), "export const MAX_RETRY = 3;\n").unwrap();
    git(&f.repo(), &["add", "-A"]);
    git(&f.repo(), &["commit", "-q", "-m", "가지"]);
    let mut outside = f.input();
    outside["evidence"][0]["commit"] = git(&f.repo(), &["rev-parse", "HEAD"]).into();
    let (code, text, _) = f.verify(&outside, &["--fetched"]);
    assert_eq!(code, UNDECIDED, "{text}");
    assert!(text.contains("근거 커밋이 기본 브랜치에 없음"), "{text}");
}

/// squash로 합친 저장소에서는 근거 커밋과의 차이를 읽었다고 `read`에 적어야 「근거 그대로」
#[test]
fn the_difference_from_the_evidence_commit_is_named_and_can_be_read() {
    let f = Fixture::new();
    git(&f.repo(), &["switch", "-q", "-c", "feat"]);
    let read_at = f.commit("src/limit.ts", "const LIMIT = MAX_RETRY * BASE;\n");
    f.commit("src/base.ts", "export const BASE = 9;\n");
    git(&f.repo(), &["switch", "-q", "main"]);
    git(&f.repo(), &["merge", "-q", "--squash", "feat"]);
    git(&f.repo(), &["commit", "-q", "-m", "squash"]);
    git(
        &f.repo(),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    let merged = git(&f.repo(), &["rev-parse", "HEAD"]);

    let mut input = f.input();
    input["evidence"][0] = json!({"id": "e1", "kind": "code", "commit": read_at, "path": "src/limit.ts", "lines": [1, 1]});
    let (code, got) = f.judged(&input);
    assert_eq!(code, UNDECIDED, "{got}");
    let name = format!("{read_at}..{merged}");
    assert_eq!(got["claims"][0]["related"][0]["commit"], name.as_str());
    assert_eq!(got["evidence"][0]["merged_at"], merged.as_str());
    let (_, text, _) = f.verify(&input, &["--fetched"]);
    let shown = format!("git diff {}..{}", &read_at[..12], &merged[..12]);
    assert!(text.contains(&shown), "{text}");

    input["read"] = json!([name]);
    let (code, got) = f.judged(&input);
    assert_eq!(code, OK, "{got}");

    for bad in [
        "a..b".to_owned(),
        format!("{merged}..HEAD"),
        format!("{merged}...{merged}"),
    ] {
        input["read"] = json!([bad]);
        assert_eq!(
            f.verify(&input, &["--fetched", "--json"]).0,
            INVALID,
            "{bad}"
        );
    }
}

/// 맞는 코드 근거와 `extra`를 한 문장에 묶음
fn code_and(f: &Fixture, text: &str, extra: Value) -> Value {
    json!({"claims": [{"text": text, "evidence": ["e1", "e2"]}],
           "evidence": [f.code("e1"), extra]})
}

fn test_run(commit: &str, exit_code: i32) -> Value {
    json!({"id": "e2", "kind": "test", "commit": commit, "exit_code": exit_code})
}

#[test]
fn a_test_run_on_a_missing_commit_is_not_hidden_by_good_code() {
    let f = Fixture::new();
    let input = code_and(&f, "재시도는 3번이에요.", test_run("0123456789abcdef", 0));
    let (code, got) = f.judged(&input);
    assert_eq!(code, UNDECIDED, "{got}");
    assert_eq!(got["evidence"][1]["reason"], "commit_missing");
}

#[test]
fn a_test_run_with_a_made_up_commit_is_wrong() {
    let f = Fixture::new();
    let input = code_and(&f, "재시도는 3번이에요.", test_run("HEAD~1", 0));
    let (code, got) = f.judged(&input);
    assert_eq!(code, STALE, "{got}");
    assert_eq!(got["evidence"][1]["reason"], "bad_commit");
    assert_eq!(got["claims"][0]["status"], "unknown");
}

#[test]
fn a_past_test_run_cannot_confirm_a_claim() {
    let f = Fixture::new();
    let input = code_and(&f, "시험이 통과해요.", test_run(&f.first, 1));
    let (code, got) = f.judged(&input);
    assert_eq!(code, UNDECIDED, "{got}");
    assert_eq!(got["claims"][0]["status"], "record_only");
}

/// 상한까지는 받고 하나만 넘어도 거절
#[test]
fn input_limits_accept_the_edge_and_refuse_one_more() {
    let f = Fixture::new();
    let record = |id: String| json!({"id": id, "kind": "record"});
    let evidence = |n: usize| {
        let ids: Vec<String> = (0..n).map(|i| format!("e{i}")).collect();
        json!({"claims": [{"text": "글", "evidence": ids.clone()}],
               "evidence": ids.into_iter().map(record).collect::<Vec<_>>()})
    };
    let claims = |n: usize| {
        json!({"claims": (0..n).map(|_| json!({"text": "글", "evidence": ["e"]})).collect::<Vec<_>>(),
               "evidence": [record("e".into())]})
    };
    let read =
        |n: usize| json!({"evidence": [record("e".into())], "read": vec!["a".repeat(40); n]});
    let id = |n: usize| json!({"evidence": [record("i".repeat(n))]});
    for (within, over) in [
        (evidence(100), evidence(101)),
        (claims(100), claims(101)),
        (read(1000), read(1001)),
        (id(64), id(65)),
    ] {
        let (code, _, err) = f.verify(&within, &["--fetched"]);
        assert_eq!(code, UNDECIDED, "{err}");
        let (code, out, err) = f.verify(&over, &["--fetched"]);
        assert_eq!(code, INVALID, "{out}{err}");
    }

    let repo = f.repo();
    let args = ["verify", "--fetched", "--repo", repo.to_str().unwrap()];
    let mut input = f.input().to_string().into_bytes();
    input.resize(1024 * 1024, b' ');
    assert_eq!(f.run(&args, &input).0, OK);
    input.push(b' ');
    assert_eq!(f.run(&args, &input).0, INVALID);
}

#[test]
fn a_renamed_file_with_control_characters_is_shown_escaped() {
    let f = Fixture::new();
    git(&f.repo(), &["mv", FILE, "src/re\u{1b}[2J\u{202e}name.ts"]);
    f.commit("note", "x\n");
    for extra in [&["--fetched"][..], &["--fetched", "--json"]] {
        let (_, out, err) = f.verify(&f.input(), extra);
        assert!(out.contains("name.ts"), "{out}{err}");
        assert!(
            !out.contains('\u{1b}') && !out.contains('\u{202e}'),
            "{out:?}"
        );
    }
    let (_, text, _) = f.verify(&f.input(), &["--fetched"]);
    assert!(
        text.contains("지금은 src/re\\u{1b}[2J\\u{202e}name.ts:1"),
        "{text}"
    );
}

#[test]
fn a_changed_value_exits_one_even_without_fetched() {
    let f = Fixture::new();
    f.commit(FILE, "export const MAX_RETRY = 5;\n");
    let (code, out, _) = f.verify(&f.input(), &[]);
    assert_eq!(code, STALE, "{out}");
}

#[test]
fn a_good_claim_next_to_one_without_evidence_exits_two() {
    let f = Fixture::new();
    let mut input = f.input();
    input["claims"]
        .as_array_mut()
        .unwrap()
        .push(json!({"text": "근거 없는 말", "evidence": []}));
    let (code, got) = f.judged(&input);
    assert_eq!(code, UNDECIDED, "{got}");
    assert_eq!(got["claims"][0]["status"], "confirmed");
}

#[test]
fn a_symbolic_link_out_of_the_repository_is_not_followed() {
    let f = Fixture::new();
    fs::write(f.dir.path().join("secret"), "top-secret\n").unwrap();
    std::os::unix::fs::symlink("../../secret", f.repo().join("src/link")).unwrap();
    let commit = f.commit("note", "x\n");
    let input = json!({"evidence": [
        {"id": "e1", "kind": "code", "commit": commit, "path": "src/link", "lines": [1, 1]},
    ]});
    let (code, got) = f.judged(&input);
    assert_eq!(code, STALE, "{got}");
    assert!(!got.to_string().contains("top-secret"));
}

#[test]
fn running_out_of_time_is_undecided() {
    let f = Fixture::new();
    let input = code_and(&f, "재시도는 3번이에요.", test_run(&f.first, 0));
    let (code, out, err) = f.verify(&input, &["--fetched", "--json", "--time-limit", "0"]);
    assert_eq!(code, UNDECIDED, "{out}{err}");
    let got: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(got["evidence"][0]["reason"], "limit");
    assert_eq!(got["evidence"][1]["reason"], "limit");
    for bad in ["121", "-1", "x"] {
        let (code, out, _) = f.verify(&input, &["--time-limit", bad]);
        assert_eq!(code, INVALID, "{bad} {out}");
    }
}
