//! 판정표 5: 반대 증거 찾기와 문장의 상태

mod support;

use askt_evidence::{
    Anchors, Caveat, CodeCheck, CodeRef, Repo, Search, Support, check_code, check_code_with,
    claim_status, names_in, related_to_claim,
};
use askt_proto::{EvidenceState, Status};
use std::collections::HashSet;
use support::Fixture;

const FILE: &str = "src/pay/retry.ts";
const CLAIM: &str = "결제 재시도는 3번이에요.";

fn setup() -> (Fixture, CodeRef) {
    let f = Fixture::new();
    f.write(FILE, "export const MAX_RETRY = 3;\n");
    f.write(
        "src/pay/charge.ts",
        "import { MAX_RETRY } from './retry';\nloop(MAX_RETRY);\n",
    );
    let commit = f.commit("처음");
    let r = CodeRef {
        commit,
        path: FILE.into(),
        lines: [1, 1],
        text: None,
    };
    (f, r)
}

fn judge(dir: &std::path::Path, r: &CodeRef, claim: &str) -> (CodeCheck, Search) {
    let repo = Repo::open(dir).unwrap();
    let head = support::git_in(dir, &["rev-parse", "HEAD"]);
    let target = repo.resolve_commit(&head).unwrap().unwrap();
    let check = check_code(&repo, &target, r).unwrap();
    let search = related_to_claim(&repo, &target, claim, &[(r, &check)]).unwrap();
    (check, search)
}

fn status(check: &CodeCheck, search: &Search, read: &[&str], fresh: bool) -> (Status, Vec<Caveat>) {
    let read: HashSet<String> = read.iter().map(|s| s.to_string()).collect();
    claim_status(&[Support::Code(check)], search, &read, fresh)
}

fn commits(s: &Search) -> Vec<&str> {
    s.related.iter().map(|r| r.commit.as_str()).collect()
}

#[test]
fn nothing_touched_since_is_confirmed() {
    let (f, r) = setup();
    f.write("README.md", "관계없는 글\n");
    f.commit("문서");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(search.complete);
    assert!(commits(&search).is_empty());
    assert_eq!(
        status(&check, &search, &[], true),
        (Status::Confirmed, vec![])
    );
}

#[test]
fn another_commit_can_change_the_meaning_of_an_untouched_line() {
    let (f, r) = setup();
    f.write(
        "src/pay/charge.ts",
        "import { MAX_RETRY } from './retry';\nloop(MAX_RETRY + 2);\n",
    );
    let c = f.commit("실제 횟수를 늘림");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same, "근거 줄은 그대로");
    assert_eq!(commits(&search), [c.as_str()]);
    assert_eq!(search.related[0].matched, ["MAX_RETRY"]);
    assert_eq!(
        status(&check, &search, &[], true),
        (Status::RecordOnly, vec![Caveat::Unread(1)])
    );
    assert_eq!(
        status(&check, &search, &[&c], true),
        (Status::Confirmed, vec![])
    );
}

#[test]
fn any_change_to_the_cited_file_is_related() {
    let (f, r) = setup();
    f.write(
        FILE,
        "export const MAX_RETRY = 3;\nexport const DISABLED = true;\n",
    );
    let c = f.commit("끔");
    let (_, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [c.as_str()]);
}

#[test]
fn names_in_the_claim_and_commit_messages_are_searched() {
    let (f, r) = setup();
    f.write("config.yml", "retryLimit: 9\n");
    let by_line = f.commit("설정 추가");
    f.write("notes", "x\n");
    let by_message = f.commit("이제 retryLimit 값을 씀");
    f.write("other", "retryLimitless = 1\n");
    f.commit("이름이 일부만 겹침");
    let (_, search) = judge(&f.path(), &r, "`retryLimit`은 쓰지 않음");
    let mut got = commits(&search);
    got.sort_unstable();
    let mut want = [by_line.as_str(), by_message.as_str()];
    want.sort_unstable();
    assert_eq!(got, want);
}

