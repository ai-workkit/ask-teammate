//! 진짜 `askt-server` 프로세스와 설정 폴더를 따로 쓰는 사람들. 임시 폴더와 빈 포트만 씀

#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const OK: i32 = 0;
pub const UNDECIDED: i32 = 2;
pub const INVALID: i32 = 3;
const TERMINAL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/terminal.py");

/// 이 크레이트의 시험만 돌릴 때도 진짜 서버를 쓰도록 여기서 빌드함
pub fn server_program() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let out = Command::new(env!("CARGO"))
            .args(["build", "--locked", "-p", "askt-server"])
            .arg("--message-format=json")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|m| m["target"]["name"] == "askt-server")
            .find_map(|m| m["executable"].as_str().map(PathBuf::from))
            .expect("서버의 실행 파일")
    })
}

pub struct Relay {
    pub dir: tempfile::TempDir,
    pub child: Child,
    pub addr: SocketAddr,
}

pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Ran {
    pub fn of(out: Output) -> Self {
        Self {
            code: out.status.code().expect("신호로 끝남"),
            out: String::from_utf8(out.stdout).unwrap(),
            err: String::from_utf8(out.stderr).unwrap(),
        }
    }

    #[track_caller]
    pub fn is(self, code: i32) -> Self {
        assert_eq!(self.code, code, "{}\n---\n{}", self.out, self.err);
        self
    }

    /// 출력의 `q-`로 시작하는 질문 번호
    #[track_caller]
    pub fn question(&self) -> String {
        let at = self.out.find("q-").expect(&self.out);
        self.out[at..at + 12].to_owned()
    }
}

impl Relay {
    pub fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let made = Command::new(server_program())
            .args(["init", "--data"])
            .arg(dir.path().join("server"))
            .output()
            .unwrap();
        assert!(made.status.success());
        let (child, addr) = serve(dir.path(), "127.0.0.1:0");
        Self { dir, child, addr }
    }

    pub fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// 같은 주소에서 다시 띄움
    pub fn restart(&mut self) {
        (self.child, self.addr) = serve(self.dir.path(), &self.addr.to_string());
    }

    pub fn admin(&self, args: &[&str]) -> String {
        let out = Command::new(server_program())
            .args(args)
            .arg("--data")
            .arg(self.dir.path().join("server"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn invite(&self, name: &str) -> String {
        let out = self.admin(&["invite", name]);
        let code = out.split_whitespace().find(|w| w.starts_with("askt-"));
        code.unwrap().to_owned()
    }

    pub fn person(&self, name: &str) -> Person<'_> {
        self.person_at(name, name)
    }

    pub fn at(&self, home: &str) -> Person<'_> {
        Person {
            relay: self,
            home: self.dir.path().join(home),
        }
    }

    /// 같은 이름의 다른 기기는 폴더가 다름
    pub fn person_at(&self, name: &str, home: &str) -> Person<'_> {
        let person = self.at(home);
        let code = self.invite(name);
        person.askt(&["join", &self.url(), "--code", &code]).is(OK);
        person
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.dir.path().join("server/relay.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }

    pub fn sql(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// 지금까지 서버가 저장한 편지. 확인해 본문을 지운 것도 셈
    pub fn letters(&self) -> i64 {
        self.count("SELECT count(*) FROM letter")
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn serve(dir: &Path, listen: &str) -> (Child, SocketAddr) {
    let mut child = Command::new(server_program())
        .args(["serve", "--listen", listen, "--data"])
        .arg(dir.join("server"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let (_, addr) = line.trim().rsplit_once("http://").expect("주소");
    (child, addr.parse().unwrap())
}

pub struct Person<'a> {
    pub relay: &'a Relay,
    pub home: PathBuf,
}

impl Person<'_> {
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_askt"));
        command
            .current_dir(self.relay.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.relay.dir.path().join("none"))
            .env("ASKT_HOME", &self.home)
            .args(args)
            .stdin(Stdio::null());
        command
    }

    pub fn askt(&self, args: &[&str]) -> Ran {
        Ran::of(self.command(args).output().unwrap())
    }

    pub fn askt_saying(&self, args: &[&str], input: &str) -> Ran {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        Ran::of(child.wait_with_output().unwrap())
    }

    /// 저장소를 보지 않고 묻고, 답을 기다리지 않음
    pub fn ask(&self, to: &str, question: &str) -> Ran {
        self.askt(&["ask", to, "--direct", "--wait", "0", question])
    }

    pub fn fingerprint(&self) -> String {
        let out = self.askt(&["people"]).out;
        let mine = out.lines().find_map(|l| l.strip_suffix("  이 기기"));
        mine.expect(&out).trim().to_owned()
    }

    pub fn files(&self) -> String {
        let mut all = Vec::new();
        for entry in fs::read_dir(&self.home).unwrap() {
            fs::File::open(entry.unwrap().path())
                .unwrap()
                .read_to_end(&mut all)
                .unwrap();
        }
        String::from_utf8_lossy(&all).into_owned()
    }
}

/// 떠 있는 `asktd`와 그 기록
pub struct Running {
    pub child: Child,
    log: Arc<Mutex<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    /// `command`의 표준 오류를 모음
    pub fn start(mut command: Command) -> Self {
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let log = Arc::new(Mutex::new(String::new()));
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let kept = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let mut log = kept.lock().unwrap();
                log.push_str(&line);
                log.push('\n');
            }
        });
        Self { child, log }
    }

    pub fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    pub fn until_logged(&self, text: &str) {
        until(|| self.log().contains(text), || self.log());
    }
}

/// `like`와 같은 폴더와 환경 변수로 띄우는 `asktd`
pub fn daemon(like: &Command, claude: &Path) -> Command {
    let mut asktd = Command::new(env!("CARGO_BIN_EXE_asktd"));
    asktd
        .current_dir(like.get_current_dir().unwrap())
        .env_clear()
        .envs(like.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .arg("--claude")
        .arg(claude)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    asktd
}

#[track_caller]
pub fn until(done: impl Fn() -> bool, state: impl Fn() -> String) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(180), "{}", state());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `command`를 새 터미널에서 띄움. 화면에 나온 것이 `out`
pub fn at_terminal(command: &Command, answers: &str) -> Ran {
    let mut python = Command::new("python3");
    python
        .current_dir(command.get_current_dir().unwrap())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args([TERMINAL, answers])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::null());
    Ran::of(python.output().unwrap())
}

/// 터미널이 없는 곳에서 띄우고 표준 입력으로 `input`을 줌
pub fn without_terminal(command: &Command, input: &str) -> Ran {
    let mut child = Command::new("python3")
        .current_dir(command.get_current_dir().unwrap())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args([
            "-c",
            "import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])",
        ])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    Ran::of(child.wait_with_output().unwrap())
}

/// 표준 입력으로 도구의 결과를 받아 기다리는 훅
pub struct Hook(Child);

pub fn hook(command: &Command, input: &Value) -> Hook {
    let mut child = Command::new(command.get_program())
        .current_dir(command.get_current_dir().unwrap())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args(command.get_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = input.to_string();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    Hook(child)
}

impl Hook {
    pub fn is_waiting(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }

    /// 끝나기를 기다림. 끝나지 않으면 실패
    #[track_caller]
    pub fn finish(mut self) -> Ran {
        let start = Instant::now();
        while self.is_waiting() {
            if start.elapsed() > Duration::from_secs(120) {
                let _ = self.0.kill();
                panic!("훅이 끝나지 않음");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ran::of(self.0.wait_with_output().unwrap())
    }
}
