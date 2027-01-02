//! `askt` 명령. 하위 명령마다 파일 하나

mod ai;
mod ask;
mod copy;
mod daemon;
mod draft;
mod keys;
mod limits;
mod link;
mod mcp;
mod notify;
mod past;
mod records;
mod remote;
mod team;
mod terminal;
mod verify;

use std::io::Write;
use std::process::ExitCode;

const USAGE: &str = "사용법: askt <명령>

  verify   근거 목록이 지금 코드에서도 맞는지 판정함. `askt verify --help`
  ask      질문에 이 저장소의 근거로 답함. `askt ask --help`
  past     `ask --local --keep`으로 남긴 답을 찾아 근거를 다시 봄. `askt past --help`
  draft    받은 질문에 세션을 복사한 읽기 전용 AI가 답의 초안을 씀. `askt draft --help`
  join, people, inbox, answer, cancel, confirm
           동료에게 묻고 답함. `askt join --help`
  hook     답이 오면 물은 Claude Code 세션을 깨우는 훅. `askt hook --help`
  mcp      다른 AI가 근거 찾기와 판정을 부르는 MCP 서버. `askt mcp --help`
";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("ask") => ask::run(&args[1..]),
        // `asktd`가 부름
        Some("daemon") => daemon::run(&args[1..]),
        Some("draft") => draft::run(&args[1..]),
        Some("hook") => notify::run(&args[1..]),
        Some("mcp") => mcp::run(&args[1..]),
        Some(command @ ("join" | "people" | "inbox" | "answer" | "cancel" | "confirm")) => {
            remote::run(command, &args[1..])
        }
        Some("past") => past::run(&args[1..]),
        Some("verify") => verify::run(&args[1..]),
        Some("-h" | "--help") => say(USAGE),
        Some("-V" | "--version") => say(concat!("askt ", env!("CARGO_PKG_VERSION"), "\n")),
        _ => {
            let _ = std::io::stderr().write_all(USAGE.as_bytes());
            ExitCode::from(verify::INVALID)
        }
    }
}

fn say(text: &str) -> ExitCode {
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}
