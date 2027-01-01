//! 커밋 설명과 돌린 시험 근거

mod support;

use askt_evidence::{
    CodeRef, Repo, Search, Support, Unverifiable, check_code, check_commit, check_test,
    claim_status, related_to_claim,
};
use askt_proto::{EvidenceState, Status};
use std::collections::HashSet;
use support::Fixture;

fn setup() -> (Fixture, String) {
    let f = Fixture::new();
    f.write("a", "1\n");
    f.commit("처음");
    f.write("a", "2\n");
    let c = f.commit("결제사 제한에 맞춘다");
    (f, c)
}

fn open(f: &Fixture) -> (Repo, askt_evidence::CommitId) {
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    (repo, target)
}

fn commit_state(f: &Fixture, hash: &str) -> (EvidenceState, Vec<String>, Option<Unverifiable>) {
    let (repo, target) = open(f);
    let c = check_commit(&repo, &target, hash).unwrap();
    (c.state, c.changed_by, c.reason)
}

#[test]
fn a_commit_on_the_default_branch_stands() {
    let (f, c) = setup();
    f.write("b", "x\n");
    f.commit("뒤의 일");
    assert_eq!(commit_state(&f, &c), (EvidenceState::Same, vec![], None));
}

#[test]
fn a_reverted_commit_is_changed() {
    let (f, c) = setup();
    f.git(&["revert", "--no-edit", "HEAD"]);
    let revert = f.head();
    assert_eq!(
        commit_state(&f, &c),
        (EvidenceState::Changed, vec![revert], None)
    );
}

#[test]
fn reverting_the_revert_restores_it() {
    let (f, c) = setup();
    f.git(&["revert", "--no-edit", "HEAD"]);
    f.git(&["revert", "--no-edit", "HEAD"]);
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
}

#[test]
fn a_revert_without_the_hash_is_matched_by_its_title() {
    let (f, c) = setup();
    f.write("a", "1\n");
    let revert = f.commit("Revert \"결제사 제한에 맞춘다\"");
    assert_eq!(
        commit_state(&f, &c),
        (EvidenceState::Changed, vec![revert], None)
    );
}

#[test]
fn a_revert_of_another_commit_with_the_same_title_does_not_count() {
    let (f, first) = setup();
    f.write("a", "3\n");
    let second = f.commit("결제사 제한에 맞춘다");
    f.git(&["revert", "--no-edit", "HEAD"]);
    assert_eq!(commit_state(&f, &first).0, EvidenceState::Same);
    assert_eq!(commit_state(&f, &second).0, EvidenceState::Changed);
}

#[test]
fn a_commit_that_never_reached_the_default_branch_is_unverifiable() {
    let (f, _) = setup();
    f.git(&["switch", "-q", "-c", "side"]);
    let side = f.commit("옆");
    f.git(&["switch", "-q", "main"]);
    assert_eq!(
        commit_state(&f, &side),
        (
            EvidenceState::Unverifiable,
            vec![],
            Some(Unverifiable::NotOnTarget)
        )
    );
    assert_eq!(
        commit_state(&f, "0123456789abcdef").2,
        Some(Unverifiable::CommitMissing)
    );
    assert_eq!(commit_state(&f, "HEAD").2, Some(Unverifiable::BadCommit));
}

#[test]
fn a_test_run_is_reported_as_past_only() {
    let (f, c) = setup();
    f.commit("뒤 1");
    f.commit("뒤 2");
    let (repo, target) = open(&f);
    let t = check_test(&repo, &target, &c, 0).unwrap();
    assert_eq!(t.commits_since, Some(2));
    assert_eq!(
        t.summary(),
        format!("커밋 {}에서 통과, 그 뒤 커밋 2개", &c[..7])
    );
    let failed = check_test(&repo, &target, &c, 1).unwrap();
    assert!(failed.summary().contains("실패"));
    let ghost = check_test(&repo, &target, "0123456789abcdef", 0).unwrap();
    assert_eq!(ghost.commits_since, None);
    assert_eq!(
        ghost.summary(),
        "커밋 0123456에서 통과, 그 뒤 커밋 수는 알 수 없음"
    );
    let search = Search::default();
    let status = claim_status(&[Support::Test(&t)], &search, &HashSet::new(), true).0;
    assert_eq!(
        status,
        Status::RecordOnly,
        "시험 기록만으로는 확인됨이 아님"
    );
}

