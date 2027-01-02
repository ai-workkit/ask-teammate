//! `askt ask --local --keep`와 `askt past`를 지어낸 저장소와 지어낸 AI의 답으로 시험함

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;
use support::{git, script};

#[path = "support/ai.rs"]
mod support;

const FRESH: i32 = 0;
const STALE: i32 = 1;
const UNDECIDED: i32 = 2;
const INVALID: i32 = 3;
const QUESTION: &str = "결제 MAX_RETRY 재시도는 몇 번까지야?";
const RIGHT: &str = "MAX_RETRY 값은 3이에요.";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let f = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        f.repository("repo");
        f.commit("src/retry.ts", "export const MAX_RETRY = 3;\n", "재시도");
        f
    }

    fn repository(&self, name: &str) {
        let repo = self.dir.path().join(name);
        fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let head = "refs/remotes/origin/HEAD";
        git(&repo, &["symbolic-ref", head, "refs/remotes/origin/main"]);
    }

    fn commit(&self, path: &str, content: &str, message: &str) {
        self.commit_in("repo", path, content, message);
    }

    fn commit_in(&self, repo: &str, path: &str, content: &str, message: &str) {
        let repo = self.dir.path().join(repo);
        fs::write(repo.join(path), content).unwrap();
        git(&repo, &["add", "-A", "-f"]);
        git(&repo, &["commit", "-q", "-m", message]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    fn store(&self) -> PathBuf {
        self.dir.path().join(".config/askt/answers.json")
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.dir.path().join("calls")).map_or(0, |s| s.lines().count())
    }

    fn askt(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_askt"))
            .current_dir(self.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.dir.path())
            .args(args)
            .output()
            .unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// `question`에 `claims`로 답하는 AI에게 물음
    fn ask(
        &self,
        options: &[&str],
        question: &str,
        claims: &[(&str, &[u64])],
    ) -> (i32, String, String) {
        let init = json!({"type": "system", "subtype": "init", "tools": ["StructuredOutput"],
            "mcp_servers": [], "slash_commands": [], "skills": [],
            "plugins": [{"name": "p", "source": "p@builtin"}], "permissionMode": "dontAsk"});
        let claims: Vec<Value> = claims
            .iter()
            .map(|(text, evidence)| json!({"text": text, "evidence": evidence}))
            .collect();
        for (name, output) in [
            ("terms", json!({"terms": ["MAX_RETRY"]})),
            ("claims", json!({"claims": claims})),
        ] {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "total_cost_usd": 0.01, "structured_output": output});
            fs::write(self.dir.path().join(name), format!("{init}\n{result}\n")).unwrap();
        }
        let ai = self.dir.path().join("claude");
        let dir = self.dir.path().display();
        script(
            &ai,
            &format!(
                "#!/bin/sh\nprompt=$(cat)\necho call >> '{dir}/calls'\n\
                 case \"$prompt\" in *'\"evidence\":'*) cat '{dir}/claims';; *) cat '{dir}/terms';; esac\n"
            ),
        );
        let mut all = vec![
            "ask",
            "--local",
            "--claude",
            ai.to_str().unwrap(),
            "--repo",
            "repo",
        ];
        all.extend(options);
        all.push(question);
        self.askt(&all)
    }

    fn keep(&self) -> String {
        let (code, out, err) = self.ask(&["--fetched", "--keep"], QUESTION, &[(RIGHT, &[1])]);
        assert_eq!(code, FRESH, "{out}{err}");
        out
    }

    fn past(&self, args: &[&str]) -> (i32, String, String) {
        let mut all = vec!["past", "--repo", "repo"];
        all.extend(args);
        self.askt(&all)
    }
}