#[test]
fn a_change_that_was_later_undone_is_still_listed() {
    let (f, r) = setup();
    f.write("src/pay/charge.ts", "loop(MAX_RETRY * 2);\n");
    f.commit("두 배");
    f.git(&["revert", "--no-edit", "HEAD"]);
    let (_, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(search.related.len(), 2);
}

#[test]
fn attributes_cannot_hide_a_change() {
    for attribute in ["* -diff\n", "* binary\n"] {
        let (f, r) = setup();
        f.write(".gitattributes", attribute);
        f.commit("속성");
        f.write("src/pay/charge.ts", "loop(MAX_RETRY + 2);\n");
        let c = f.commit("늘림");
        let (_, search) = judge(&f.path(), &r, CLAIM);
        assert!(commits(&search).contains(&c.as_str()), "{attribute}");
    }
}

#[test]
fn changes_made_inside_a_merge_commit_are_found() {
    let (f, r) = setup();
    f.git(&["switch", "-q", "-c", "side"]);
    f.write("side.txt", "a\n");
    f.commit("옆 가지");
    f.git(&["switch", "-q", "main"]);
    f.write("main.txt", "b\n");
    f.commit("본 가지");
    f.git(&["merge", "-q", "--no-commit", "side"]);
    f.write("src/pay/charge.ts", "loop(MAX_RETRY + 2);\n");
    let merge = f.commit("합치면서 몰래 바꿈");
    let (_, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [merge.as_str()]);
}

#[test]
fn a_shallow_clone_cannot_confirm() {
    let (f, _) = setup();
    f.write("a", "1\n");
    f.commit("둘째");
    let url = format!("file://{}", f.path().display());
    support::git_in(
        f.dir.path(),
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let clone = f.dir.path().join("shallow");
    let head = support::git_in(&clone, &["rev-parse", "HEAD"]);
    let r = CodeRef {
        commit: head,
        path: FILE.into(),
        lines: [1, 1],
        text: None,
    };
    let (check, search) = judge(&clone, &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
    assert!(!search.complete);
    assert_eq!(
        status(&check, &search, &[], true),
        (Status::RecordOnly, vec![Caveat::SearchIncomplete])
    );
}

#[test]
fn without_the_evidence_commit_nothing_is_confirmed() {
    let (f, mut r) = setup();
    r.commit = "0123456789abcdef".into();
    r.text = Some("export const MAX_RETRY = 3;".into());
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
    assert!(!search.complete);
    assert_eq!(status(&check, &search, &[], true).0, Status::RecordOnly);
}

#[test]
fn a_stale_remote_cannot_confirm() {
    let (f, r) = setup();
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(
        status(&check, &search, &[], false),
        (Status::RecordOnly, vec![Caveat::StaleTarget])
    );
}

#[test]
fn changed_evidence_makes_the_claim_changed_and_made_up_evidence_unknown() {
    let (f, r) = setup();
    f.write(FILE, "export const MAX_RETRY = 5;\n");
    let c = f.commit("5번");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(status(&check, &search, &[&c], true).0, Status::Changed);

    let mut made_up = r.clone();
    made_up.path = "src/nothing.ts".into();
    let (check, search) = judge(&f.path(), &made_up, CLAIM);
    assert_eq!(status(&check, &search, &[&c], true).0, Status::Unknown);
}

#[test]
fn a_claim_takes_its_weakest_support_and_needs_one() {
    let (f, r) = setup();
    let (check, search) = judge(&f.path(), &r, CLAIM);
    let none = HashSet::new();
    assert_eq!(claim_status(&[], &search, &none, true).0, Status::Unknown);
    assert_eq!(
        claim_status(&[Support::Record], &search, &none, true).0,
        Status::RecordOnly
    );
    assert_eq!(
        claim_status(
            &[Support::Code(&check), Support::Record],
            &search,
            &none,
            true
        )
        .0,
        Status::RecordOnly
    );
}

#[test]
fn names_are_identifiers_and_paths() {
    let got = names_in("`MAX_RETRY`는 src/pay/retry.ts의 const config.maxRetry 값이고, 3번임.");
    for want in [
        "MAX_RETRY",
        "src/pay/retry.ts",
        "config.maxRetry",
        "maxRetry",
        "retry",
    ] {
        assert!(got.iter().any(|n| n == want), "{want} in {got:?}");
    }
    for no in ["const", "3", "ts", "src/pay/retry.ts의"] {
        assert!(!got.iter().any(|n| n == no), "{no} in {got:?}");
    }
}

#[test]
fn a_merge_that_takes_one_side_is_found() {
    let f = Fixture::new();
    f.write(FILE, "export const MAX_RETRY = 3;\n");
    f.write("src/pay/charge.ts", "loop(MAX_RETRY + 2);\n");
    f.commit("처음");
    f.git(&["switch", "-q", "-c", "side"]);
    f.write("side.txt", "a\n");
    f.commit("옆 가지");
    f.git(&["switch", "-q", "main"]);
    f.write("src/pay/charge.ts", "loop(MAX_RETRY);\n");
    let commit = f.commit("더하기를 뺌");
    f.git(&["merge", "-q", "--no-commit", "side"]);
    f.git(&["checkout", "-q", "side", "--", "src/pay/charge.ts"]);
    let merge = f.commit("합치며 옆 가지의 값을 고름");
    let r = CodeRef {
        commit,
        path: FILE.into(),
        lines: [1, 1],
        text: None,
    };
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(commits(&search).contains(&merge.as_str()), "{search:?}");
    assert_ne!(status(&check, &search, &[], true).0, Status::Confirmed);
}

#[test]
fn an_oversized_claim_or_too_many_names_cannot_confirm() {
    let (f, r) = setup();
    let many: String = (0..2000).map(|i| format!("name_{i} ")).collect();
    let long = "가".repeat(20_000);
    for claim in [many, long] {
        let (check, search) = judge(&f.path(), &r, &claim);
        assert!(!search.complete);
        assert_ne!(status(&check, &search, &[], true).0, Status::Confirmed);
    }
}

/// 기본 브랜치와 이어지지 않은 커밋. 줄은 같아도 대신 삼을 커밋이 없음
#[test]
fn a_commit_outside_the_default_branch_cannot_confirm() {
    let (f, _) = setup();
    f.git(&["switch", "-q", "--orphan", "feat"]);
    f.write(FILE, "export const MAX_RETRY = 3;\n");
    let on_branch = f.commit("가지의 커밋");
    f.git(&["switch", "-q", "main"]);
    let r = CodeRef {
        commit: on_branch,
        path: FILE.into(),
        lines: [1, 1],
        text: None,
    };
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
    assert!(check.anchor.is_none());
    assert!(!search.complete);
    let read: Vec<&str> = commits(&search);
    let (got, caveats) = status(&check, &search, &read, true);
    assert_eq!(got, Status::RecordOnly);
    assert!(caveats.contains(&Caveat::NotOnTarget), "{caveats:?}");

    // 탐색이 다 됐다고 해도 판정만으로 확인됨이 되지 않음
    let complete = Search {
        related: Vec::new(),
        complete: true,
    };
    assert_eq!(status(&check, &complete, &[], true).0, Status::RecordOnly);
}

#[test]
fn a_very_deep_path_is_not_searched_to_the_end() {
    // 폴더가 100겹인 경로
    let deep = format!("{}end.ts", "d/".repeat(100));
    let (f, r) = setup();
    f.write(&deep, "x\n");
    f.commit("깊은 것");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(!search.complete);
    let read: Vec<&str> = commits(&search);
    assert_ne!(status(&check, &search, &read, true).0, Status::Confirmed);
}

/// 근거 뒤에 `path`를 `after`로 바꿨을 때의 판정. 관련 커밋은 읽지 않음
fn changed_elsewhere(
    files: &[(&str, &str)],
    cited: (&str, u32),
    path: &str,
    after: &str,
) -> (Status, Search) {
    let f = Fixture::new();
    for (p, c) in files {
        f.write(p, c);
    }
    let r = CodeRef {
        commit: f.commit("처음"),
        path: cited.0.into(),
        lines: [cited.1, cited.1],
        text: None,
    };
    f.write(path, after);
    f.commit("바꿈");
    let (check, search) = judge(&f.path(), &r, "재시도는 3번이에요.");
    assert_eq!(check.state, EvidenceState::Same, "근거 줄은 그대로");
    (status(&check, &search, &[], true).0, search)
}

#[test]
fn nothing_to_search_for_cannot_confirm() {
    // 주석의 한글 낱말은 찾을 이름이 있다는 뜻이 아님
    for line in ["  return 3;\n", "  return 3; // 재시도 횟수\n"] {
        let cited = format!("export function n() {{\n{line}}}\n");
        let (got, search) = changed_elsewhere(
            &[("src/a.ts", &cited), ("src/use.ts", "run(n());\n")],
            ("src/a.ts", 2),
            "src/use.ts",
            "run(n() + 5);\n",
        );
        assert!(!search.complete, "{line}");
        assert_ne!(got, Status::Confirmed, "{line}");
    }
}

#[test]
fn a_line_without_a_name_cannot_confirm_even_if_the_claim_has_one() {
    let (f, mut r) = setup();
    // 감싼 함수의 이름은 찾을 수 있음. 근거 줄에 이름이 없는 것만으로 낮아야 함
    f.write("src/n.ts", "function retryCount() {\n  return 3;\n}\n");
    r.commit = f.commit("함수");
    r.path = "src/n.ts".into();
    r.lines = [2, 2];
    let (_, search) = judge(&f.path(), &r, "`MAX_RETRY`는 3");
    assert!(!search.complete);
}

#[test]
fn a_name_that_is_not_ascii_is_searched_or_the_search_is_incomplete() {
    for line in ["횟수 = 최대횟수\n", "limit = 최대횟수\n"] {
        let (got, search) = changed_elsewhere(
            &[("a.py", line), ("b.py", "최대횟수 = 3\n")],
            ("a.py", 1),
            "b.py",
            "최대횟수 = 9\n",
        );
        assert_eq!(search.related.len(), 1, "{line}");
        assert_ne!(got, Status::Confirmed, "{line}");
    }
}

#[test]
fn a_korean_name_in_the_claim_is_searched_without_its_particle() {
    let (f, r) = setup();
    f.write("b.py", "최대횟수 = 9\n");
    let c = f.commit("설정");
    let (_, search) = judge(&f.path(), &r, "최대횟수는 3이에요. MAX_RETRY는 그대로");
    assert_eq!(commits(&search), [c.as_str()]);
}

#[test]
fn a_dollar_sign_does_not_hide_the_definition() {
    for (line, def, after) in [
        (
            "retry \"$MAX_RETRY\" deploy\n",
            "MAX_RETRY=3\n",
            "MAX_RETRY=9\n",
        ),
        (
            "$n = $this->maxRetry;\n",
            "public $maxRetry = 3;\n",
            "public $maxRetry = 9;\n",
        ),
        ("retry(LIMIT)\n", "$LIMIT = 3\n", "$LIMIT = 9\n"),
    ] {
        let (got, search) =
            changed_elsewhere(&[("use", line), ("def", def)], ("use", 1), "def", after);
        assert_eq!(search.related.len(), 1, "{line}");
        assert_eq!(got, Status::RecordOnly, "{line}");
    }
}

/// 이음 글자 없는 긴 낱말은 어떤 이름과도 같을 수 없음
#[test]
fn a_long_plain_word_in_history_does_not_end_the_search() {
    let (f, r) = setup();
    f.write("bundle.min.js", &format!("{}\n", "w".repeat(10_000)));
    f.write("ko.txt", &format!("{}\n", "가".repeat(3_000)));
    let c = f.commit("묶음");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(search.complete);
    assert_eq!(
        status(&check, &search, &[&c], true),
        (Status::Confirmed, vec![])
    );
}

#[test]
fn a_name_inside_a_long_joined_word_is_still_found() {
    let (f, r) = setup();
    f.write("big.txt", &format!("{}MAX_RETRY\n", "a.".repeat(5_000)));
    let c = f.commit("긴 줄");
    let (_, search) = judge(&f.path(), &r, CLAIM);
    assert!(search.complete);
    assert_eq!(commits(&search), [c.as_str()]);
}

#[test]
fn a_dotted_name_is_matched_as_a_whole() {
    let (f, r) = setup();
    f.write("x.ts", "load(app.config.maxRetry);\n");
    f.commit("읽음");
    let (_, search) = judge(&f.path(), &r, "`config.maxRetry`를 씀");
    assert!(
        search.related[0]
            .matched
            .iter()
            .any(|m| m == "config.maxRetry"),
        "{search:?}"
    );
}

/// 작업 폴더의 `.gitattributes`와 달리 `info/attributes`는 여기서도 읽힘
#[test]
fn repository_attributes_cannot_turn_a_change_into_binary() {
    let (f, r) = setup();
    std::fs::create_dir_all(f.path().join(".git/info")).unwrap();
    std::fs::write(f.path().join(".git/info/attributes"), "* -diff\n").unwrap();
    f.write("src/pay/charge.ts", "loop(MAX_RETRY + 2);\n");
    let c = f.commit("늘림");
    let (_, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [c.as_str()]);
}

#[test]
fn a_submodule_update_is_related() {
    let (f, mut r) = setup();
    let lib = Fixture::new();
    lib.write("l.ts", "export const BASE = 3;\n");
    lib.commit("lib");
    let url = lib.path().display().to_string();
    f.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &url,
        "vendor/lib",
    ]);
    r.commit = f.commit("서브모듈");
    lib.write("l.ts", "export const BASE = 9;\n");
    let next = lib.commit("9");
    support::git_in(
        &f.path().join("vendor/lib"),
        &["-c", "protocol.file.allow=always", "fetch", "-q"],
    );
    support::git_in(&f.path().join("vendor/lib"), &["checkout", "-q", &next]);
    let c = f.commit("올림");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [c.as_str()]);
    assert_eq!(search.related[0].matched, ["vendor/lib"]);
    assert_eq!(status(&check, &search, &[], true).0, Status::RecordOnly);
}