#[test]
fn a_commit_in_a_shallow_clone_is_not_judged() {
    let (f, commit) = setup();
    f.write("later", "x\n");
    f.commit("그 뒤");
    let clone = f.dir.path().join("shallow");
    let url = format!("file://{}", f.path().display());
    support::git_in(
        f.dir.path(),
        &["clone", "-q", "--depth", "2", &url, "shallow"],
    );
    let repo = Repo::open(&clone).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    let got = check_commit(&repo, &target, &commit).unwrap();
    assert_eq!(got.reason, Some(Unverifiable::Limit));
}

fn claim_with(supports: &[Support]) -> Status {
    let search = Search {
        related: Vec::new(),
        complete: true,
    };
    claim_status(supports, &search, &HashSet::new(), true).0
}

#[test]
fn commit_evidence_alone_is_at_most_record_only() {
    let (f, c) = setup();
    f.write("a", "7\n");
    f.commit("값을 다시 올림");
    let (repo, target) = open(&f);
    let check = check_commit(&repo, &target, &c).unwrap();
    assert_eq!(check.state, EvidenceState::Same, "되돌린 것은 아님");
    assert_eq!(claim_with(&[Support::Commit(&check)]), Status::RecordOnly);
}

/// 새 코드 근거가 옛 커밋 근거를 「확인됨」으로 끌어올리지 않음
#[test]
fn an_old_commit_next_to_fresh_code_is_not_confirmed() {
    let f = Fixture::new();
    f.write("retry.ts", "export const MAX_RETRY = 3;\n");
    f.write("pay.ts", "export const TIMEOUT = 10;\n");
    f.commit("처음");
    f.write("pay.ts", "export const TIMEOUT = 30;\n");
    let old = f.commit("TIMEOUT을 30초로");
    f.write("pay.ts", "export const TIMEOUT = 60;\n");
    f.commit("TIMEOUT을 60초로");
    let (repo, target) = open(&f);
    let code = CodeRef {
        commit: f.head(),
        path: "retry.ts".into(),
        lines: [1, 1],
        text: None,
    };
    let checked = check_code(&repo, &target, &code).unwrap();
    let commit = check_commit(&repo, &target, &old).unwrap();
    let search = related_to_claim(
        &repo,
        &target,
        "재시도 3번, TIMEOUT은 30초예요",
        &[(&code, &checked)],
    )
    .unwrap();
    let got = claim_status(
        &[Support::Code(&checked), Support::Commit(&commit)],
        &search,
        &HashSet::new(),
        true,
    )
    .0;
    assert_eq!(got, Status::RecordOnly);
}

/// `feat (#12)`를 합친 뒤 값을 되돌리는 커밋을 쌓음
fn squashed_then_undone(subject: &str, body: Option<&str>) -> (Fixture, String, String) {
    let f = Fixture::new();
    f.write("a", "3\n");
    f.commit("처음");
    f.write("a", "5\n");
    let c = f.commit("feat: retry 5 (#12)");
    f.write("a", "3\n");
    f.git(&["add", "-A"]);
    let mut args = vec!["commit", "-q", "-m", subject];
    args.extend(body.into_iter().flat_map(|b| ["-m", b]));
    f.git(&args);
    let revert = f.head();
    (f, c, revert)
}

