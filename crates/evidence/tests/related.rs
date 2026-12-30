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
fn a_huge_single_line_or_a_very_deep_path_is_not_read_to_the_end() {
    // 낱말 하나가 600KB인 한 줄, 폴더가 100겹인 경로
    let deep = format!("{}end.ts", "d/".repeat(100));
    let long = "a/".repeat(300_000);
    for (path, content) in [("big.txt", long.as_str()), (deep.as_str(), "x\n")] {
        let (f, r) = setup();
        f.write(path, content);
        f.commit("큰 것");
        let started = std::time::Instant::now();
        let (check, search) = judge(&f.path(), &r, CLAIM);
        println!("{}: {:?}", &path[..3], started.elapsed());
        assert!(!search.complete, "{}", &path[..3]);
        let read: Vec<&str> = commits(&search);
        assert_ne!(status(&check, &search, &read, true).0, Status::Confirmed);
    }
}
