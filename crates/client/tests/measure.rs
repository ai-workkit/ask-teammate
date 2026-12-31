//! `scripts/measure-ask.py`를 지어낸 AI로 시험함. 진짜 AI는 부르지 않음. python3이 필요함

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/measure-ask.py");

/// 안내 문서를 받았을 때만 답하는 AI. 부를 때마다 `calls`에 한 줄을 남김
const AI: &str = r#"#!/bin/sh
input=$(cat)
echo call >> "$(dirname "$0")/calls"
echo '{"type":"system","subtype":"init","tools":["StructuredOutput"],"mcp_servers":[],"slash_commands":[],"skills":[],"plugins":[],"permissionMode":"dontAsk"}'
case $input in
  *'"files"'*) out='{"terms":["MAX_RETRY"]}' ;;
  *CONTRIBUTING*) out='{"claims":[{"text":"make check를 돌려요.","evidence":[1]},{"text":"9번 돌려요.","evidence":[1]}]}' ;;
  *) out='{"claims":[]}' ;;
esac
echo '{"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.01,"structured_output":'"$out"'}'
"#;

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

/// 저장소, 질문 파일, 지어낸 AI가 든 폴더
fn folder(ai: &str) -> tempfile::TempDir {
    let top = tempfile::tempdir().unwrap();
    let repo = top.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("CONTRIBUTING.md"), "PR 전에 make check\n").unwrap();
    fs::write(repo.join("retry.ts"), "MAX_RETRY = 3\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "c"]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let head = "refs/remotes/origin/HEAD";
    git(&repo, &["symbolic-ref", head, "refs/remotes/origin/main"]);
    fs::write(top.path().join("questions"), "검사는?\n\n횟수는?\n").unwrap();
    // 쓰기로 연 파일이 남아 실행이 막히지 않게 다른 프로세스가 씀
    let written = Command::new("sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod +x \"$1\"", "sh"])
        .arg(top.path().join("claude"))
        .arg(ai)
        .status()
        .unwrap();
    assert!(written.success());
    top
}

fn measure(top: &Path, args: &[&str]) -> (i32, String, String) {
    let done = Command::new("python3")
        .current_dir(top)
        .args([SCRIPT, "--askt", env!("CARGO_BIN_EXE_askt")])
        .args(["--repo", "repo", "--questions", "questions", "--claude"])
        .arg(top.join("claude"))
        .args(args)
        .env("PYTHONUTF8", "1")
        // 이 컴퓨터의 진짜 기록을 열지 않게 함
        .env("CLAUDE_CONFIG_DIR", top.join("config"))
        .env("CODEX_HOME", top.join("codex"))
        .output()
        .unwrap();
    (
        done.status.code().unwrap(),
        String::from_utf8(done.stdout).unwrap(),
        String::from_utf8(done.stderr).unwrap(),
    )
}

fn calls(top: &Path) -> usize {
    fs::read_to_string(top.join("calls"))
        .unwrap_or_default()
        .lines()
        .count()
}

#[test]
fn both_ways_are_asked_and_counted_side_by_side() {
    let top = folder(AI);
    fs::write(top.path().join("questions"), "검사는?\n").unwrap();
    let (code, out, err) = measure(top.path(), &["--repeat", "2", "--budget", "0.8"]);
    assert_eq!(code, 0, "{out}{err}");
    // 질문 1개 x 2번 x 끔과 켬 x AI 호출 2번
    assert_eq!(calls(top.path()), 8);
    for wanted in [
        "| Q1 | 끔 | 0/2 | 0 | 0 | $0.0400 | ",
        "| Q1 | 켬 | 2/2 | 2 | 2 (근거에 없는 숫자 2) | $0.0400 | ",
        "| 찾은 근거로는 알 수 없음 2 |",
        "| Q1 | 켬 | 2 | CONTRIBUTING.md |",
        "| Q1 | 끔 | 2 | - |",
    ] {
        assert!(out.contains(wanted), "{wanted}\n{out}");
    }
    let here = top.path().to_str().unwrap();
    for hidden in ["검사는", "make check", here] {
        assert!(!out.contains(hidden), "{hidden}\n{out}");
    }
}