#[test]
fn common_forms_of_revert_are_seen() {
    for (subject, body) in [
        ("Revert \"feat: retry 5 (#12)\" (#15)", None),
        ("Revert \"feat: retry 5\" (#15)", None),
        ("되돌림 (#15)", Some("Reverts #12")),
        ("되돌림 (#15)", Some("Reverts org/repo#12")),
        (
            "Revert \"feat: retry 5 (#12)\" (#15)",
            Some("Reverts org/repo#12"),
        ),
    ] {
        let (f, c, revert) = squashed_then_undone(subject, body);
        assert_eq!(
            commit_state(&f, &c),
            (EvidenceState::Changed, vec![revert], None),
            "{subject} / {body:?}"
        );
    }
}

#[test]
fn a_revert_that_names_another_pull_request_does_not_count() {
    let (f, c, _) = squashed_then_undone("되돌림 (#15)", Some("Reverts org/repo#120"));
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
    // 본문이 다른 PR을 가리키면 제목의 앞부분이 같아도 보지 않음
    let (f, c, _) = squashed_then_undone("Revert \"feat: retry 5\" (#15)", Some("Reverts #99"));
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
}

#[test]
fn reverting_the_revert_pull_request_restores_it() {
    for (subject, body) in [
        (
            "Revert \"Revert \"feat: retry 5 (#12)\" (#15)\" (#16)",
            None,
        ),
        ("다시 넣음 (#16)", Some("Reverts org/repo#15")),
    ] {
        let (f, c, _) = squashed_then_undone("Revert \"feat: retry 5 (#12)\" (#15)", None);
        f.write("a", "5\n");
        f.git(&["add", "-A"]);
        let mut args = vec!["commit", "-q", "-m", subject];
        args.extend(body.into_iter().flat_map(|b| ["-m", b]));
        f.git(&args);
        assert_eq!(commit_state(&f, &c).0, EvidenceState::Same, "{subject}");
    }
}

/// 가지의 커밋을 병합 커밋으로 합침. 근거는 가지의 커밋
fn merged_branch(message: &str) -> (Fixture, String, String) {
    let f = Fixture::new();
    f.write("a", "3\n");
    f.commit("처음");
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("a", "5\n");
    let on_branch = f.commit("retry 5");
    f.write("b", "x\n");
    f.commit("가지의 다음 커밋");
    f.git(&["switch", "-q", "main"]);
    f.write("main.txt", "m\n");
    f.commit("본 가지");
    f.git(&["merge", "-q", "--no-ff", "-m", message, "feat"]);
    let merge = f.head();
    (f, on_branch, merge)
}

#[test]
fn reverting_the_merge_reverts_the_commits_it_brought() {
    let (f, c, merge) = merged_branch("Merge pull request #12 from org/feat");
    f.git(&["revert", "--no-edit", "-m", "1", "HEAD"]);
    let revert = f.head();
    assert_eq!(
        commit_state(&f, &c),
        (EvidenceState::Changed, vec![revert], None)
    );
    assert_eq!(commit_state(&f, &merge).0, EvidenceState::Changed);
    f.git(&["revert", "--no-edit", "HEAD"]);
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
}

#[test]
fn reverting_a_merge_does_not_revert_what_was_already_there() {
    let f = Fixture::new();
    f.write("a", "3\n");
    let c = f.commit("처음");
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("b", "x\n");
    f.commit("가지");
    f.git(&["switch", "-q", "main"]);
    f.git(&["merge", "-q", "--no-ff", "-m", "합침", "feat"]);
    f.git(&["revert", "--no-edit", "-m", "1", "HEAD"]);
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
}

