//! 큰 입력과 시간 상한

mod support;

use askt_evidence::{CodeCheck, CodeRef, Limits, Repo, Unverifiable, check_code};
use askt_proto::EvidenceState::{Ambiguous, Changed, Same, Unverifiable as CannotVerify};
use std::time::{Duration, Instant};
use support::Fixture;

/// 같은 줄이 되풀이되는 큰 파일. 줄 묶음을 자리마다 통째로 견주면 여기서 느려짐
#[test]
fn a_large_file_of_one_repeated_line() {
    let f = Fixture::new();
    let many = "x\n".repeat(200_000);
    f.write("big", &many);
    let c = f.commit("처음");
    f.write("big", &format!("{many}y\n"));
    f.commit("끝에 한 줄");
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    let check = |lines: [u32; 2], text: Option<String>| {
        let r = CodeRef {
            commit: c.clone(),
            path: "big".into(),
            lines,
            text,
        };
        let started = Instant::now();
        let got = check_code(&repo, &target, &r).unwrap();
        println!(
            "{} 줄: {:?} {:?}",
            lines[1] - lines[0] + 1,
            got.state,
            started.elapsed()
        );
        got.state
    };
    assert_eq!(check([1, 200], None), Ambiguous);
    // 마지막 줄만 다른 근거. 어디에도 없음
    let ghost = CodeRef {
        commit: "0123456789abcdef".into(),
        path: "big".into(),
        lines: [1, 200],
        text: Some(format!("{}z", "x\n".repeat(199))),
    };
    let started = Instant::now();
    let got = check_code(&repo, &target, &ghost).unwrap();
    println!("없는 200줄: {:?} {:?}", got.state, started.elapsed());
    assert_ne!(got.state, Same);
    assert_ne!(got.state, Changed);
}

/// 이름을 여러 번 바꾸고 고친 파일. 판정 한 번에 git을 수백 번 부름
fn long_history() -> (Fixture, String) {
    let f = Fixture::new();
    f.write("a", "keep\nvalue = 0\n");
    let c = f.commit("처음");
    for i in 1..=100 {
        f.write("a", &format!("keep\nvalue = {i}\n"));
        f.commit("올림");
    }
    (f, c)
}

fn with(f: &Fixture, commit: &str, lines: [u32; 2], limits: Limits) -> CodeCheck {
    let repo = Repo::open(&f.path()).unwrap();
    let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
    let r = CodeRef {
        commit: commit.into(),
        path: "a".into(),
        lines,
        text: None,
    };
    check_code(&repo.with_limits(limits), &target, &r).unwrap()
}

fn limited(c: &CodeCheck) -> bool {
    c.state == CannotVerify && c.reason == Some(Unverifiable::Limit)
}

#[test]
fn one_deadline_covers_every_git_call() {
    let (f, c) = long_history();
    let started = Instant::now();
    let got = with(&f, &c, [2, 2], Limits::default());
    assert_eq!(got.state, Changed);
    println!("이력 100단계: {:?}", started.elapsed());

    let limits = Limits {
        time: Duration::from_millis(100),
        ..Limits::default()
    };
    let started = Instant::now();
    assert!(limited(&with(&f, &c, [2, 2], limits)));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn bytes_read_are_counted_across_calls() {
    let (f, c) = long_history();
    // 한 번의 출력은 모두 이보다 작고, 합은 이보다 큼
    let limits = Limits {
        total_bytes: 8 * 1024,
        ..Limits::default()
    };
    assert!(limited(&with(&f, &c, [2, 2], limits)));
}

#[test]
fn large_files_and_long_citations_are_not_judged() {
    let (f, c) = long_history();
    let small = Limits {
        file_bytes: 4,
        ..Limits::default()
    };
    assert!(limited(&with(&f, &c, [2, 2], small)));
    let got = with(&f, &c, [1, 201], Limits::default());
    assert_eq!(got.reason, Some(Unverifiable::BadLines));
}