/// 찾는 이름은 4KiB보다 짧음. 그보다 긴 이름은 찾았다고 말하지 않음
#[test]
fn a_name_of_four_kilobytes_or_more_cannot_confirm() {
    let (f, r) = setup();
    let (_, search) = judge(&f.path(), &r, &"n".repeat(4096));
    assert!(!search.complete);
    let (_, search) = judge(&f.path(), &r, &"n".repeat(4095));
    assert!(search.complete);
}

/// `line`의 `$` 뒤 이름을 다른 파일에서 3에서 9로 바꿈
fn changes_the_variable(line: &str, name: &str) {
    let (got, search) = changed_elsewhere(
        &[("use", line), ("def", &format!("{name}=3\n"))],
        ("use", 1),
        "def",
        &format!("{name}=9\n"),
    );
    assert_eq!(search.related.len(), 1, "{line}");
    assert_eq!(got, Status::RecordOnly, "{line}");
}

#[test]
fn a_variable_after_a_letter_is_searched() {
    changes_the_variable("docker push \"app:v$VERSION\"\n", "VERSION");
}

#[test]
fn two_variables_in_a_row_are_searched() {
    changes_the_variable("retry \"$PREFIX$RETRY\"\n", "RETRY");
}

#[test]
fn a_variable_after_another_and_an_underscore_is_searched() {
    changes_the_variable("retry \"$HOSTNAME_$RETRY\"\n", "RETRY");
}

