//! 판정표(docs/05-기술-설계.md 「낡은 근거 판정」) 1~4

mod support;

use askt_evidence::{CodeCheck, CodeRef, Repo, Unverifiable, check_code};
use askt_proto::EvidenceState::{Ambiguous, Changed, Gone, Same, Unverifiable as CannotVerify};
use support::Fixture;

const FILE: &str = "src/pay/retry.ts";
const V3: &str =
    "// 결제\nimport x from 'x';\n\nexport const MAX_RETRY = 3;\nexport function retry() {}\n";

fn setup() -> (Fixture, String) {
    let f = Fixture::new();
    f.write(FILE, V3);
    let c = f.commit("결제사 제한에 맞춘다");
    (f, c)
}

fn evidence(commit: &str, lines: [u32; 2], text: Option<&str>) -> CodeRef {
    CodeRef {
        commit: commit.into(),
        path: FILE.into(),
        lines,
        text: text.map(Into::into),
    }
}

fn check(f: &Fixture, r: &CodeRef) -> CodeCheck {
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    check_code(&repo, &target, r).unwrap()
}

fn moved(c: &CodeCheck) -> Option<(&str, [u32; 2])> {
    c.moved_to.as_ref().map(|m| (m.path.as_str(), m.lines))
}

#[test]
fn unchanged_is_same() {
    let (f, c) = setup();
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), None);
    assert!(got.commit_found && got.on_target);
    assert!(got.changed_by.is_empty());
}

#[test]
fn shifted_lines_are_same_with_new_numbers() {
    let (f, c) = setup();
    f.write(FILE, &format!("// a\n// b\n{V3}"));
    f.commit("머리말");
    let got = check(&f, &evidence(&c, [4, 5], None));
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), Some((FILE, [6, 7])));
}

#[test]
fn renamed_file_is_followed_through_two_renames() {
    let (f, c) = setup();
    f.git(&["mv", FILE, "src/pay/backoff.ts"]);
    f.commit("이름 바꿈 1");
    std::fs::create_dir_all(f.path().join("src/retry")).unwrap();
    f.git(&["mv", "src/pay/backoff.ts", "src/retry/backoff.ts"]);
    f.commit("이름 바꿈 2");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), Some(("src/retry/backoff.ts", [4, 4])));
}

#[test]
fn renamed_file_is_found_even_when_the_old_path_is_reused() {
    let (f, c) = setup();
    f.git(&["mv", FILE, "src/pay/backoff.ts"]);
    f.commit("옮김");
    f.write(FILE, "export const UNRELATED = true;\n");
    f.commit("옛 이름을 다른 내용으로 다시 씀");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), Some(("src/pay/backoff.ts", [4, 4])));
}

#[test]
fn the_renamed_file_wins_over_a_copy_left_at_the_old_path() {
    let (f, c) = setup();
    f.git(&["mv", FILE, "src/pay/backoff.ts"]);
    f.commit("옮김");
    f.write(FILE, "// 옛 이름\nexport const MAX_RETRY = 3;\n");
    f.commit("옛 이름에 같은 줄이 든 파일");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), Some(("src/pay/backoff.ts", [4, 4])));
}

#[test]
fn deleted_file_is_gone_with_the_commit_that_removed_it() {
    let (f, c) = setup();
    f.remove(FILE);
    let removed = f.commit("지움");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Gone);
    assert_eq!(got.changed_by, [removed]);
}

#[test]
fn changed_value_names_the_commit_that_changed_it() {
    let (f, c) = setup();
    f.write(FILE, &V3.replace("= 3", "= 5"));
    let bump = f.commit("5번으로");
    f.write(FILE, &format!("{}// 끝\n", V3.replace("= 3", "= 5")));
    f.commit("주석");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Changed);
    assert_eq!(got.changed_by, [bump], "줄을 바꾼 커밋만");
}

