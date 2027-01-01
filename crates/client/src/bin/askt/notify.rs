//! `askt hook`: 물은 Claude Code 세션을 답이 왔을 때 깨움. 도구가 끝난 뒤 `asyncRewake`로 뒤에서 도는
//! 훅이며, 종료 코드 2와 표준 오류의 글이 세션에 전해짐. 답의 글은 싣지 않음.
//!
//! 서버와 말하지 않고 이 컴퓨터에 적힌 것만 봄. 받아 적는 것은 `asktd`나 다른 `askt`임

use crate::remote::{Arrival, Session, is_question, note};
use crate::verify::{Failure, INVALID, clean_whole, invalid};
use serde_json::Value;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::process::parent_id;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// 세션을 깨우는 종료 코드
const WAKE: u8 = 2;
/// 깨우지 않는 실패
const FAILED: u8 = 1;
const POLL: Duration = Duration::from_secs(2);
/// 훅 설정의 `timeout`도 이만큼으로 적음(시작값)
const LONGEST: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_INPUT: u64 = 16 * 1024 * 1024;

const USAGE: &str = "사용법: askt hook < <훅의 입력>

Claude Code의 PostToolUse, PostToolUseFailure 훅. 도구의 결과에 적힌 내 질문 번호마다 답을 기다리다,
오면 종료 코드 2로 끝나 세션을 깨움(`asyncRewake`). 답은 `askt inbox`로 읽음
`asktd`가 떠 있어야 답이 이 컴퓨터로 옴. 12시간이 지나거나 세션이 끝나면 그만둠

종료 코드: 0 기다릴 것이 없음, 1 기다리지 못함, 2 답이 옴, 3 명령이 잘못됨
";

pub fn run(args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    if !args.is_empty() {
        note("`askt hook`은 인자를 받지 않음");
        return ExitCode::from(INVALID);
    }
    match wait() {
        Ok(Some(text)) => {
            note(&text);
            ExitCode::from(WAKE)
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(f) => {
            note(&f.message);
            ExitCode::from(FAILED)
        }
    }
}

/// 온 답이 있으면 세션에 전할 글
fn wait() -> Result<Option<String>, Failure> {
    let session = parent_id();
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT)
        .read_to_end(&mut input)
        .map_err(|e| invalid(format!("훅의 입력을 읽지 못함: {e}")))?;
    let input: Value =
        serde_json::from_slice(&input).map_err(|_| invalid("훅의 입력이 JSON이 아님"))?;
    let asked = questions(&input);
    if asked.is_empty() {
        return Ok(None);
    }
    let until = Instant::now() + LONGEST;
    // 부모가 바뀌면 세션이 끝난 것. 알려도 전해지지 않음
    while parent_id() == session && Instant::now() < until {
        match Session::open()?.arrived(&asked)? {
            Arrival::Nothing => return Ok(None),
            Arrival::Waiting => std::thread::sleep(POLL),
            Arrival::Came(from) => {
                let mut text = String::from("동료의 답이 옴. `askt inbox`로 읽음");
                for (name, id) in from {
                    let _ = write!(text, "\n{} ({id})", clean_whole(&name));
                }
                return Ok(Some(text));
            }
        }
    }
    Ok(None)
}

/// 도구의 결과에 적힌 질문 번호. 실패한 도구의 결과는 `error`에 있음
fn questions(input: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for part in ["tool_response", "error"] {
        let Some(result) = input.get(part) else {
            continue;
        };
        let result = result.to_string();
        let ids = result.match_indices("q-").filter_map(|(at, _)| {
            let id = result.get(at..at + 12)?;
            is_question(id).then(|| id.to_owned())
        });
        found.extend(ids);
    }
    found
}
