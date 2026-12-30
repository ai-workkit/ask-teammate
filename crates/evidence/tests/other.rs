//! 커밋 설명과 돌린 시험 근거

mod support;

use askt_evidence::{Repo, Search, Support, Unverifiable, check_commit, check_test, claim_status};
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