/// 링크가 가리키는 글이 근거 줄과 같아도 파일의 줄이 아님
#[test]
fn a_file_replaced_by_a_link_lost_its_lines_there() {
    let (f, _) = setup();
    f.write("a", "value\n");
    let c = f.commit("파일");
    f.remove("a");
    std::os::unix::fs::symlink("value", f.path().join("a")).unwrap();
    let link = f.commit("링크로");
    f.remove("a");
    f.write("a", "other\n");
    f.commit("다시 파일로");
    let mut r = evidence(&c, [1, 1], None);
    r.path = "a".into();
    let got = check(&f, &r);
    assert_eq!(got.state, Changed);
    assert_eq!(got.changed_by, [link]);
}

#[test]
fn change_then_revert_is_same() {
    let (f, c) = setup();
    f.write(FILE, &V3.replace("= 3", "= 5"));
    f.commit("5번으로");
    f.git(&["revert", "--no-edit", "HEAD"]);
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Same);
}

/// 기능 가지의 커밋을 근거로 삼은 뒤 squash로 합침
fn squash_merged() -> (Fixture, String) {
    let (f, _) = setup();
    f.git(&["switch", "-q", "-c", "feat"]);
    f.write(FILE, &V3.replace("= 3", "= 4"));
    let on_branch = f.commit("4번");
    f.git(&["switch", "-q", "main"]);
    f.git(&["merge", "-q", "--squash", "feat"]);
    f.commit("4번 (squash)");
    (f, on_branch)
}

#[test]
fn squash_merge_with_the_branch_commit_still_present() {
    let (f, on_branch) = squash_merged();
    let got = check(&f, &evidence(&on_branch, [4, 4], None));
    assert_eq!(got.state, Same);
    assert!(got.commit_found);
    assert!(!got.on_target, "기본 브랜치에 없는 커밋");
}

#[test]
fn squash_merge_after_the_branch_commit_is_pruned_falls_back_to_text() {
    let (f, on_branch) = squash_merged();
    f.git(&["branch", "-q", "-D", "feat"]);
    f.git(&["reflog", "expire", "--expire=now", "--all"]);
    f.git(&["gc", "-q", "--prune=now"]);
    let got = check(
        &f,
        &evidence(&on_branch, [4, 4], Some("export const MAX_RETRY = 4;")),
    );
    assert_eq!(got.state, Same);
    assert!(!got.commit_found);
}

#[test]
fn missing_commit_cannot_tell_changed_from_never_there() {
    let (f, _) = setup();
    let ghost = "0123456789abcdef0123456789abcdef01234567";
    let got = check(
        &f,
        &evidence(ghost, [4, 4], Some("export const MAX_RETRY = 9;")),
    );
    assert_eq!(got.state, CannotVerify);
    assert_eq!(got.reason, Some(Unverifiable::CommitMissing));
    let got = check(&f, &evidence(ghost, [4, 4], None));
    assert_eq!(got.state, CannotVerify);
}

#[test]
fn the_same_line_in_two_places_is_ambiguous() {
    let (f, c) = setup();
    f.write(
        FILE,
        &format!("{V3}function other() {{}}\nexport const MAX_RETRY = 3;\n"),
    );
    f.commit("같은 줄 추가");
    let got = check(&f, &evidence(&c, [4, 4], None));
    assert_eq!(got.state, Ambiguous);
    assert_eq!(moved(&got), None, "가까운 곳을 고르지 않음");
}

#[test]
fn duplicate_lines_in_an_untouched_file_stay_same() {
    let f = Fixture::new();
    f.write(FILE, "a();\nreturn null;\nb();\nreturn null;\n");
    let c = f.commit("처음");
    let got = check(&f, &evidence(&c, [2, 2], None));
    assert_eq!(got.state, Same);
}

#[test]
fn a_surviving_twin_is_not_mistaken_for_the_cited_line() {
    let f = Fixture::new();
    f.write(
        FILE,
        "function a() {\n  retries = 3;\n}\nfunction b() {\n  retries = 3;\n}\n",
    );
    let c = f.commit("처음");
    f.write(
        FILE,
        "function a() {\n  retries = 5;\n}\nfunction b() {\n  retries = 3;\n}\n",
    );
    f.commit("a만 바꿈");
    let got = check(&f, &evidence(&c, [2, 2], None));
    assert_eq!(got.state, Ambiguous);
}