/// 근거가 정의이고 바뀐 쪽이 `v$VERSION`처럼 쓰는 줄
#[test]
fn a_use_with_a_dollar_sign_in_the_middle_is_found() {
    let (got, search) = changed_elsewhere(
        &[("def", "VERSION=3\n"), ("use", "echo start\n")],
        ("def", 1),
        "use",
        "docker push \"app:v$VERSION\"\n",
    );
    assert_eq!(search.related.len(), 1);
    assert_eq!(got, Status::RecordOnly);
}

/// 근거(`limit = 3`) 뒤에 `path`를 `after`로 바꿨을 때 `claim`의 탐색
fn after_change(claim: &str, path: &str, after: &str) -> Search {
    let f = Fixture::new();
    f.write("a.py", "max_limit = 3\n");
    f.write(path, "\n");
    let r = CodeRef {
        commit: f.commit("처음"),
        path: "a.py".into(),
        lines: [1, 1],
        text: None,
    };
    f.write(path, after);
    f.commit("바꿈");
    judge(&f.path(), &r, claim).1
}

#[test]
fn a_korean_word_of_the_claim_in_prose_is_not_related() {
    let claim = "재시도 값은 설정에서 정해요.";
    for (path, after) in [
        ("doc.md", "이 설정의 값은 아래에서 정함\n"),
        ("b.py", "# 설정 값은 여기서 읽음\n"),
        ("c.ts", "// 설정 파일이 없음\n"),
    ] {
        let got = after_change(claim, path, after);
        assert!(got.complete && got.related.is_empty(), "{after} {got:?}");
    }
}

/// 백틱 없이 문장에만 적은 한글 식별자도 코드에 홀로 선 곳은 찾음
#[test]
fn a_korean_identifier_only_in_the_claim_is_still_found() {
    let claim = "최대횟수는 3이에요.";
    for after in [
        "최대횟수 = 9\n",
        "return 최대횟수\n",
        "run(최대횟수)\n",
        "x = config.최대횟수 + 1\n",
        "{\"최대횟수\": 9}\n",
        "echo \"$최대횟수\"\n",
        "최대횟수: 9\n",
        "def 최대횟수():\n",
    ] {
        let got = after_change(claim, "b.py", after);
        assert_eq!(got.related.len(), 1, "{after}");
    }
}

/// 백틱 안에 적었거나 근거 줄에도 있는 한글 낱말은 글월 속에서도 찾음
#[test]
fn a_quoted_or_cited_korean_word_is_searched_in_prose_too() {
    let got = after_change("`설정`에서 정해요.", "doc.md", "이 설정 파일을 바꿈\n");
    assert_eq!(got.related.len(), 1);

    let (_, got) = changed_elsewhere(
        &[("a.py", "limit = load('설정')\n"), ("doc.md", "\n")],
        ("a.py", 1),
        "doc.md",
        "이 설정 파일을 바꿈\n",
    );
    assert_eq!(got.related.len(), 1);
}

/// 근거 줄에는 흔한 이름뿐이고 감싼 함수를 부르는 곳만 바뀜
#[test]
fn a_change_to_the_callers_of_the_enclosing_function_is_related() {
    for (file, source, line, caller) in [
        (
            "a.rs",
            "pub fn retry_delay() -> Duration {\n    Duration::from_secs(3)\n}\n",
            2,
            "sleep(retry_delay());\n",
        ),
        (
            "a.rs",
            "impl Backoff {\n    pub fn new() -> Duration {\n        Duration::from_secs(3)\n    }\n}\n",
            3,
            "sleep(Backoff::new());\n",
        ),
        (
            "a.go",
            "func (c *Client) retryDelay() time.Duration {\n\tif c.fast {\n\t\treturn 3 * time.Second\n\t}\n\treturn 0\n}\n",
            3,
            "time.Sleep(c.retryDelay())\n",
        ),
        (
            "a.py",
            "def retry_delay(\n    attempt,\n):\n    return timedelta(seconds=3)\n",
            4,
            "sleep(retry_delay(1))\n",
        ),
        (
            "a.ts",
            "export const retryDelay = () => {\n  return Duration.ofSeconds(3);\n};\n",
            2,
            "sleep(retryDelay());\n",
        ),
    ] {
        let doubled = caller
            .replace(");", ") * 2);")
            .replace("1))\n", "1) * 2)\n");
        let doubled = if doubled == caller {
            format!("for _ in range(2):\n    {caller}")
        } else {
            doubled
        };
        let (got, search) = changed_elsewhere(
            &[(file, source), ("use", caller)],
            (file, line),
            "use",
            &doubled,
        );
        assert_eq!(search.related.len(), 1, "{source}");
        assert_eq!(got, Status::RecordOnly, "{source}");
    }
}

#[test]
fn an_enclosing_function_without_a_searchable_name_cannot_confirm() {
    let (got, search) = changed_elsewhere(
        &[
            ("a.py", "def ok():\n    return timedelta(seconds=3)\n"),
            ("use", "wait(1)\n"),
        ],
        ("a.py", 2),
        "use",
        "wait(2)\n",
    );
    assert!(!search.complete);
    assert_ne!(got, Status::Confirmed);
}

/// 감싼 함수 이름에 한글과 ASCII가 섞여도 부르는 곳을 찾음
#[test]
fn a_mixed_script_function_name_is_searched_by_its_words() {
    let (got, search) = changed_elsewhere(
        &[
            (
                "a.py",
                "def 대기delay():\n    return timedelta(seconds=3)\n",
            ),
            ("use", "sleep(대기delay())\n"),
        ],
        ("a.py", 2),
        "use",
        "sleep(대기delay() * 2)\n",
    );
    assert_eq!(search.related.len(), 1, "{search:?}");
    assert_eq!(got, Status::RecordOnly);
}

