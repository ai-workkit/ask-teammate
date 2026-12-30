//! 세션 기록 파일 하나를 읽어 종류별 개수만 찍음. 대화 내용, 경로, 명령은 찍지 않음
//!
//! `cargo run -p askt-agents --example count -- <기록 파일>`

use askt_agents::{Error, Limits, Outcome, Record, What, claude, codex};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let (Some(file), Some(home)) = (std::env::args_os().nth(1), std::env::var_os("HOME")) else {
        eprintln!("사용: count <기록 파일>");
        return ExitCode::FAILURE;
    };
    let home = PathBuf::from(home);
    let (claude_root, codex_root) = (home.join(".claude/projects"), home.join(".codex/sessions"));
    let file = Path::new(&file);
    // 파일이 놓인 폴더로 도구를 고름
    let got = match claude::read(&claude_root, file, Limits::default()) {
        Err(Error::Outside) => codex::read(&codex_root, file, Limits::default()),
        other => other,
    };
    match got {
        Ok(record) => {
            print(&record);
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("멈춤: {e}");
            ExitCode::FAILURE
        }
    }
}

fn print(record: &Record) {
    let mut counts = [0u64; 9];
    let mut unknown_exit = 0;
    let mut not_run = 0;
    for event in &record.events {
        let kind = match &event.what {
            What::Person(_) => 0,
            What::Suggested(_) => 1,
            What::Unattributed(_) => 2,
            What::Ai(_) => 3,
            What::Summary(_) => 4,
            What::Read(_) => 5,
            What::Edit(_) => 6,
            What::Command { outcome, .. } => {
                unknown_exit += u64::from(*outcome == Outcome::Unknown);
                not_run += u64::from(*outcome == Outcome::NotRun);
                7
            }
            What::Pasted(_) => 8,
        };
        counts[kind] += 1;
    }
    println!("판 {}, 잘린 끝줄 {}", record.tool_version, record.cut_tail);
    println!("다른 AI가 시작한 세션: {}", record.agent_session);
    let names = [
        "사람",
        "받아들인 제안",
        "누구인지 모름",
        "AI",
        "요약",
        "읽은 경로",
        "고친 경로",
        "명령",
        "붙여 넣은 글",
    ];
    for (name, n) in names.iter().zip(counts) {
        println!("{name}: {n}");
    }
    println!("결과를 모르는 명령: {unknown_exit}");
    println!("돌지 않은 명령: {not_run}");
    for (why, n) in &record.skipped {
        println!("사람 말에서 뺀 글({why}): {n}");
    }
    for (kind, n) in &record.unknown {
        println!("처음 보는 종류 {kind}: {n}");
    }
}
