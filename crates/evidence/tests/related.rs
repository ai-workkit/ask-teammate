//! 판정표 5: 반대 증거 찾기와 문장의 상태

mod support;

use askt_evidence::{
    Caveat, CodeCheck, CodeRef, Repo, Search, Support, check_code, claim_status, names_in,
    related_to_claim,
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

/// 합쳐 넣기(squash) 뒤에도 가지의 커밋이 남아 있는 경우. 줄은 같아도 기본 브랜치의 커밋이 아님
#[test]
fn a_commit_outside_the_default_branch_cannot_confirm() {
    let (f, _) = setup();
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("note", "x\n");
    let on_branch = f.commit("가지의 커밋");
    f.git(&["switch", "-q", "main"]);
    f.git(&["merge", "-q", "--squash", "feat"]);
    f.commit("squash");
    let r = CodeRef {
        commit: on_branch,
        path: FILE.into(),
        lines: [1, 1],
        text: None,
    };
    let (check, search) = judge(&f.path(), &r, CLAIM);
    assert_eq!(check.state, EvidenceState::Same);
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
    f.write("src/n.ts", "function n() {\n  return 3;\n}\n");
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