/// 감싼 함수 하나라도 이름으로 찾을 수 없으면 바깥 이름을 찾아도 다 살핀 것이 아님
#[test]
fn one_unsearchable_enclosing_function_is_enough_to_stay_unfinished() {
    for (source, line) in [
        (
            "def retry_all():\n    def ok():\n        return timedelta(seconds=3)\n    return ok\n",
            3,
        ),
        (
            "class Client:\n    def ok(self):\n        return timedelta(seconds=3)\n",
            3,
        ),
    ] {
        let (got, search) = changed_elsewhere(
            &[("a.py", source), ("use", "wait(1)\n")],
            ("a.py", line),
            "use",
            "wait(2)\n",
        );
        assert!(!search.complete, "{source} {search:?}");
        assert_ne!(got, Status::Confirmed, "{source}");
    }
}

/// 8배 큰 입력이 작은 입력의 16배 안에 끝나는지 봄. 비례하면 8배, 제곱이면 64배.
/// 바쁜 컴퓨터에서 흔들리지 않게 번갈아 재 가장 짧은 값으로 판단함
fn stays_in_proportion(
    what: &str,
    mut small: impl FnMut() -> std::time::Duration,
    mut large: impl FnMut() -> std::time::Duration,
) {
    let (mut fast, mut slow) = (std::time::Duration::MAX, std::time::Duration::MAX);
    let started = std::time::Instant::now();
    for round in 1..=10 {
        fast = fast.min(small());
        slow = slow.min(large());
        if round >= 3 && slow < fast * 16 {
            println!("{what}: {fast:?}에서 {slow:?}");
            return;
        }
        if round >= 3 && started.elapsed() > std::time::Duration::from_secs(30) {
            break;
        }
    }
    panic!("{what}: 크기를 8배로 했을 때 {fast:?}에서 {slow:?}로 늘어남");
}

/// 감싼 줄을 살피는 일이 감싼 줄의 길이의 제곱이 되지 않고, 너무 깊으면 다 못 한 것으로 봄.
/// 살피는 겹 수는 상한이 있어 줄의 길이를 8배로 늘림
#[test]
fn the_worst_shape_around_a_cited_line_ends_soon() {
    let sized = |names: usize| {
        let head = format!("impl<{}", "a,".repeat(names));
        let mut source = String::new();
        for depth in 0..900 {
            source.push_str(&format!("{}{head}\n", " ".repeat(depth)));
        }
        source.push_str(&format!("{}retry(LIMIT);\n", " ".repeat(900)));
        let f = Fixture::new();
        f.write("a.rs", &source);
        let r = cite(&f.commit("처음"), "a.rs", 901);
        (f, r)
    };
    let time = |(f, r): &(Fixture, CodeRef)| {
        let started = std::time::Instant::now();
        let (check, search) = judge(&f.path(), r, CLAIM);
        let took = started.elapsed();
        assert_eq!(check.state, EvidenceState::Same);
        assert!(!search.complete);
        took
    };
    let (small, large) = (sized(250), sized(2000));
    stays_in_proportion("감싼 900겹", || time(&small), || time(&large));
}

/// 코드에서는 조사나 다른 낱말이 붙은 꼴도 관련 변경
#[test]
fn a_korean_word_attached_to_others_in_code_is_related() {
    for claim in ["최대횟수는 3이에요.", "`최대횟수`는 3이에요."] {
        for (path, after) in [
            ("b.py", "최대횟수계산 = 9\n"),
            ("b.py", "새최대횟수 = 9\n"),
            ("b.py", "print(\"최대횟수를 올림\")\n"),
            ("b.py", "이름 최대횟수 값\n"),
            ("c.ts", "throw new Error('최대횟수 넘음');\n"),
            ("b.ts", "const x = 1; // 최대횟수를 올림\n"),
            ("최대횟수설정.py", "x = 1\n"),
        ] {
            let got = after_change(claim, path, after);
            assert_eq!(got.related.len(), 1, "{claim} {path} {after}");
        }
    }
}

/// 문서와 주석의 글월에서는 붙은 꼴을 넘김
#[test]
fn a_korean_word_attached_to_others_in_prose_is_passed_over() {
    for (path, after) in [
        ("doc.md", "최대횟수를 올림\n"),
        ("b.py", "# 최대횟수를 올림\n"),
        ("b.ts", "// 최대횟수를 올림\n"),
        ("b.ts", " * 최대횟수를 올림\n"),
        ("b.sql", "-- 최대횟수를 올림\n"),
    ] {
        let got = after_change("최대횟수는 3이에요.", path, after);
        assert!(
            got.complete && got.related.is_empty(),
            "{path} {after} {got:?}"
        );
    }
}

/// 아주 긴 한글 낱말과 많은 이름이 만나도 입력 크기에 비례해 끝남.
///
/// 낱말 길이와 이름 수를 함께 8배로 늘림. 비례하면 8배, 둘을 곱한 만큼 걸리면 64배.
/// 바쁜 컴퓨터에서 흔들리지 않게 작은 것과 큰 것을 번갈아 재 가장 짧은 값으로 판단함
#[test]
fn a_very_long_korean_word_and_many_names_end_soon() {
    // 조사로 끝나지 않는 두 글자 이름들과, 그 첫 글자만 이어진 긴 낱말
    let sized = |scale: u32| {
        let names: Vec<String> = (0..112 * scale)
            .map(|i| {
                let second = char::from_u32('똠' as u32 + i).unwrap();
                format!("갂{second}")
            })
            .collect();
        let long = "갂".repeat(125_000 * scale as usize);
        let line = format!("{long}{}\n", names.last().unwrap());
        let f = Fixture::new();
        f.write("a.py", "max_limit = 3\n");
        f.write("b.py", "\n");
        let r = cite(&f.commit("처음"), "a.py", 1);
        f.write("b.py", &line);
        f.commit("바꿈");
        (f, r, names.join(" "))
    };
    let time = |(f, r, claim): &(Fixture, CodeRef, String)| {
        let started = std::time::Instant::now();
        let (_, got) = judge(&f.path(), r, claim);
        let took = started.elapsed();
        assert_eq!(got.related.len(), 1, "{got:?}");
        assert!(got.complete, "{got:?}");
        took
    };
    let (small, large) = (sized(1), sized(8));
    stays_in_proportion("긴 낱말과 이름", || time(&small), || time(&large));
}

