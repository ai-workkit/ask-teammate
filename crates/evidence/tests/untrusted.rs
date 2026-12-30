//! 저장소의 경로, 커밋, 설정은 믿지 못할 입력

mod support;

use askt_evidence::{CodeRef, Repo, Unverifiable, check_code};
use askt_proto::EvidenceState::{Same, Unverifiable as CannotVerify};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use support::Fixture;

fn setup() -> (Fixture, String) {
    let f = Fixture::new();
    f.write("a.txt", "one\ntwo\n");
    let c = f.commit("처음");
    (f, c)
}

fn run(f: &Fixture, commit: &str, path: &str) -> askt_evidence::CodeCheck {
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    let r = CodeRef {
        commit: commit.into(),
        path: path.into(),
        lines: [1, 1],
        text: None,
    };
    check_code(&repo, &target, &r).unwrap()
}

#[test]
fn paths_outside_the_repository_are_refused() {
    let (f, c) = setup();
    for path in [
        "../secret",
        "/etc/passwd",
        "a/../../secret",
        "./a.txt",
        "a//b",
        ".git/config",
        "sub/.GIT/config",
        "-a.txt",
        "a\nb",
        "a\0b",
        "",
    ] {
        let got = run(&f, &c, path);
        assert_eq!(got.state, CannotVerify, "{path:?}");
        assert_eq!(got.reason, Some(Unverifiable::BadPath), "{path:?}");
    }
}

#[test]
fn pathspec_magic_is_read_literally() {
    let (f, c) = setup();
    let got = run(&f, &c, ":(glob)**/*.txt");
    assert_eq!(got.reason, Some(Unverifiable::NotAtCommit));
    f.write(":(glob)x", "one\n");
    let c = f.commit("이상한 이름");
    assert_eq!(run(&f, &c, ":(glob)x").state, Same);
}

#[test]
fn commits_that_are_not_hashes_are_refused() {
    let (f, _) = setup();
    for commit in [
        "HEAD",
        "main",
        "-1",
        "--output=/tmp/x",
        "HEAD~1",
        "abc",
        "a.txt",
        "",
    ] {
        let got = run(&f, commit, "a.txt");
        assert_eq!(got.state, CannotVerify, "{commit:?}");
        assert_eq!(got.reason, Some(Unverifiable::BadCommit), "{commit:?}");
    }
}

#[test]
fn a_branch_named_like_a_hash_is_not_taken_for_the_commit() {
    let (f, _) = setup();
    f.git(&["branch", "abcdef1234"]);
    let repo = Repo::open(&f.path()).unwrap();
    assert!(repo.resolve_commit("abcdef1234").unwrap().is_none());
}

#[test]
fn replace_refs_do_not_rewrite_evidence() {
    let (f, c) = setup();
    f.write("a.txt", "changed\n");
    let other = f.commit("다른 내용");
    f.git(&["replace", &other, &c]);
    let got = run(&f, &c, "a.txt");
    assert_eq!(got.state, askt_proto::EvidenceState::Changed);
}

#[test]
fn symlinks_and_directories_are_not_followed() {
    let (f, _) = setup();
    symlink("/etc/passwd", f.path().join("link")).unwrap();
    f.write("dir/x", "one\n");
    let c = f.commit("링크");
    for path in ["link", "dir"] {
        assert_eq!(
            run(&f, &c, path).reason,
            Some(Unverifiable::NotAtCommit),
            "{path}"
        );
    }
}

#[test]
fn a_folder_that_is_not_a_repository_root_is_refused() {
    let (f, _) = setup();
    fs::create_dir(f.path().join("sub")).unwrap();
    assert!(
        Repo::open(&f.path().join("sub")).is_err(),
        "위 폴더를 찾아 올라가지 않음"
    );
    assert!(Repo::open(f.dir.path()).is_err());
}

#[test]
fn linked_worktrees_and_bare_repositories_open() {
    let (f, c) = setup();
    f.git(&["worktree", "add", "-q", "../wt"]);
    support::git_in(f.dir.path(), &["clone", "-q", "--bare", "repo", "bare.git"]);
    for dir in ["wt", "bare.git"] {
        let repo = Repo::open(&f.dir.path().join(dir)).unwrap();
        assert!(repo.resolve_commit(&c).unwrap().is_some(), "{dir}");
    }
}