/// 기록을 켜고 끈 것을 견줌. 채점할 화면은 남기되 남이 읽지 못하는 새 폴더에만
#[test]
fn records_are_compared_and_the_screens_are_kept_only_in_a_new_private_folder() {
    let ai = AI.replace("CONTRIBUTING*", "'\"record\"'*").replace(
        r#"{"text":"9번 돌려요.","evidence":[1]}"#,
        r#"{"text":"check","evidence":[1]}"#,
    );
    let top = folder(&ai);
    fs::write(top.path().join("questions"), "검사는?\n").unwrap();
    let here = top.path().join("repo").canonicalize().unwrap();
    let here = here.to_str().unwrap();
    let name = here.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let records = top.path().join("config/projects").join(name);
    fs::create_dir_all(&records).unwrap();
    let said = format!(
        r#"{{"type":"user","version":"2.1.358","sessionId":"s","uuid":"u","timestamp":"2026-12-01T10:00:00Z","cwd":"{here}","isSidechain":false,"promptSource":"sdk","message":{{"role":"user","content":"MAX_RETRY 뒤에 make check"}}}}"#
    );
    fs::write(records.join("s.jsonl"), said + "\n").unwrap();
    let args = ["--compare", "records", "--repeat", "1", "--budget", "1"];
    let args = [&args[..], &["--answers", "answers"]].concat();
    let (code, out, err) = measure(top.path(), &args);
    assert_eq!(code, 0, "{out}{err}");
    for wanted in [
        "| 질문 | 내 기록 | 답이 나옴 |",
        "| Q1 | 끔 | 0/1 | 0 | 0 | $0.0200 | ",
        "| Q1 | 켬 | 1/1 | 2 | 0 | $0.0300 | ",
        "| Q1 | 켬 | 1 | 기록 |",
    ] {
        assert!(out.contains(wanted), "{wanted}\n{out}");
    }
    assert!(!out.contains("make check"), "{out}");
    let answers = top.path().join("answers");
    let kept = fs::read_to_string(answers.join("Q1-켬-1.txt")).unwrap();
    assert!(kept.contains("make check를 돌려요."), "{kept}");
    assert!(answers.join("Q1-끔-1.txt").is_file());
    let mode = fs::metadata(&answers).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
    // 앞서 남긴 것을 덮지 않고, 부르기 전에 그침
    let before = calls(top.path());
    let (code, _, err) = measure(top.path(), &args);
    assert_eq!(code, 2, "{err}");
    assert_eq!(calls(top.path()), before);
}

#[test]
fn nothing_is_asked_when_the_caps_add_up_to_more_than_the_budget() {
    let top = folder(AI);
    let (code, _, err) = measure(top.path(), &["--repeat", "2", "--budget", "1.59"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--budget"), "{err}");
    assert_eq!(calls(top.path()), 0);
}

/// 잰 것이 아닌 것을 0으로 세지 않고 멈춤
#[test]
fn a_failed_run_ends_the_measurement_and_is_not_counted() {
    let top = folder(AI);
    let args = ["--repeat", "1", "--budget", "9", "--max-cost", "2"];
    let (code, out, err) = measure(top.path(), &args);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("다 재지 못함: Q1 끔 1번째"), "{out}");
    assert!(!out.contains("| 모두 |"), "{out}");
    assert_eq!(calls(top.path()), 0);
}

/// 비용을 알리지 않은 호출은 0달러로 보이지 않음
#[test]
fn an_unreported_cost_is_said_to_be_unknown() {
    let top = folder(&AI.replace("\"total_cost_usd\":0.01,", ""));
    let (code, out, err) = measure(top.path(), &["--repeat", "1", "--budget", "1"]);
    assert_eq!(code, 0, "{out}{err}");
    // 질문이 여럿이면 「모두」에 합침
    for wanted in [
        "| Q2 | 켬 | 1/1 | 1 | 1 (근거에 없는 숫자 1) | $0.0000 이상(1번은 모름) | ",
        "| 모두 | 켬 | 2/2 | 2 | 2 (근거에 없는 숫자 2) | $0.0000 이상(2번은 모름) | ",
    ] {
        assert!(out.contains(wanted), "{wanted}\n{out}");
    }
}