/// 같은 이름이 아주 많은 긴 줄도 줄 길이에 비례해 끝남
#[test]
fn a_very_long_line_of_one_name_repeated_ends_soon() {
    for unit in ["name,", "x name; "] {
        let time = |repeats: usize| {
            let line = unit.repeat(repeats);
            let started = std::time::Instant::now();
            let (got, search) = changed_elsewhere(
                &[("a.py", "send_payload(name)\n"), ("b.py", "\n")],
                ("a.py", 1),
                "b.py",
                &format!("{line}\n"),
            );
            let took = started.elapsed();
            assert_eq!(search.related.len(), 1, "{unit}");
            assert_eq!(got, Status::RecordOnly, "{unit}");
            took
        };
        stays_in_proportion(
            &format!("같은 이름이 많은 긴 줄 {unit:?}"),
            || time(2_500),
            || time(20_000),
        );
    }
}

/// 가지에서 `files`를 커밋하고, `review`로 고친 뒤 main에 squash함.
/// 돌려주는 것은 가지의 첫 커밋(세션이 읽은 것)과 squash 커밋
fn squashed(f: &Fixture, files: &[(&str, &str)], review: &[(&str, &str)]) -> (String, String) {
    f.git(&["switch", "-q", "-c", "feat"]);
    for (p, c) in files {
        f.write(p, c);
    }
    let read = f.commit("가지의 커밋");
    for (p, c) in review {
        f.write(p, c);
    }
    f.commit("리뷰 반영");
    f.git(&["switch", "-q", "main"]);
    f.git(&["merge", "-q", "--squash", "feat"]);
    (read, f.commit("squash"))
}

fn cite(commit: &str, path: &str, line: u32) -> CodeRef {
    CodeRef {
        commit: commit.into(),
        path: path.into(),
        lines: [line, line],
        text: None,
    }
}

fn base_repo() -> Fixture {
    let f = Fixture::new();
    f.write("README", "x\n");
    f.commit("처음");
    f
}

/// 리뷰에서 고친 값은 근거 커밋과의 차이를 읽어야 함
#[test]
fn a_value_fixed_in_review_is_not_confirmed_until_the_difference_is_read() {
    for (cited, before, after) in [
        ("limit = BASE * 2\n", "BASE = 3\n", "BASE = 9\n"),
        ("send_payload(status)\n", "status = 3\n", "status = 9\n"),
    ] {
        // 정의가 같은 파일에 있을 때와 다른 파일에 있을 때
        for same_file in [true, false] {
            let f = base_repo();
            type Files = Vec<(&'static str, String)>;
            let (first, fixed): (Files, Files) = if same_file {
                (
                    vec![("a.py", format!("{cited}{before}"))],
                    vec![("a.py", format!("{cited}{after}"))],
                )
            } else {
                (
                    vec![("a.py", cited.into()), ("b.py", before.into())],
                    vec![("b.py", after.into())],
                )
            };
            fn borrow<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
                v.iter().map(|(p, c)| (*p, c.as_str())).collect()
            }
            let (read, merged) = squashed(&f, &borrow(&first), &borrow(&fixed));
            let r = cite(&read, "a.py", 1);
            let (check, search) = judge(&f.path(), &r, CLAIM);
            let difference = format!("{read}..{merged}");
            assert_eq!(
                commits(&search),
                [difference.as_str()],
                "{cited}{same_file}"
            );
            assert!(search.complete);
            assert_eq!(
                status(&check, &search, &[], true),
                (Status::RecordOnly, vec![Caveat::Unread(1)])
            );
            // squash 커밋을 읽은 것은 차이를 읽은 것이 아님
            assert_eq!(
                status(&check, &search, &[&merged, &read], true).0,
                Status::RecordOnly
            );
            assert_eq!(
                status(&check, &search, &[&difference], true),
                (Status::Confirmed, vec![])
            );
        }
    }
}

#[test]
fn a_squash_without_a_change_is_confirmed_and_later_commits_are_still_searched() {
    let f = base_repo();
    let (read, _) = squashed(&f, &[("a.py", "max_limit = 3\n")], &[]);
    let r = cite(&read, "a.py", 1);
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(search.complete && search.related.is_empty(), "{search:?}");
    assert_eq!(status(&check, &search, &[], true).0, Status::Confirmed);

    f.write("b.py", "run(max_limit + 1)\n");
    let later = f.commit("늘림");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [later.as_str()]);
    assert_eq!(status(&check, &search, &[], true).0, Status::RecordOnly);
}

/// 넣은 커밋 뒤에 파일 이름이 바뀌어도 찾음
#[test]
fn the_commit_that_put_the_line_is_found_through_a_rename() {
    let f = base_repo();
    let (read, merged) = squashed(&f, &[("a.py", "max_limit = 3\n")], &[]);
    f.git(&["mv", "a.py", "c.py"]);
    f.commit("이름 바꿈");
    let (check, _) = judge(&f.path(), &cite(&read, "a.py", 1), CLAIM);
    assert_eq!(check.anchor.expect("anchor").merged, merged);
}

#[test]
fn a_line_that_cannot_be_told_apart_stays_low() {
    // 지금 두 곳
    let f = base_repo();
    let (read, _) = squashed(&f, &[("a.py", "max_limit = 3\n")], &[]);
    f.write("a.py", "max_limit = 3\nother = 1\nmax_limit = 3\n");
    f.commit("한 번 더");
    // 먼저 것을 지워 한 곳이 됐지만 남은 것이 어느 것인지 알 수 없음
    let after_removal = |f: &Fixture| {
        f.write("a.py", "other = 1\nmax_limit = 3\n");
        f.commit("앞의 것을 지움");
    };
    for step in [false, true] {
        if step {
            after_removal(&f);
        }
        let (check, search) = judge(&f.path(), &cite(&read, "a.py", 1), CLAIM);
        assert!(check.anchor.is_none(), "{step}");
        assert_ne!(status(&check, &search, &[], true).0, Status::Confirmed);
    }
}

/// 근거 줄이 가지를 따기 전부터 있으면 갈라진 자리를 기준으로, 가지의 변경은 차이로 봄
#[test]
fn an_old_line_read_on_an_unmerged_branch_is_compared_from_the_fork() {
    let f = base_repo();
    f.write("a.py", "limit = BASE * 2\n");
    f.write("b.py", "BASE = 3\n");
    let fork = f.commit("원래 있던 줄");
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("b.py", "BASE = 9\n");
    let read = f.commit("가지에서만 9");
    f.git(&["switch", "-q", "main"]);
    let (check, search) = judge(&f.path(), &cite(&read, "a.py", 1), CLAIM);
    assert_eq!(check.anchor.as_ref().expect("anchor").merged, fork);
    assert_eq!(commits(&search), [format!("{read}..{fork}")]);
    assert_eq!(status(&check, &search, &[], true).0, Status::RecordOnly);
}