#[test]
fn nothing_is_kept_unless_asked() {
    let f = Fixture::new();
    let (code, out, _) = f.ask(&["--fetched"], QUESTION, &[(RIGHT, &[1])]);
    assert_eq!(code, FRESH, "{out}");
    assert!(!f.store().exists());
    assert!(!out.contains("askt past"), "{out}");
    let (code, out, _) = f.past(&["MAX_RETRY"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("남긴 답이 없음"), "{out}");
}

#[test]
fn a_kept_answer_is_found_again_and_judged_without_the_ai() {
    let f = Fixture::new();
    assert!(f.keep().contains("남김: a-1"));
    let calls = f.calls();
    assert!(calls > 0);
    let (code, out, err) = f.past(&["--fetched", "결제", "재시도"]);
    assert_eq!(code, FRESH, "{out}{err}");
    for wanted in [
        QUESTION,
        "\n  MAX_RETRY 값은 3이에요.\n    ◆ 1 code src/retry.ts:1  그대로\n",
        "a-1  ",
    ] {
        assert!(out.contains(wanted), "{wanted}\n{out}");
    }
    // 문장이 거꾸로여도 붙을 수 있어 AI의 문장에는 적지 않음(D-009)
    assert!(!out.contains("근거 그대로"), "{out}");
    assert!(out.contains("문장이 맞는지는 보지 않음"), "{out}");
    assert!(out.contains("AI가 쓴 답이며 사람이 확인하지 않음"), "{out}");
    assert_eq!(f.calls(), calls, "past는 AI를 부르지 않음");
}

#[test]
fn a_kept_answer_whose_code_changed_says_so() {
    let f = Fixture::new();
    f.keep();
    f.commit("src/retry.ts", "export const MAX_RETRY = 5;\n", "늘림");
    let changed = git(&f.dir.path().join("repo"), &["rev-parse", "HEAD"]);
    let (code, out, _) = f.past(&["--fetched", "MAX_RETRY"]);
    assert_eq!(code, STALE, "{out}");
    assert!(
        out.contains("  MAX_RETRY 값은 3이에요.\n    ◆ (근거 바뀜)\n"),
        "{out}"
    );
    assert!(out.contains(&changed[..12]), "{out}");
}

#[test]
fn without_a_fresh_fetch_a_kept_answer_is_not_called_unchanged() {
    let f = Fixture::new();
    f.keep();
    let (code, out, _) = f.past(&["MAX_RETRY"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("◆ (확인 못 함)"), "{out}");
    assert!(out.contains("원격을 방금 받았는지 알 수 없음"), "{out}");
}

/// 값이 그대로라는 것이 까닭을 받치지 않음. 답할 때 낮았던 문장을 다시 볼 때 올리지 않음
#[test]
fn a_sentence_that_was_not_confirmed_when_answered_is_not_raised_later() {
    let f = Fixture::new();
    let why = "왜 MAX_RETRY 값은 3이야?";
    let (code, out, _) = f.ask(&["--fetched", "--keep"], why, &[(RIGHT, &[1])]);
    assert_eq!(code, UNDECIDED, "{out}");
    let (code, out, _) = f.past(&["--fetched", "MAX_RETRY"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(
        out.contains("  MAX_RETRY 값은 3이에요.\n    ◆ (확인 못 함)\n"),
        "{out}"
    );
    assert!(out.contains("답할 때도 확인 못 함"), "{out}");
    // 그 뒤 코드가 바뀐 것은 가리지 않음
    f.commit("src/retry.ts", "export const MAX_RETRY = 5;\n", "늘림");
    let (code, out, _) = f.past(&["--fetched", "MAX_RETRY"]);
    assert_eq!(code, STALE, "{out}");
    assert!(out.contains("바뀜"), "{out}");
}

/// 되돌린 커밋의 말이던 문장은 다른 근거 줄이 그대로여도 지금의 일이 아님
#[test]
fn a_sentence_that_was_outdated_when_answered_stays_outdated() {
    let f = Fixture::new();
    f.keep();
    let mut kept: Value = serde_json::from_slice(&fs::read(f.store()).unwrap()).unwrap();
    kept["answers"][0]["claims"][0]["was"] = "changed".into();
    fs::write(f.store(), kept.to_string()).unwrap();
    let (code, out, _) = f.past(&["--fetched", "MAX_RETRY"]);
    assert_eq!(code, STALE, "{out}");
    assert!(out.contains("◆ (근거 바뀜)"), "{out}");
    assert!(out.contains("답할 때도 근거 바뀜"), "{out}");
}

/// 근거에는 따로 있던 수를 문장이 이으면 가릴 모양이 됨
#[test]
fn a_sentence_that_spells_out_a_phone_number_is_kept_masked() {
    let f = Fixture::new();
    let code = "export const MAX_RETRY = [\"010\", 1234, 5678];\n";
    f.commit("src/retry.ts", code, "나눠 적음");
    let number = "010-1234-5678";
    let sentence = format!("MAX_RETRY 값은 {number}이에요.");
    let (_, out, _) = f.ask(&["--fetched", "--keep"], QUESTION, &[(&sentence, &[1])]);
    assert!(out.contains("남김: a-1"), "{out}");
    let kept = fs::read_to_string(f.store()).unwrap();
    assert!(
        kept.contains("MAX_RETRY") && !kept.contains(number),
        "{kept}"
    );
}

#[test]
fn an_answer_without_sentences_is_not_kept() {
    let f = Fixture::new();
    let (code, out, _) = f.ask(&["--fetched", "--keep"], QUESTION, &[]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("답이 없어 남기지 않음"), "{out}");
    assert!(!f.store().exists());
}

#[test]
fn the_kept_file_is_mine_alone_and_holds_no_code_or_secret() {
    let f = Fixture::new();
    let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let question = format!("MAX_RETRY 값은? {secret}");
    f.ask(&["--fetched", "--keep"], &question, &[(RIGHT, &[1])]);
    let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(f.store()), 0o600);
    assert_eq!(mode(f.dir.path().join(".config/askt")), 0o700);
    let kept = fs::read_to_string(f.store()).unwrap();
    assert!(!kept.contains(&secret), "{kept}");
    assert!(!kept.contains("export const"), "{kept}");
}

#[test]
fn a_path_with_a_secret_in_it_is_not_kept() {
    let f = Fixture::new();
    let name = format!("src/ghp_{}.ts", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    f.commit(&name, "export const MAX_RETRY = 3;\n", "또");
    git(&f.dir.path().join("repo"), &["rm", "-q", "src/retry.ts"]);
    f.commit("src/other.ts", "export const A = 1;\n", "뺌");
    let (_, out, _) = f.ask(&["--fetched", "--keep"], QUESTION, &[(RIGHT, &[1])]);
    assert!(out.contains(RIGHT), "답은 그대로 보임\n{out}");
    assert!(out.contains("남기지 못함"), "{out}");
    assert!(!f.store().exists());
}

#[test]
fn another_repository_does_not_see_my_answers() {
    let f = Fixture::new();
    f.keep();
    f.repository("other");
    f.commit_in(
        "other",
        "src/retry.ts",
        "export const MAX_RETRY = 3;\n",
        "재시도",
    );
    let (code, out, _) = f.askt(&["past", "--repo", "other", "MAX_RETRY"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(!out.contains(RIGHT), "{out}");
    let (code, _, _) = f.askt(&["past", "--repo", "other", "--forget", "a-1"]);
    assert_eq!(code, INVALID, "남의 저장소의 답을 지우지 못함");
    f.askt(&["past", "--repo", "other", "--forget", "all"]);
    assert_eq!(f.past(&["--fetched", "MAX_RETRY"]).0, FRESH);
}

#[test]
fn words_pick_the_answer_and_no_words_list_the_questions() {
    let f = Fixture::new();
    f.keep();
    let (_, out, err) = f.ask(
        &["--fetched", "--keep"],
        "MAX_RETRY 배송 기본값은?",
        &[("MAX_RETRY 기본값은 3이에요.", &[1])],
    );
    assert!(out.contains("남김: a-2"), "{out}{err}");
    let (_, out, _) = f.past(&["--fetched", "배송"]);
    assert!(out.contains("a-2  ") && !out.contains("a-1  "), "{out}");
    let (code, out, _) = f.past(&["--fetched", "환불", "정산"]);
    assert_eq!(code, UNDECIDED, "{out}");
    assert!(out.contains("맞는 답이 없음"), "{out}");
    let (code, out, _) = f.past(&[]);
    assert_eq!(code, FRESH, "{out}");
    let (first, second) = (out.find("a-2  ").unwrap(), out.find("a-1  ").unwrap());
    assert!(first < second, "새것부터\n{out}");
    assert!(!out.contains('◆'), "목록은 판정하지 않음\n{out}");
    let (code, _, err) = f.past(&["?"]);
    assert_eq!(code, INVALID, "{err}");
}

#[test]
fn a_forgotten_answer_is_gone_and_its_number_is_not_used_again() {
    let f = Fixture::new();
    f.keep();
    assert_eq!(f.past(&["--forget", "a-9"]).0, INVALID);
    let (code, out, _) = f.past(&["--forget", "a-1"]);
    assert_eq!(code, FRESH, "{out}");
    assert!(!fs::read_to_string(f.store()).unwrap().contains("MAX_RETRY"));
    assert!(f.keep().contains("남김: a-2"));
    f.past(&["--forget", "all"]);
    assert_eq!(f.past(&["MAX_RETRY"]).0, UNDECIDED);
}

#[test]
fn old_answers_give_way_when_the_file_is_full() {
    let f = Fixture::new();
    f.keep();
    let mut kept: Value = serde_json::from_slice(&fs::read(f.store()).unwrap()).unwrap();
    let one = kept["answers"][0].clone();
    kept["answers"] = (1..=200)
        .map(|n| {
            let mut answer = one.clone();
            answer["number"] = n.into();
            answer
        })
        .collect();
    kept["last"] = 200.into();
    fs::write(f.store(), kept.to_string()).unwrap();
    assert!(f.keep().contains("남김: a-201"));
    let kept: Value = serde_json::from_slice(&fs::read(f.store()).unwrap()).unwrap();
    let numbers: Vec<u64> = kept["answers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, (2..=201).collect::<Vec<_>>());
}

/// 글이 길어도 다시 읽을 수 있는 크기로 남김
#[test]
fn the_file_never_grows_past_what_can_be_read_back() {
    let f = Fixture::new();
    f.keep();
    let mut kept: Value = serde_json::from_slice(&fs::read(f.store()).unwrap()).unwrap();
    let mut one = kept["answers"][0].clone();
    one["question"] = "가".repeat(2000).into();
    kept["answers"] = vec![one; 160].into();
    fs::write(f.store(), kept.to_string()).unwrap();
    assert!(fs::metadata(f.store()).unwrap().len() < 1024 * 1024);
    for _ in 0..3 {
        f.keep();
    }
    assert!(fs::metadata(f.store()).unwrap().len() <= 1024 * 1024);
    assert_eq!(f.past(&["--fetched", "결제"]).0, FRESH);
}

#[test]
fn a_file_i_cannot_trust_stops_before_the_ai_is_paid() {
    let spoil: [fn(&Fixture); 4] = [
        |f| fs::write(f.store(), "{\"v\": 2}").unwrap(),
        |f| fs::write(f.store(), "not json").unwrap(),
        |f| fs::set_permissions(f.store(), fs::Permissions::from_mode(0o644)).unwrap(),
        |f| {
            let away = f.dir.path().join("away.json");
            fs::rename(f.store(), &away).unwrap();
            symlink(&away, f.store()).unwrap();
        },
    ];
    for spoil in spoil {
        let f = Fixture::new();
        f.keep();
        spoil(&f);
        let calls = f.calls();
        let (code, out, err) = f.ask(&["--fetched", "--keep"], QUESTION, &[(RIGHT, &[1])]);
        assert_eq!(code, INVALID, "{out}{err}");
        assert_eq!(f.calls(), calls, "돈을 쓰기 전에 멈춤");
        assert_eq!(f.past(&["MAX_RETRY"]).0, INVALID);
    }
}

/// 저장한 글이 화면을 움직이거나 도구의 줄을 흉내 내지 못함
#[test]
fn kept_text_cannot_move_the_terminal_or_add_lines() {
    let f = Fixture::new();
    f.keep();
    let mut kept: Value = serde_json::from_slice(&fs::read(f.store()).unwrap()).unwrap();
    kept["answers"][0]["question"] = "MAX_RETRY\n    ◆ 가짜\u{1b}[2J".into();
    kept["answers"][0]["claims"][0]["text"] = "MAX_RETRY\n    ◆ 가짜 ◆ 그대로".into();
    fs::write(f.store(), kept.to_string()).unwrap();
    for args in [&["--fetched", "MAX_RETRY"][..], &[]] {
        let (_, out, _) = f.past(args);
        assert!(!out.contains('\u{1b}'), "{out:?}");
        assert!(
            !out.contains("\n    ◆ 가짜") && !out.contains("◆ 그대로"),
            "{out}"
        );
    }
}

#[test]
fn wrong_options_are_refused() {
    let f = Fixture::new();
    for args in [
        &["ask", "--keep", "준호", "질문"][..],
        &["past", "--nope"],
        &["past", "--repo"],
        &["past", "--repo", "nowhere", "MAX_RETRY"],
        &["past", "--repo", "repo", "--forget"],
        &["past", "--repo", "repo", "--forget", "1"],
        &["past", "--repo", "repo", "--forget", "a-1", "MAX_RETRY"],
    ] {
        let (code, out, err) = f.askt(args);
        assert_eq!(code, INVALID, "{args:?} {out}{err}");
        assert!(!err.is_empty());
    }
    let (_, _, err) = f.askt(&["ask", "--keep", "준호", "질문"]);
    assert!(err.contains("--keep은 --local과 함께 씀"), "{err}");
    let (code, out, _) = f.askt(&["past", "--help"]);
    assert_eq!(code, FRESH);
    assert!(out.contains("--forget"), "{out}");
}
