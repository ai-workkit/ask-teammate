//! `askt-server`: 질문과 답을 받는 기기가 가져갈 때까지 맡아 두는 중계 서버.
//! 본문은 받는 기기마다 봉해져 와서 읽지 못함. docs/05-기술-설계.md의 「중계 서버와 암호화」

mod http;
mod identity;
mod store;

use askt_proto::relay::{ACK, FETCH, JOIN, PEOPLE, Refusal, Refused, SEND};
use std::ffi::OsString;
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use store::Store;

const INVALID: u8 = 3;
const PURGE_EVERY: Duration = Duration::from_secs(60 * 60);

const USAGE: &str = "사용법: askt-server <명령> --data <폴더>

  init                     새 폴더에 데이터 파일을 만듦. 나만 읽는 권한
  serve [--listen <주소>]  서버를 띄움. 기본은 127.0.0.1:0(이 컴퓨터 안, 빈 포트)
  invite <이름>            한 번만 쓰는 초대 코드를 냄. 24시간 뒤 못 씀.
                           이미 있는 이름이면 그 사람의 기기를 하나 더함
  member list              사람과 기기의 지문
  member remove <이름>     그 사람의 기기를 모두 끊고 오가던 글과 남은 초대를 지움

TLS는 하지 않음. 다른 컴퓨터에서 붙게 하려면 앞에 TLS 프록시를 둠
종료 코드: 0 됨, 1 안 됨, 3 명령이 잘못됨
";

/// 명령이 잘못됐거나(`Usage`) 하지 못함(`Failed`)
pub enum Failure {
    Usage(String),
    Failed(String),
}

impl From<rusqlite::Error> for Failure {
    fn from(e: rusqlite::Error) -> Self {
        Self::Failed(format!("데이터 파일: {e}"))
    }
}

impl From<askt_seal::Error> for Failure {
    fn from(e: askt_seal::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        say(USAGE);
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        say(concat!("askt-server ", env!("CARGO_PKG_VERSION"), "\n"));
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(why)) => {
            log(&format!("{why}. `askt-server --help`"));
            ExitCode::from(INVALID)
        }
        Err(Failure::Failed(why)) => {
            log(&why);
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[OsString]) -> Result<(), Failure> {
    let usage = |why: &str| Failure::Usage(why.to_owned());
    let (mut data, mut listen, mut words) = (None, None, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or_else(|| usage("UTF-8이 아닌 인자가 있음"))?;
        match arg {
            "--data" => {
                let value = args
                    .next()
                    .ok_or_else(|| usage("--data 뒤에 폴더가 필요함"))?;
                data = Some(PathBuf::from(value));
            }
            "--listen" => {
                let value = args.next().and_then(|v| v.to_str()?.parse().ok());
                let why = "--listen 뒤에 127.0.0.1:8123 같은 IP 주소와 포트가 필요함";
                listen = Some(value.ok_or_else(|| usage(why))?);
            }
            _ => words.push(arg),
        }
    }
    let data = data.ok_or_else(|| usage("--data <폴더>가 필요함"))?;
    if listen.is_some() && words != ["serve"] {
        return Err(usage("--listen은 serve에만 씀"));
    }
    if !askt_seal::is_cpu_supported() {
        let why = "이 CPU에는 암호에 필요한 명령이 없음(docs/07-운영.md)";
        return Err(Failure::Failed(why.into()));
    }
    match words[..] {
        ["init"] => {
            Store::create(&data)?;
            say("데이터 파일을 만듦. 다음: askt-server invite <이름>\n");
        }
        ["serve"] => serve(&data, listen.unwrap_or(([127, 0, 0, 1], 0).into()))?,
        ["invite", name] => {
            if !identity::is_name(name) {
                let why = "이름은 32자까지의 글자와 숫자, 가운데의 - _ .만 됨. \
                           자모로 나뉜 한글은 안 됨";
                return Err(usage(why));
            }
            let code = Store::open(&data)?.invite(name, now())?;
            say(&format!(
                "{name}의 초대 코드(한 번만, 24시간 안에)\n\n  {code}\n\n\
                 받은 사람: askt join <주소> --code <초대 코드>\n"
            ));
        }
        ["member", "list"] => {
            let mut out = String::new();
            for (name, devices) in Store::open(&data)?.members()? {
                out.push_str(&format!("{name}\n"));
                for device in devices {
                    out.push_str(&format!("  {}\n", device.fingerprint()));
                }
            }
            say(&out);
        }
        ["member", "remove", name] => {
            if !Store::open(&data)?.remove(name, now())? {
                return Err(Failure::Failed("그런 이름이 없음".into()));
            }
            say(&format!("{name}의 기기를 끊음\n"));
        }
        _ => return Err(usage("모르는 명령")),
    }
    Ok(())
}

fn serve(data: &Path, listen: SocketAddr) -> Result<(), Failure> {
    let mut store = Store::open(data)?;
    store.purge(now())?;
    let store = Arc::new(Mutex::new(store));
    let failed = |e: std::io::Error| Failure::Failed(format!("{listen}에서 듣지 못함: {e}"));
    let listener = TcpListener::bind(listen).map_err(failed)?;
    let addr = listener.local_addr().map_err(failed)?;
    if !addr.ip().is_loopback() {
        log("이 컴퓨터 밖에서도 붙을 수 있음. TLS 프록시 없이 열면 안 됨");
    }
    say(&format!("듣는 중: http://{addr}\n"));

    let purged = Arc::clone(&store);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(PURGE_EVERY);
            let mut store = purged.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(e) = store.purge(now()) {
                log(&format!("기한이 지난 글을 지우지 못함: {e}"));
            }
        }
    });

    let paths = [JOIN, PEOPLE, SEND, FETCH, ACK];
    http::serve(listener, &paths, move |path, auth, body| {
        // 도중에 죽은 스레드의 트랜잭션은 되돌려졌으므로 이어 써도 됨
        let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
        match store.handle(path, auth, body, now()) {
            Ok(reply) => (200, reply),
            Err(refused) => (status(&refused.error), json(&refused)),
        }
    })
}

fn status(why: &Refusal) -> u16 {
    match why {
        Refusal::Unauthorized | Refusal::Clock => 401,
        Refusal::Invite => 403,
        Refusal::Recipient | Refusal::Question => 409,
        Refusal::TooLarge => 413,
        Refusal::Limit => 429,
        Refusal::Broken => 500,
        Refusal::Invalid | Refusal::Unrecognized(_) => 400,
    }
}

fn json(refused: &Refused) -> Vec<u8> {
    serde_json::to_vec(refused).expect("글 두 개뿐임")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("1970년 뒤의 시계")
        .as_secs()
}

fn say(text: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// 서버의 로그. 이름, 코드, 글을 넣지 않음
pub fn log(line: &str) {
    let _ = writeln!(std::io::stderr(), "askt-server: {line}");
}