/// 근거 줄에 다른 이름이 함께 있어도 흔한 이름은 어디에서 바뀌든 걸림.
/// 정의처럼 생긴 줄만 고르면 여기의 모양들이 읽지 않고 「확인됨」이 됨
#[test]
fn a_common_name_beside_a_specific_one_is_matched_wherever_it_changes() {
    for (name, before) in [
        ("status", "options.set(\"status\", 3);"),
        ("status", "return status + 3"),
        ("status", "print(x.status, 3)"),
        ("size", "  fun size() = 3"),
        ("size", "  int size() { return 3; }"),
        ("size", "  get size() { return 3 }"),
        ("status", "  status TEXT DEFAULT 3"),
        ("status", "INSERT INTO t (id, status) VALUES (1, 3);"),
        ("status", "reply({ status, code3 });"),
        ("size", "parser.add_argument(\"--size\", default=3)"),
        ("size", "    Cfg::builder().size(3).finish()"),
        ("size", "app --size 3"),
        ("url", "app.set(\"url\", \"http://a3\");"),
        ("count", "  count++;  // 3"),
    ] {
        let cited = format!("send_payload({name})\n");
        let (got, search) = changed_elsewhere(
            &[("a.py", &cited), ("b.txt", &format!("{before}\n"))],
            ("a.py", 1),
            "b.txt",
            &format!("{}\n", before.replace('3', "9").replace("++", "--")),
        );
        assert_eq!(search.related.len(), 1, "{before}");
        assert_eq!(got, Status::RecordOnly, "{before}");
    }
}

/// 흔한 이름뿐인 줄은 쓰는 곳도 걸림
#[test]
fn a_line_of_only_common_names_is_searched_widely() {
    let (_, search) = changed_elsewhere(
        &[("a.py", "log(status)\n"), ("b.py", "\n")],
        ("a.py", 1),
        "b.py",
        "return status\n",
    );
    assert_eq!(search.related.len(), 1);
}

/// 대신 삼을 커밋을 찾는 시간을 다 쓰면 그 근거만 낮추고, 다른 근거는 그대로 판정함
#[test]
fn running_out_of_time_for_the_anchor_lowers_only_that_evidence() {
    let f = base_repo();
    let (read, squash) = squashed(&f, &[("a.py", "max_limit = 3\n")], &[]);
    let repo = Repo::open(&f.path()).unwrap();
    let head = support::git_in(&f.path(), &["rev-parse", "HEAD"]);
    let target = repo.resolve_commit(&head).unwrap().unwrap();
    let mut anchors = Anchors::new(std::time::Duration::ZERO);

    let off = check_code_with(&repo, &target, &cite(&read, "a.py", 1), &mut anchors).unwrap();
    assert_eq!(off.state, EvidenceState::Same);
    assert!(off.anchor.is_none() && off.reason.is_none(), "{off:?}");

    let on = cite(&squash, "a.py", 1);
    let check = check_code_with(&repo, &target, &on, &mut anchors).unwrap();
    let search = related_to_claim(&repo, &target, CLAIM, &[(&on, &check)]).unwrap();
    assert_eq!(status(&check, &search, &[], true).0, Status::Confirmed);
}

// 아래는 규칙 하나를 빼면 「확인됨」이 되거나 맞는 근거를 잃는 입력. 시험마다 그 규칙만 결과를 가름

/// 관련 변경을 모두 읽은 뒤의 상태
fn status_after_reading(check: &CodeCheck, search: &Search) -> Status {
    status(check, search, &commits(search), true).0
}

#[test]
fn a_line_that_is_now_in_two_places_is_only_a_record() {
    let f = Fixture::new();
    f.write("a.ts", "goHome(LIMIT);\n");
    let r = cite(&f.commit("처음"), "a.ts", 1);
    f.write("a.ts", "x();\ngoHome(LIMIT);\ny();\ngoHome(LIMIT);\n");
    f.commit("한 번 더");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Ambiguous);
    assert!(search.complete, "{search:?}");
    assert_eq!(status_after_reading(&check, &search), Status::RecordOnly);
}

#[test]
fn a_removed_line_is_a_related_change() {
    let (got, search) = changed_elsewhere(
        &[
            ("a.ts", "goHome(LIMIT);\n"),
            ("b.ts", "a();\nset({LIMIT});\nb();\n"),
        ],
        ("a.ts", 1),
        "b.ts",
        "a();\nb();\n",
    );
    assert_eq!(search.related.len(), 1, "{search:?}");
    assert_eq!(got, Status::RecordOnly);
}

/// 근거 줄의 이름을 뽑지 못할 만큼 길면, 다른 곳의 상수가 바뀌어도 알 수 없음
#[test]
fn cited_lines_too_long_to_search_cannot_confirm() {
    let f = Fixture::new();
    let long: String = (0..100)
        .map(|i| format!("goHome{i}(LIMIT{i}); // {}\n", "x".repeat(400)))
        .collect();
    f.write("a.ts", &long);
    f.write("b.ts", "const LIMIT7 = 3;\n");
    let r = CodeRef {
        lines: [1, 100],
        ..cite(&f.commit("처음"), "a.ts", 1)
    };
    f.write("b.ts", "const LIMIT7 = 9;\n");
    f.commit("바꿈");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
    assert!(!search.complete, "{search:?}");
    assert_eq!(status_after_reading(&check, &search), Status::RecordOnly);
}

/// 파일을 옮긴 뒤 새 경로의 파일만 바뀌고, 바뀐 줄에 찾는 이름이 없는 경우
#[test]
fn a_change_at_the_new_path_of_a_moved_file_is_related() {
    let pads = "pad1();\npad2();\npad3();\npad4();\n";
    let f = Fixture::new();
    f.write("src/a.ts", &format!("goHome(LIMIT);\n{pads}pad5();\n"));
    let r = cite(&f.commit("처음"), "src/a.ts", 1);
    f.git(&["mv", "src/a.ts", "src/b.ts"]);
    let moved = f.commit("옮김");
    f.write(
        "src/b.ts",
        &format!("goHome(LIMIT);\n{pads}return override(9);\n"),
    );
    let changed = f.commit("바꿈");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(commits(&search).contains(&changed.as_str()), "{search:?}");
    // 옮긴 커밋만 읽은 것으로는 모자람
    assert_eq!(
        status(&check, &search, &[&moved], true).0,
        Status::RecordOnly
    );
}