#[test]
fn a_merged_pull_request_reverted_by_number_or_title_is_seen() {
    for (subject, body) in [
        ("되돌림", Some("Reverts org/repo#12")),
        (
            "Revert \"Merge pull request #12 from org/feat\" (#15)",
            None,
        ),
    ] {
        let (f, c, _) = merged_branch("Merge pull request #12 from org/feat");
        f.write("a", "3\n");
        f.git(&["add", "-A"]);
        let mut args = vec!["commit", "-q", "-m", subject];
        args.extend(body.into_iter().flat_map(|b| ["-m", b]));
        f.git(&args);
        assert_eq!(commit_state(&f, &c).0, EvidenceState::Changed, "{subject}");
    }
}

/// 커밋 시각이 뒤섞여도 자식을 부모보다 먼저 봄
#[test]
fn reverts_are_read_children_first_even_with_skewed_clocks() {
    let (f, c) = setup();
    let at = |date: &str, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(f.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_DATE", date)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    };
    at("2040-01-01T00:00:00Z", &["revert", "--no-edit", "HEAD"]);
    f.git(&["switch", "-q", "-c", "side"]);
    // 다시 되돌린 커밋의 시각이 부모보다 앞섬
    at("2001-01-01T00:00:00Z", &["revert", "--no-edit", "HEAD"]);
    f.git(&["switch", "-q", "main"]);
    f.write("other", "x\n");
    f.git(&["add", "-A"]);
    at("2041-01-01T00:00:00Z", &["commit", "-q", "-m", "다른 일"]);
    at(
        "2042-01-01T00:00:00Z",
        &["merge", "-q", "--no-ff", "-m", "합침", "side"],
    );
    assert_eq!(commit_state(&f, &c).0, EvidenceState::Same);
}

/// `git revert -m 2`는 둘째 부모 쪽을 남김. 첫째 부모 쪽의 커밋이 빠짐
#[test]
fn reverting_a_merge_keeps_the_side_the_message_names() {
    let f = Fixture::new();
    f.write("a", "1\n");
    f.commit("처음");
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write("b", "x\n");
    let on_branch = f.commit("가지");
    f.git(&["switch", "-q", "main"]);
    f.write("c", "y\n");
    let on_main = f.commit("본 가지");
    f.git(&["switch", "-q", "feat"]);
    f.git(&["merge", "-q", "--no-ff", "-m", "본 가지를 합침", "main"]);
    f.git(&["switch", "-q", "main"]);
    f.git(&["merge", "-q", "--ff-only", "feat"]);
    f.git(&["revert", "--no-edit", "-m", "2", "HEAD"]);
    let revert = f.head();
    assert_eq!(
        commit_state(&f, &on_branch),
        (EvidenceState::Changed, vec![revert], None)
    );
    assert_eq!(commit_state(&f, &on_main).0, EvidenceState::Same);
}

#[test]
fn the_first_commit_is_shared_by_clones_and_unknown_in_a_shallow_one() {
    let (f, _) = setup();
    let first = f.git(&["rev-list", "--max-parents=0", "HEAD"]);
    // 다른 뿌리를 합쳐도 처음 만든 쪽의 것 하나
    f.git(&["checkout", "-q", "--orphan", "other"]);
    f.commit("다른 뿌리");
    f.git(&["checkout", "-q", "main"]);
    f.git(&[
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-X",
        "ours",
        "-m",
        "합침",
        "other",
    ]);
    assert_eq!(
        f.git(&["rev-list", "--max-parents=0", "HEAD"])
            .lines()
            .count(),
        2
    );

    let clone = |args: &[&str]| {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("clone");
        let from = format!("file://{}", f.path().display());
        let mut all = vec!["clone", "-q"];
        all.extend(args);
        all.extend([from.as_str(), to.to_str().unwrap()]);
        f.git(&all);
        let first = Repo::open(&to).unwrap().first_commit().unwrap();
        first.map(|c| c.as_str().to_owned())
    };
    assert_eq!(clone(&[]), Some(first));
    assert_eq!(clone(&["--depth", "1"]), None);
    // 원격 기본 브랜치가 없음
    assert!(Repo::open(&f.path()).unwrap().first_commit().is_err());
}