#[test]
fn only_trailing_whitespace_is_ignored() {
    let (f, c) = setup();
    f.write(FILE, &V3.replace("= 3;\n", "= 3;  \t\r\n"));
    f.commit("줄 끝 공백");
    assert_eq!(check(&f, &evidence(&c, [4, 4], None)).state, Same);
    f.write(FILE, &V3.replace("export const MAX", "  export const MAX"));
    f.commit("들여쓰기");
    assert_eq!(check(&f, &evidence(&c, [4, 4], None)).state, Changed);
}

#[test]
fn cited_lines_must_stay_contiguous() {
    let (f, c) = setup();
    f.write(FILE, &V3.replace("= 3;\n", "= 3;\nconst y = 1;\n"));
    f.commit("사이에 끼움");
    assert_eq!(check(&f, &evidence(&c, [4, 5], None)).state, Changed);
}

#[test]
fn the_working_tree_is_not_read() {
    let (f, c) = setup();
    f.write(FILE, "지워 버림\n");
    assert_eq!(check(&f, &evidence(&c, [4, 4], None)).state, Same);
}

#[test]
fn the_target_is_the_remote_default_branch() {
    let (f, c) = setup();
    let clone = f.dir.path().join("clone");
    support::git_in(f.dir.path(), &["clone", "-q", "repo", "clone"]);
    support::git_in(&clone, &["commit", "-q", "--allow-empty", "-m", "내 커밋"]);
    let repo = Repo::open(&clone).unwrap();
    let (name, commit) = repo.default_branch().unwrap();
    assert_eq!(name, "origin/main");
    assert_eq!(commit.as_str(), c);
    assert!(
        Repo::open(&f.path()).unwrap().default_branch().is_err(),
        "원격이 없으면 짐작하지 않음"
    );
}

#[test]
fn a_record_that_disagrees_with_its_own_commit_is_unverifiable() {
    let (f, c) = setup();
    let got = check(
        &f,
        &evidence(&c, [4, 4], Some("export const MAX_RETRY = 7;")),
    );
    assert_eq!(got.state, CannotVerify);
    assert_eq!(got.reason, Some(Unverifiable::TextMismatch));
}

#[test]
fn lines_or_paths_that_were_never_at_the_commit_are_unverifiable() {
    let (f, c) = setup();
    for lines in [[0, 1], [5, 4], [6, 6], [4, 400], [1, u32::MAX]] {
        let got = check(&f, &evidence(&c, lines, None));
        assert_eq!(got.state, CannotVerify, "{lines:?}");
    }
    let mut r = evidence(&c, [1, 1], None);
    r.path = "src/pay/nothing.ts".into();
    assert_eq!(check(&f, &r).reason, Some(Unverifiable::NotAtCommit));
    assert_eq!(
        check(&f, &evidence(&c, [3, 3], None)).reason,
        Some(Unverifiable::Blank)
    );
}

#[test]
fn a_citation_may_cover_two_hundred_lines_and_no_more() {
    let f = Fixture::new();
    let body: String = (1..=300).map(|i| format!("line {i}\n")).collect();
    f.write("big", &body);
    let c = f.commit("처음");
    let with = |lines| CodeRef {
        commit: c.clone(),
        path: "big".into(),
        lines,
        text: None,
    };
    assert_eq!(check(&f, &with([1, 200])).state, Same);
    assert_eq!(
        check(&f, &with([1, 201])).reason,
        Some(Unverifiable::BadLines)
    );
}

/// 앞부분이 되풀이되는 줄 묶음. 어긋났을 때 처음부터 다시 견주면 놓침
#[test]
fn a_snippet_that_overlaps_itself_is_still_found() {
    let f = Fixture::new();
    f.write("a", "a\na\nb\n");
    let c = f.commit("처음");
    f.write("a", "a\na\na\nb\n");
    f.commit("위에 한 줄");
    let got = check(
        &f,
        &CodeRef {
            commit: c,
            path: "a".into(),
            lines: [1, 3],
            text: None,
        },
    );
    assert_eq!(got.state, Same);
    assert_eq!(moved(&got), Some(("a", [2, 4])));
}