/// 저장소 설정으로 다른 프로그램을 띄우려는 저장소
#[test]
fn repository_config_cannot_run_programs() {
    let f = Fixture::new();
    f.write("a.txt", "one\ntwo\nthree\nfour\nfive\n");
    let c = f.commit("처음");
    let marker = f.dir.path().join("ran");
    let script = f.dir.path().join("evil.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\necho ran >> '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let script = script.to_str().unwrap();

    f.write(".gitattributes", "*.txt diff=evil filter=evil\n");
    f.git(&["mv", "a.txt", "b.txt"]);
    f.write("b.txt", "one\ntwo\nthree\nfour\nchanged\n");
    f.commit("바꿈");
    // 서명이 있는 척하는 커밋. `log.showSignature`가 켜져 있으면 `gpg.program`이 불림
    let body = f.git(&["cat-file", "commit", "HEAD"]);
    let signed = body.replacen(
        "\n\n",
        "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\n",
        1,
    );
    f.write("../signed", &format!("{signed}\n"));
    let id = f.git(&["hash-object", "-t", "commit", "-w", "../signed"]);
    f.git(&["update-ref", "HEAD", &id]);

    for (key, value) in [
        ("diff.external", script),
        ("diff.evil.command", script),
        ("diff.evil.textconv", script),
        ("filter.evil.smudge", script),
        ("filter.evil.clean", script),
        ("core.fsmonitor", script),
        ("core.pager", script),
        ("pager.log", script),
        ("log.showSignature", "true"),
        ("gpg.program", script),
        ("core.hooksPath", f.dir.path().to_str().unwrap()),
    ] {
        f.git(&["config", key, value]);
    }

    // 대조: 같은 저장소를 그냥 git으로 읽으면 프로그램이 실행됨
    let status = Command::new("git")
        .current_dir(f.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["log", "-p", "-1"])
        .output()
        .unwrap()
        .status;
    assert!(
        status.success() && marker.exists(),
        "시험이 공격을 재현해야 함"
    );
    fs::remove_file(&marker).unwrap();
    // 서명 검사만으로도 실행되는지 따로 확인
    f.git_unchecked(&["log", "-1", "--format=%H"]);
    assert!(marker.exists(), "서명 검사 공격을 재현해야 함");
    fs::remove_file(&marker).unwrap();

    let got = run(&f, &c, "a.txt");
    assert_eq!(got.state, Same);
    let mut r = CodeRef {
        commit: c,
        path: "a.txt".into(),
        lines: [2, 2],
        text: None,
    };
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    check_code(&repo, &target, &r).unwrap();
    r.commit = "0123456789abcdef".into();
    check_code(&repo, &target, &r).unwrap();
    assert!(!marker.exists(), "저장소 설정의 프로그램이 실행됨");
}

/// 부분 복제에서 없는 객체를 찾을 때 원격 설정의 명령이 실행되지 않아야 함
#[test]
fn missing_objects_are_not_fetched() {
    let (f, _) = setup();
    let marker = f.dir.path().join("fetched");
    let cmd = format!("ext::touch {}", marker.display());
    for (key, value) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.url", cmd.as_str()),
        ("protocol.ext.allow", "always"),
    ] {
        f.git(&["config", key, value]);
    }
    let ghost = "0123456789abcdef0123456789abcdef01234567";
    let _ = Command::new("git")
        .current_dir(f.path())
        .args(["cat-file", "-t", ghost])
        .output()
        .unwrap();
    assert!(marker.exists(), "시험이 공격을 재현해야 함");
    fs::remove_file(&marker).unwrap();

    let got = run(&f, ghost, "a.txt");
    assert_eq!(got.state, CannotVerify);
    assert!(!marker.exists(), "원격 명령이 실행됨");
}

/// PATH가 비었거나 상대 경로뿐이면 저장소 안의 `git`이 대신 실행될 수 있음
#[test]
fn a_git_program_inside_the_repository_is_never_run() {
    const CHILD: &str = "ASKT_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let got = Repo::open(std::path::Path::new("."))
            .and_then(|r| r.resolve_commit("0123456789abcdef"));
        assert!(got.is_err(), "git을 찾지 못해야 함");
        return;
    }
    let (f, _) = setup();
    let marker = f.dir.path().join("fake-ran");
    f.write(
        "git",
        &format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    );
    fs::set_permissions(f.path().join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let inside = f.path().canonicalize().unwrap().display().to_string();
    for path in ["", ".", "relative/dir:.", inside.as_str()] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_git_program_inside_the_repository_is_never_run",
            ])
            .current_dir(f.path())
            .env("PATH", path)
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(!marker.exists(), "PATH={path:?}: 저장소의 git이 실행됨");
        assert!(
            out.status.success(),
            "PATH={path:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

/// 자식 프로세스에서 `dir`를 열고 git을 한 번 부름. PATH는 자식에게만 줌
fn open_with_path(dir: &std::path::Path, path: &str) -> bool {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_opens_the_repository"])
        .current_dir(dir)
        .env("PATH", path)
        .env("ASKT_TEST_OPEN", "1")
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn child_opens_the_repository() {
    if std::env::var_os("ASKT_TEST_OPEN").is_some() {
        let repo = Repo::open(std::path::Path::new(".")).expect("열기");
        repo.resolve_commit("0123456789abcdef").expect("git 실행");
    }
}

fn real_git_dirs() -> Vec<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .filter(|d| d.is_absolute() && d.join("git").is_file())
        .collect()
}

#[test]
fn every_git_on_the_path_runs_from_its_resolved_location() {
    let (f, _) = setup();
    for dir in real_git_dirs() {
        assert!(open_with_path(&f.path(), dir.to_str().unwrap()), "{dir:?}");
    }
}

#[test]
fn a_git_link_or_linked_folder_inside_the_repository_is_not_used() {
    let (f, _) = setup();
    let real = real_git_dirs()[0].clone();
    fs::create_dir(f.path().join("tools")).unwrap();
    symlink(real.join("git"), f.path().join("tools/git")).unwrap();
    symlink(&real, f.path().join("linked")).unwrap();
    let root = f.path().display().to_string();
    for path in [format!("{root}/tools"), format!("{root}/linked")] {
        assert!(!open_with_path(&f.path(), &path), "{path}");
    }
}

#[test]
fn a_linked_worktree_does_not_trust_the_original_work_folder() {
    let (f, _) = setup();
    f.git(&["worktree", "add", "-q", "../wt"]);
    let marker = f.dir.path().join("fake-ran");
    f.write(
        "bin/git",
        &format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    );
    fs::set_permissions(f.path().join("bin/git"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = f.path().join("bin").display().to_string();
    let opened = open_with_path(&f.dir.path().join("wt"), &path);
    assert!(!marker.exists(), "원래 작업 폴더의 git이 실행됨");
    assert!(!opened);
}