/// 문장의 글에만 있는 낱말이 문서에 홀로 서 있음
#[test]
fn a_korean_word_of_the_claim_that_stands_alone_in_prose_is_related() {
    let got = after_change("재시도는 3번이에요.", "b.md", "재시도: 9\n");
    assert_eq!(got.related.len(), 1, "{got:?}");
}

/// 내용은 그대로 두고 이름만 바꾼 파일도 지운 줄과 더한 줄로 봄
#[test]
fn a_file_that_was_only_renamed_is_searched_by_its_lines() {
    let constant = format!("const LIMIT = 3;\n{}", "pad();\n".repeat(20));
    let f = Fixture::new();
    f.write("a.ts", "goHome(LIMIT);\n");
    f.write("old.ts", &constant);
    let r = cite(&f.commit("처음"), "a.ts", 1);
    f.git(&["mv", "old.ts", "new.ts"]);
    let renamed = f.commit("이름만 바꿈");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(commits(&search), [renamed.as_str()]);
    assert_eq!(status(&check, &search, &[], true).0, Status::RecordOnly);
}

/// `/* … */` 뒤에 코드가 이어진 줄은 주석 줄이 아니라, 붙은 한글 이름도 찾음
#[test]
fn a_korean_name_after_a_closed_comment_is_searched_as_code() {
    let (_, search) = changed_elsewhere(
        &[
            ("a.ts", "goHome(최대횟수, LIMIT);\n"),
            ("b.ts", "/* 설정 */ const v = {최대횟수값: 3};\n"),
        ],
        ("a.ts", 1),
        "b.ts",
        "/* 설정 */ const v = {최대횟수값: 9};\n",
    );
    assert_eq!(search.related.len(), 1, "{search:?}");
}

/// 근거 줄을 감싼 키의 이름이 너무 짧아 찾을 수 없으면, 그 키에 값을 더해도 알 수 없음
#[test]
fn an_enclosing_key_without_a_searchable_name_cannot_confirm() {
    let f = Fixture::new();
    f.write("a.yml", "ab:\n  - goHome\n");
    let r = cite(&f.commit("처음"), "a.yml", 2);
    f.write("u.py", "cfg[\"ab\"].append(9)\n");
    f.commit("더함");
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert!(!search.complete, "{search:?}");
    assert_eq!(status_after_reading(&check, &search), Status::RecordOnly);
}

/// 엇갈린 병합으로 갈라진 자리가 여럿이면 대신 삼을 커밋을 정하지 않음
#[test]
fn a_history_with_two_fork_points_has_no_anchor() {
    let f = Fixture::new();
    f.write("a.ts", "goHome(LIMIT);\n");
    f.write("u.ts", "const LIMIT = 3;\n");
    f.commit("처음");
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("f1", "1");
    let on_feat = f.commit("f1");
    f.git(&["switch", "-q", "main"]);
    f.write("m1", "1");
    let on_main = f.commit("m1");
    f.git(&["merge", "-q", "--no-edit", "--no-ff", &on_feat]);
    f.git(&["switch", "-q", "feat"]);
    f.git(&["merge", "-q", "--no-edit", "--no-ff", &on_main]);
    f.write("f2", "1");
    let read = f.commit("f2");
    f.git(&["switch", "-q", "main"]);
    f.write("m2", "1");
    f.commit("m2");
    let (check, search) = judge(&f.path(), &cite(&read, "a.ts", 1), CLAIM);
    assert!(check.anchor.is_none(), "{:?}", check.anchor);
    assert_eq!(status_after_reading(&check, &search), Status::RecordOnly);
}

/// 지웠다가 다시 넣은 파일을 그 뒤에 옮겨도 따라감
#[test]
fn a_file_removed_added_again_and_moved_is_still_followed() {
    let f = Fixture::new();
    f.write("a.ts", "goHome(LIMIT);\n");
    let r = cite(&f.commit("처음"), "a.ts", 1);
    f.remove("a.ts");
    f.commit("지움");
    f.write("a.ts", "goHome(LIMIT);\n");
    f.commit("다시 넣음");
    f.git(&["mv", "a.ts", "n.ts"]);
    f.commit("옮김");
    let (check, _) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
    assert_eq!(check.moved_to.expect("옮긴 곳").path, "n.ts");
}

/// 갈라진 자리에 같은 줄이 두 곳이면, 지금 남은 것이 근거의 줄인지 알 수 없어 대신 삼지 않음
#[test]
fn a_fork_point_with_the_line_twice_has_no_anchor() {
    let one = "top();\ngoHome(LIMIT);\nmid();\nend();\n";
    let two = "top();\ngoHome(LIMIT);\nmid();\ngoHome(LIMIT);\nend();\n";
    // 가지에서 뒤의 것과 앞의 것 가운데 어느 쪽을 남겨도 같음
    for (kept, line) in [(one, 2), ("top();\nmid();\ngoHome(LIMIT);\nend();\n", 3)] {
        let f = Fixture::new();
        f.write("a.ts", one);
        f.commit("처음");
        f.git(&["switch", "-q", "-c", "side"]);
        f.write("a.ts", two);
        let side = f.commit("두 곳");
        f.git(&["switch", "-q", "main"]);
        f.write("z", "2");
        f.commit("z");
        f.git(&["merge", "-q", "--no-commit", "--no-ff", &side]);
        f.write("a.ts", one);
        f.commit("한 곳만 남긴 병합");
        f.git(&["switch", "-q", "-c", "feat", &side]);
        f.write("a.ts", kept);
        let read = f.commit("가지에서 하나를 지움");
        f.git(&["switch", "-q", "main"]);
        let (check, search) = judge(&f.path(), &cite(&read, "a.ts", line), CLAIM);
        assert_eq!(check.state, EvidenceState::Same, "{line}");
        assert!(check.anchor.is_none(), "{line} {:?}", check.anchor);
        assert_eq!(status_after_reading(&check, &search), Status::RecordOnly);
    }
}
