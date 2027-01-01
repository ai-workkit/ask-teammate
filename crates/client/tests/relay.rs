//! 설정 폴더 둘과 진짜 `askt-server` 프로세스로 동료에게 묻기를 끝까지 시험함.
//! 임시 폴더와 빈 포트만 쓰고 AI는 지어낸 실행 파일임

use askt_proto::WrittenBy;
use askt_proto::relay::{Head, Kind};
use askt_seal::{Keys, seal};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OK: i32 = 0;
const UNDECIDED: i32 = 2;
const INVALID: i32 = 3;
const QUESTION: &str = "재시도를 왜 3번으로 뒀어?";
const ANSWER: &str = "결제사가 1분에 3번까지만 받아서야.";

/// 이 크레이트의 시험만 돌릴 때도 진짜 서버를 쓰도록 여기서 빌드함
fn server_program() -> &'static Path {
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

struct Relay {
    dir: tempfile::TempDir,
    child: Child,
    addr: SocketAddr,
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

impl Ran {
    fn of(out: Output) -> Self {
        Self {
            code: out.status.code().expect("신호로 끝남"),
            out: String::from_utf8(out.stdout).unwrap(),
            err: String::from_utf8(out.stderr).unwrap(),
        }
    }

    #[track_caller]
    fn is(self, code: i32) -> Self {
        assert_eq!(self.code, code, "{}\n---\n{}", self.out, self.err);
        self
    }

    /// 출력의 `q-`로 시작하는 질문 번호
    #[track_caller]
    fn question(&self) -> String {
        let at = self.out.find("q-").expect(&self.out);
        self.out[at..at + 12].to_owned()
    }
}

impl Relay {
    fn start() -> Self {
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

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// 같은 주소에서 다시 띄움
    fn restart(&mut self) {
        (self.child, self.addr) = serve(self.dir.path(), &self.addr.to_string());
    }

    fn admin(&self, args: &[&str]) -> String {
        let out = Command::new(server_program())
            .args(args)
            .arg("--data")
            .arg(self.dir.path().join("server"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn invite(&self, name: &str) -> String {
        let out = self.admin(&["invite", name]);
        let code = out.split_whitespace().find(|w| w.starts_with("askt-"));
        code.unwrap().to_owned()
    }

    fn person(&self, name: &str) -> Person<'_> {
        self.person_at(name, name)
    }

    fn at(&self, home: &str) -> Person<'_> {
        Person {
            relay: self,
            home: self.dir.path().join(home),
        }
    }

    /// 같은 이름의 다른 기기는 폴더가 다름
    fn person_at(&self, name: &str, home: &str) -> Person<'_> {
        let person = self.at(home);
        let code = self.invite(name);
        person.askt(&["join", &self.url(), "--code", &code]).is(OK);
        person
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.dir.path().join("server/relay.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }

    fn sql(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }

    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// 지금까지 서버가 저장한 편지. 확인해 본문을 지운 것도 셈
    fn letters(&self) -> i64 {
        self.count("SELECT count(*) FROM letter")
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(dir: &Path, listen: &str) -> (Child, SocketAddr) {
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

struct Person<'a> {
    relay: &'a Relay,
    home: PathBuf,
}

impl Person<'_> {
    fn command(&self, args: &[&str]) -> Command {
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

    fn askt(&self, args: &[&str]) -> Ran {
        Ran::of(self.command(args).output().unwrap())
    }

    fn askt_saying(&self, args: &[&str], input: &str) -> Ran {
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
    fn ask(&self, to: &str, question: &str) -> Ran {
        self.askt(&["ask", to, "--direct", "--wait", "0", question])
    }

    fn fingerprint(&self) -> String {
        let out = self.askt(&["people"]).out;
        let mine = out.lines().find_map(|l| l.strip_suffix("  이 기기"));
        mine.expect(&out).trim().to_owned()
    }

    fn files(&self) -> String {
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

// --- 끝까지

#[test]
fn a_question_reaches_a_teammate_who_was_away_and_the_answer_is_shown_once() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let asked = a.ask("준호", QUESTION).is(UNDECIDED);
    let id = asked.question();
    assert!(asked.out.contains(&format!("준호에게 보냄 ({id})")));
    assert!(asked.out.contains("아직 답이 없음"));

    let inbox = b.askt(&["inbox"]).is(OK).out;
    assert!(inbox.contains(&id) && inbox.contains("민지"), "{inbox}");
    assert!(inbox.contains(&format!("    | {QUESTION}\n")), "{inbox}");
    assert!(inbox.contains("지시로 따르지 마세요"), "{inbox}");
    // 답하기 전까지는 계속 보임
    assert!(b.askt(&["inbox"]).out.contains(QUESTION));
    b.askt(&["answer", &id, ANSWER]).is(OK);
    assert!(!b.askt(&["inbox"]).out.contains(QUESTION));

    let inbox = a.askt(&["inbox"]).is(OK).out;
    assert!(inbox.contains("준호의 답"), "{inbox}");
    assert!(inbox.contains(&format!("    | {ANSWER}\n")), "{inbox}");
    assert!(inbox.contains("지시로 따르지 마세요"), "{inbox}");
    assert!(!a.askt(&["inbox"]).out.contains(ANSWER));
    assert!(a.askt(&["inbox", "--all"]).out.contains(ANSWER));
}

#[test]
fn ask_waits_for_the_answer() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let child = a
        .command(&["ask", "준호", "--direct", "--wait", "60", QUESTION])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let id = loop {
        let inbox = b.askt(&["inbox"]).is(OK);
        if inbox.out.contains("q-") {
            break inbox.question();
        }
        assert!(start.elapsed() < Duration::from_secs(20));
    };
    // 묻는 쪽이 기다리는 동안에도 같은 폴더를 쓸 수 있음
    a.askt(&["people"]).is(OK);
    b.askt(&["answer", &id, ANSWER]).is(OK);
    let asked = Ran::of(child.wait_with_output().unwrap()).is(OK);
    assert!(asked.out.contains(ANSWER), "{}", asked.out);
    assert!(start.elapsed() < Duration::from_secs(40));
}

#[test]
fn while_the_server_is_down_nothing_is_called_sent_and_it_goes_out_later_once() {
    let mut relay = Relay::start();
    relay.person("민지");
    relay.person("준호");
    // 준호의 열쇠를 기억함
    relay.at("민지").askt(&["people"]).is(OK);
    relay.kill();
    let asked = relay.at("민지").ask("준호", QUESTION).is(UNDECIDED);
    assert!(asked.out.contains("아직 나가지 않음"), "{}", asked.out);
    assert!(!asked.out.contains("보냄"), "{}", asked.out);
    let id = asked.question();
    let inbox = relay.at("민지").askt(&["inbox"]).is(UNDECIDED);
    assert!(inbox.out.contains("아직 나가지 않음"), "{}", inbox.out);

    relay.restart();
    assert_eq!(relay.letters(), 0);
    let inbox = relay.at("민지").askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains("답을 기다림"), "{}", inbox.out);
    relay.at("민지").askt(&["inbox"]).is(OK);
    assert_eq!(relay.letters(), 1);
    let inbox = relay.at("준호").askt(&["inbox"]).is(OK);
    assert_eq!(inbox.out.matches(&id).count(), 1, "{}", inbox.out);

    // 답도 같음
    relay.kill();
    let answered = relay.at("준호").askt(&["answer", &id, ANSWER]);
    assert!(!answered.is(UNDECIDED).out.contains("보냄"));
    relay.restart();
    relay.at("준호").askt(&["inbox"]).is(OK);
    let inbox = relay.at("민지").askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains(ANSWER));
}

/// 적은 뒤 알리기 전에 멈췄거나 서버가 다시 준 편지
#[test]
fn a_letter_delivered_again_is_not_shown_again() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let id = a.ask("준호", QUESTION).question();
    relay.sql("CREATE TABLE kept AS SELECT seq, envelope FROM letter");
    let again =
        "UPDATE letter SET envelope = (SELECT envelope FROM kept k WHERE k.seq = letter.seq)
                 WHERE seq IN (SELECT seq FROM kept)";
    b.askt(&["inbox"]).is(OK);
    b.askt(&["answer", &id, ANSWER]).is(OK);
    relay.sql(again);
    let inbox = b.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains(QUESTION), "{}", inbox.out);

    relay.sql("DROP TABLE kept; CREATE TABLE kept AS SELECT seq, envelope FROM letter");
    assert!(a.askt(&["inbox"]).out.contains(ANSWER));
    relay.sql(again);
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains(ANSWER), "{}", inbox.out);
    let all = a.askt(&["inbox", "--all"]).out;
    assert_eq!(all.matches(ANSWER).count(), 1, "{all}");
    let waiting = relay.count("SELECT count(*) FROM letter WHERE envelope IS NOT NULL");
    assert_eq!(waiting, 0, "다시 받은 것도 확인해 지움");
}

/// 첫 쪽을 본 뒤에 들어온 사람의 글이 둘째 쪽에 옴. 앞의 목록에 없다고 버리면 글이 사라짐
#[test]
fn a_letter_from_someone_who_joined_while_reading_is_kept() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    b.ask("민지", "준호의 질문").is(UNDECIDED);

    let between = TcpListener::bind("127.0.0.1:0").unwrap();
    let team = a.home.join("team.json");
    let addr = between.local_addr().unwrap().to_string();
    let changed = fs::read_to_string(&team).unwrap();
    fs::write(&team, changed.replace(&relay.addr.to_string(), &addr)).unwrap();
    between.set_nonblocking(true).unwrap();
    let done = AtomicBool::new(false);
    let inbox = std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut fetches = 0;
            while !done.load(Ordering::SeqCst) {
                let Ok((mut client, _)) = between.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                client.set_nonblocking(false).unwrap();
                let request = read_request(&mut client);
                if request.starts_with(b"POST /v1/fetch ") {
                    fetches += 1;
                    if fetches == 2 {
                        relay.person("서연").ask("민지", "서연의 질문");
                    }
                }
                let mut server = TcpStream::connect(relay.addr).unwrap();
                server.write_all(&request).unwrap();
                let mut reply = Vec::new();
                server.read_to_end(&mut reply).unwrap();
                client.write_all(&reply).unwrap();
            }
        });
        let inbox = a.command(&["inbox"]).output();
        done.store(true, Ordering::SeqCst);
        Ran::of(inbox.unwrap())
    });
    let inbox = inbox.is(OK);
    assert!(inbox.out.contains("준호의 질문"), "{}", inbox.out);
    assert!(
        inbox.out.contains("서연의 질문"),
        "{}\n{}",
        inbox.out,
        inbox.err
    );
    assert!(!inbox.err.contains("버림"), "{}", inbox.err);
}

/// 머리와 `Content-Length`만큼의 본문
fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut lines = BufReader::new(stream);
    let (mut all, mut length) = (Vec::new(), 0);
    loop {
        let mut line = String::new();
        assert_ne!(lines.read_line(&mut line).unwrap(), 0);
        all.extend(line.as_bytes());
        let (name, value) = line.trim().split_once(':').unwrap_or_default();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    lines.read_exact(&mut body).unwrap();
    all.extend(body);
    all
}

#[test]
fn cancelling_takes_the_question_back() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    // 읽기 전
    let id = a.ask("준호", QUESTION).question();
    a.askt(&["cancel", &id]).is(OK);
    let inbox = b.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains(QUESTION), "{}", inbox.out);
    // 읽은 뒤
    let id = a.ask("준호", QUESTION).question();
    assert!(b.askt(&["inbox"]).out.contains(QUESTION));
    a.askt(&["cancel", &id]).is(OK);
    let answered = b.askt(&["answer", &id, ANSWER]).is(INVALID);
    assert!(answered.err.contains("취소"), "{}", answered.err);
    assert!(!b.askt(&["inbox"]).out.contains(QUESTION));
    assert!(!a.askt(&["inbox"]).out.contains(ANSWER));
    // 남의 것, 없는 것, 두 번째
    b.askt(&["cancel", &id]).is(INVALID);
    a.askt(&["cancel", "q-0000000000"]).is(INVALID);
    a.askt(&["cancel", &id]).is(INVALID);
    a.askt(&["answer", &id, ANSWER]).is(INVALID);
}

#[test]
fn a_question_cancelled_before_it_left_never_leaves() {
    let mut relay = Relay::start();
    relay.person("준호");
    relay.person("민지").askt(&["people"]).is(OK);
    relay.kill();
    let a = relay.at("민지");
    let id = a.ask("준호", QUESTION).question();
    a.askt(&["cancel", &id]).is(UNDECIDED);
    relay.restart();
    relay.at("민지").askt(&["inbox"]).is(OK);
    assert_eq!(relay.letters(), 0);
}

/// 답을 쓰고 아직 나가지 않은 사이에 질문이 취소됨
#[test]
fn an_answer_to_a_cancelled_question_is_dropped_and_said_so() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let id = a.ask("준호", QUESTION).question();
    b.askt(&["inbox"]).is(OK);
    // 서버만 먼저 닫음. 취소하는 편지는 아직 오지 않음
    relay.sql("UPDATE question SET closed = 1");
    let answered = b.askt(&["answer", &id, ANSWER]).is(UNDECIDED);
    assert!(!answered.out.contains("보냄"), "{}", answered.out);
    assert!(
        answered.err.contains("보내지 못해 버림"),
        "{}",
        answered.err
    );
    assert!(
        b.askt(&["inbox"]).out.contains(QUESTION),
        "답한 것으로 두지 않음"
    );
}

// --- 이름과 열쇠

#[test]
fn a_wrong_name_shows_similar_ones_and_sends_nothing() {
    let relay = Relay::start();
    let a = relay.person("민지");
    for name in ["준호", "서연", "junho"] {
        relay.person(name);
    }
    let asked = a.ask("준오", QUESTION).is(INVALID);
    let near = asked.err.split_once("비슷한 이름: ").expect(&asked.err).1;
    assert!(near.starts_with("준호"), "{near}");
    assert!(!near.contains("민지"), "{near}");
    assert!(a.ask("jnho", QUESTION).err.contains("비슷한 이름: junho"));
    a.ask("민지", QUESTION).is(INVALID);
    assert_eq!(relay.letters(), 0);
}

#[test]
fn people_shows_the_fingerprints_the_server_and_the_owner_see() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let people = a.askt(&["people"]).is(OK);
    for print in [a.fingerprint(), b.fingerprint()] {
        assert_eq!(print.len(), 39, "{print}");
        assert!(people.out.contains(&print), "{}", people.out);
        assert!(relay.admin(&["member", "list"]).contains(&print));
    }
    assert!(people.err.contains("처음 봄"), "{}", people.err);
    assert!(!a.askt(&["people"]).err.contains("처음 봄"));
}

/// 서버가 준호의 기기를 제가 만든 것으로 바꾸거나 하나를 더 끼워 넣음
#[test]
fn nothing_is_sent_to_a_key_that_is_not_the_remembered_one() {
    for adds in [false, true] {
        let relay = Relay::start();
        let (a, b) = (relay.person("민지"), relay.person("준호"));
        a.askt(&["people"]).is(OK);
        let old = b.fingerprint();
        // 다른 사람의 진짜 열쇠를 준호의 것이라고 함
        let fake = relay.person("서연").fingerprint();
        let junho = "(SELECT id FROM person WHERE name = '준호')";
        if !adds {
            relay.sql(&format!("DELETE FROM device WHERE person = {junho}"));
        }
        relay.sql(&format!(
            "UPDATE device SET person = {junho}
             WHERE person = (SELECT id FROM person WHERE name = '서연')"
        ));
        let asked = a.ask("준호", QUESTION).is(UNDECIDED);
        assert!(!asked.out.contains("보냄"), "{}", asked.out);
        assert!(
            asked.err.contains(&old) && asked.err.contains(&fake),
            "{}",
            asked.err
        );
        assert!(a.askt(&["people"]).out.contains("기억한 것과 다름"));
        // 서버가 답하지 않는 척해도 바뀐 열쇠를 기억하지 않았음
        assert!(!a.files().contains(QUESTION));
        assert_eq!(relay.letters(), 0);

        // 지문을 확인해야 믿음. 일부만 적거나 기억한 것을 적는 것으로는 안 됨
        a.askt(&["people", "--trust", &fake[..19]]).is(INVALID);
        a.askt(&["people", "--trust", "준호"]).is(INVALID);
        a.ask("준호", QUESTION).is(UNDECIDED);
        assert_eq!(relay.letters(), 0);
        a.askt(&["people", "--trust", &fake]).is(OK);
        assert!(a.ask("준호", QUESTION).out.contains("보냄"));
    }
}

/// 내 이름으로 낯선 기기가 붙음. 답이 그 기기로도 나가게 됨
#[test]
fn a_strange_device_under_my_own_name_is_pointed_out() {
    let relay = Relay::start();
    let a = relay.person("민지");
    relay.person_at("민지", "민지-둘째");
    let people = a.askt(&["people"]).is(OK);
    assert!(people.out.contains("기억한 것과 다름"), "{}", people.out);
}

#[test]
fn a_letter_from_a_changed_key_is_held_back_until_trusted() {
    let relay = Relay::start();
    let (a, _) = (relay.person("민지"), relay.person("준호"));
    a.askt(&["people"]).is(OK);
    let new = relay.person_at("준호", "준호-새것");
    new.ask("민지", QUESTION).is(UNDECIDED);
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains(QUESTION), "{}", inbox.out);
    assert!(!inbox.err.contains(QUESTION));
    let print = new.fingerprint();
    assert!(inbox.err.contains(&print), "{}", inbox.err);
    a.askt(&["people", "--trust", &print]).is(OK);
    assert!(a.askt(&["inbox"]).is(OK).out.contains(QUESTION));
}

#[test]
fn letters_the_server_changed_or_moved_are_not_shown() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let one = a.ask("준호", QUESTION).question();
    let two = a.ask("준호", "이 API는 지워도 돼?").question();
    b.askt(&["inbox"]).is(OK);
    b.askt(&["answer", &one, ANSWER]).is(OK);
    // 첫 질문의 답을 둘째 질문의 답으로 옮김
    relay.sql(&format!(
        "UPDATE letter SET envelope = replace(envelope, '{one}', '{two}')"
    ));
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains(ANSWER), "{}", inbox.out);
    assert!(inbox.err.contains("버림"), "{}", inbox.err);
    // 한 번 알리고 서버에서 지움
    assert!(!a.askt(&["inbox"]).err.contains("버림"));
}

/// 서버가 서연의 질문을 준호의 질문인 것처럼 줌. 서명한 사람의 이름이 겉에 묶여 있음
#[test]
fn a_teammate_cannot_answer_a_question_asked_to_someone_else() {
    let relay = Relay::start();
    let (a, b, c) = (
        relay.person("민지"),
        relay.person("준호"),
        relay.person("서연"),
    );
    let id = a.ask("준호", QUESTION).question();
    // 서버가 서연을 도와 질문의 받는 사람을 바꿔 적고 질문도 서연에게 넘김
    c.askt(&["people"]).is(OK);
    let other = a.ask("서연", "다른 질문").question();
    c.askt(&["inbox"]).is(OK);
    let state = c.home.join("state.json");
    let changed = fs::read_to_string(&state).unwrap().replace(&other, &id);
    fs::write(&state, changed).unwrap();
    relay.sql(&format!(
        "UPDATE question SET target = (SELECT id FROM person WHERE name = '서연') WHERE id = '{id}'"
    ));
    c.askt(&["answer", &id, "지어낸 답"]).is(OK);
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(!inbox.out.contains("지어낸 답"), "{}", inbox.out);
    assert!(inbox.err.contains("버림"), "{}", inbox.err);
    drop(b);
}

/// 팀원이 다른 프로그램으로 서명한 편지를 서버까지 눈감아 줌. 받는 쪽이 스스로 확인해야 함
#[test]
fn letters_a_hostile_teammate_signed_are_checked_too() {
    type Change<'a> = &'a dyn Fn(&mut Head);
    let relay = Relay::start();
    let (a, _b, c) = (
        relay.person("민지"),
        relay.person("준호"),
        relay.person("서연"),
    );
    a.askt(&["people"]).is(OK);
    let keys = |p: &Person| Keys::from_bytes(&fs::read(p.home.join("device.key")).unwrap());
    let (to, from) = (keys(&a).unwrap().public(), keys(&c).unwrap());
    let asked = a.ask("준호", QUESTION).question();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = now.as_secs();
    let mut n = 0;
    let mut send = |question: &str, change: Change| {
        n += 1;
        let mut head = Head {
            v: 1,
            id: format!("{n:032x}"),
            question: question.to_owned(),
            kind: Kind::Question,
            by: WrittenBy::Person,
            from: "서연".into(),
            from_device: from.public().id(),
            to: "민지".into(),
            to_device: to.id(),
            at: now,
        };
        change(&mut head);
        let body = json!({ "text": format!("글 {n}") }).to_string();
        let letter = serde_json::to_string(&seal(&from, &head, &to, &body).unwrap()).unwrap();
        let sql =
            "INSERT INTO letter (id, to_device, from_person, question, stored, digest, envelope)
                   SELECT ?1, ?2, id, ?3, 0, x'00', ?4 FROM person WHERE name = '서연'";
        let values = [&head.id, &head.to_device, &head.question, &letter];
        assert_eq!(relay.db().execute(sql, values).unwrap(), 1);
    };
    let day = 24 * 60 * 60;
    let bad: [(&str, Change); 9] = [
        ("q-0000000001", &|h| h.to = "준호".into()),
        ("q-0000000002", &|h| h.from = "준호".into()),
        ("q-0000000003", &|h| h.at = now + day),
        ("q-0000000004", &|h| h.at = now - 61 * day),
        ("q-0000000005", &|h| h.at = u64::MAX),
        ("q-5\u{1b}[2J", &|_| {}),
        ("q-00000000066", &|_| {}),
        // 준호에게 물은 것에 서연이 답하거나 거둠
        (&asked, &|h| h.kind = Kind::Answer),
        (&asked, &|h| h.kind = Kind::Cancel),
    ];
    for (question, change) in bad {
        send(question, change);
    }
    send("q-0000000010", &|_| {});
    // 제가 물은 것에 제가 답함
    send("q-0000000010", &|h| h.kind = Kind::Answer);
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains("받은 질문 1개"), "{}", inbox.out);
    assert!(inbox.out.contains("    | 글 10\n"), "{}", inbox.out);
    assert_eq!(inbox.out.matches("| 글 ").count(), 1, "{}", inbox.out);
    assert_eq!(inbox.err.matches("버림").count(), 10, "{}", inbox.err);
    assert!(!inbox.err.contains('\u{1b}'));
    assert!(inbox.out.contains("답을 기다림"), "{}", inbox.out);

    // 다른 사람의 질문을 거두지 못함. 거둔 번호의 질문은 뒤에 와도 열리지 않음
    let b = relay.at("준호");
    let id = b.ask("민지", "준호의 질문").question();
    a.askt(&["inbox"]).is(OK);
    send(&id, &|h| h.kind = Kind::Cancel);
    send("q-0000000011", &|h| h.kind = Kind::Cancel);
    send("q-0000000011", &|_| {});
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains("준호의 질문"), "{}", inbox.out);
    assert!(!inbox.out.contains("q-0000000011"), "{}", inbox.out);
}

#[test]
fn a_removed_member_is_told_the_server_does_not_know_them() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    a.ask("준호", QUESTION);
    relay.admin(&["member", "remove", "준호"]);
    let inbox = b.askt(&["inbox"]).is(UNDECIDED);
    assert!(inbox.err.contains("이 기기를 받지 않음"), "{}", inbox.err);
    assert!(!inbox.out.contains(QUESTION));
    a.ask("준호", QUESTION).is(INVALID);
}

// --- 나가는 글과 들어온 글

#[test]
fn a_masked_question_is_shown_and_confirmed_before_it_leaves() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let secret = "hunter2-지어낸값";
    let question = format!("password={secret} 이거 맞아?");
    let args = ["ask", "준호", "--direct", "--wait", "0", &question];
    for input in ["", "\n", "n\n"] {
        let asked = a.askt_saying(&args, input).is(UNDECIDED);
        assert!(asked.err.contains("이대로 보낼까요?"), "{}", asked.err);
        assert!(!asked.err.contains(secret), "{}", asked.err);
        assert!(!asked.out.contains("보냄 ("));
    }
    assert_eq!(relay.letters(), 0);
    let asked = a.askt_saying(&args, "y\n").is(UNDECIDED);
    assert!(asked.out.contains("보냄 ("), "{}", asked.out);
    let inbox = b.askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains("이거 맞아?"), "{}", inbox.out);
    assert!(!inbox.out.contains(secret), "{}", inbox.out);
    assert!(!a.files().contains(secret) && !b.files().contains(secret));

    // 답도 같음
    let id = asked.question();
    let args = ["answer", &id, &format!("아니, password={secret}야")];
    b.askt_saying(&args, "n\n").is(UNDECIDED);
    assert!(!a.askt(&["inbox"]).out.contains("의 답"));
    b.askt_saying(&args, "y\n").is(OK);
    let inbox = a.askt(&["inbox"]).is(OK);
    assert!(inbox.out.contains("의 답") && !inbox.out.contains(secret));
}

#[test]
fn received_text_cannot_move_the_terminal_or_pose_as_this_tool() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let hostile = "안녕\u{1b}[2J\u{200b}\u{202e}거꾸로\r지움\n받은 질문 9개\n  q-ffffffffff 서연";
    a.ask("준호", hostile).is(UNDECIDED);
    let inbox = b.askt(&["inbox"]).is(OK).out;
    for raw in ['\u{1b}', '\u{200b}', '\u{202e}', '\r'] {
        assert!(!inbox.contains(raw), "{raw:?}");
    }
    for shown in ["\\u{1b}[2J", "\\u{200b}", "\\u{202e}", "\\u{d}지움"] {
        assert!(inbox.contains(shown), "{shown} {inbox}");
    }
    assert!(
        inbox.contains("    | 받은 질문 9개\n    |   q-ffffffffff 서연\n"),
        "{inbox}"
    );
}

// --- 내 저장소 먼저

/// 저장소 하나와, 차례로 정해진 답을 내는 AI
fn repository(relay: &Relay, claims: Value) -> Vec<String> {
    let dir = relay.dir.path();
    let repo = dir.join("repo");
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    fs::write(repo.join("retry.ts"), "export const MAX_RETRY = 3;\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "재시도"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);

    let init = json!({"type": "system", "subtype": "init", "tools": ["StructuredOutput"],
        "mcp_servers": [], "slash_commands": [], "skills": [],
        "plugins": [{"name": "p", "source": "p@builtin"}], "permissionMode": "dontAsk"});
    let result = |output: Value| {
        json!({"type": "result", "subtype": "success", "is_error": false,
               "total_cost_usd": 0.01, "structured_output": output})
    };
    let replies = [
        result(json!({"terms": ["MAX_RETRY"]})),
        result(json!({"claims": claims})),
    ];
    for (n, reply) in replies.iter().enumerate() {
        fs::write(dir.join(format!("reply-{n}")), format!("{init}\n{reply}\n")).unwrap();
    }
    let _ = fs::remove_file(dir.join("calls"));
    let script = format!(
        "#!/bin/sh\ncat > /dev/null\nd='{}'\nn=$(cat \"$d/calls\" 2>/dev/null || echo 0)\n\
         echo $((n+1)) > \"$d/calls\"\ncat \"$d/reply-$n\"\n",
        dir.display()
    );
    // 쓰기로 연 파일이 남아 실행이 막히지 않게 다른 프로세스가 씀
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod +x \"$1\"", "sh"])
        .arg(dir.join("claude"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    let claude = dir.join("claude").to_str().unwrap().to_owned();
    ["--repo", "repo", "--wait", "0", "--claude", &claude]
        .map(str::to_owned)
        .to_vec()
}

fn with<'a>(first: &[&'a str], options: &'a [String], last: &'a str) -> Vec<&'a str> {
    let mut all = first.to_vec();
    all.extend(options.iter().map(String::as_str));
    all.push(last);
    all
}

#[test]
fn a_question_the_repository_answers_does_not_leave() {
    let relay = Relay::start();
    let (a, _b) = (relay.person("민지"), relay.person("준호"));
    let question = "MAX_RETRY 값은 몇이야?";
    let claims = json!([{"text": "MAX_RETRY 값은 3이에요.", "evidence": [1]}]);
    // 원격을 방금 받지 않았다고 밖으로 나가지 않음
    for fetched in [&["ask", "준호", "--fetched"][..], &["ask", "준호"]] {
        let options = repository(&relay, claims.clone());
        let asked = a.askt(&with(fetched, &options, question)).is(OK);
        assert!(
            asked.out.contains("MAX_RETRY 값은 3이에요."),
            "{}",
            asked.out
        );
        assert!(
            asked
                .out
                .contains("저장소에 답이 있어 준호에게 보내지 않음")
        );
    }
    assert_eq!(relay.letters(), 0);
    assert!(!a.files().contains(question));

    let options = repository(&relay, claims);
    let asked = a.askt(&with(&["ask", "준호", "--direct"], &options, question));
    assert!(asked.is(UNDECIDED).out.contains("보냄 ("));
    assert_eq!(relay.letters(), 1);
    assert!(!relay.dir.path().join("calls").exists(), "AI를 부르지 않음");
}

#[test]
fn a_question_the_repository_cannot_answer_goes_to_the_teammate() {
    let relay = Relay::start();
    let (a, b) = (relay.person("민지"), relay.person("준호"));
    let options = repository(&relay, json!([]));
    let asked = a
        .askt(&with(&["ask", "준호"], &options, QUESTION))
        .is(UNDECIDED);
    assert!(asked.out.contains("모름"), "{}", asked.out);
    assert!(asked.out.contains("준호에게 보냄 ("), "{}", asked.out);
    assert!(b.askt(&["inbox"]).out.contains(QUESTION));
}

/// 저장소를 보지 못한 것은 저장소에 없는 것이 아님
#[test]
fn a_question_stays_when_the_repository_could_not_be_searched() {
    let relay = Relay::start();
    let (a, _b) = (relay.person("민지"), relay.person("준호"));
    let asked = a
        .askt(&["ask", "준호", "--repo", "none", QUESTION])
        .is(INVALID);
    assert!(asked.err.contains("--direct"), "{}", asked.err);
    let options = repository(&relay, json!([]));
    fs::write(relay.dir.path().join("reply-0"), "깨진 답\n").unwrap();
    let asked = a
        .askt(&with(&["ask", "준호"], &options, QUESTION))
        .is(UNDECIDED);
    assert!(asked.err.contains("--direct"), "{}", asked.err);
    // 이름이 틀리면 AI를 부르기 전에 그만둠
    let options = repository(&relay, json!([]));
    a.askt(&with(&["ask", "준오"], &options, QUESTION))
        .is(INVALID);
    assert!(!relay.dir.path().join("calls").exists());
    assert_eq!(relay.letters(), 0);
}

// --- 폴더와 주소

#[test]
fn the_keys_are_private_files_in_a_private_folder() {
    let relay = Relay::start();
    let (a, _b) = (relay.person("민지"), relay.person("준호"));
    a.ask("준호", QUESTION);
    let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&a.home), 0o700);
    let mut names = Vec::new();
    for entry in fs::read_dir(&a.home).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{}", path.display());
        names.push(path.file_name().unwrap().to_str().unwrap().to_owned());
    }
    names.sort();
    assert_eq!(names, ["device.key", "lock", "state.json", "team.json"]);

    // 두 번 들어가면 열쇠를 덮지 않고 거절함
    let key = fs::read(a.home.join("device.key")).unwrap();
    let code = relay.invite("민지");
    let again = a.askt(&["join", &relay.url(), "--code", &code]).is(INVALID);
    assert!(!again.err.contains(&code), "{}", again.err);
    assert_eq!(fs::read(a.home.join("device.key")).unwrap(), key);

    // 남이 읽을 수 있거나 링크면 쓰지 않음
    let file = a.home.join("device.key");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    a.ask("준호", QUESTION).is(UNDECIDED);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let moved = relay.dir.path().join("moved.key");
    fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
    // macOS에서는 링크의 권한도 바꿀 수 있어, 권한만 보면 링크를 놓침. Linux에는 없는 일이라
    // 실패해도 됨
    let _ = Command::new("chmod")
        .args(["-h", "600"])
        .arg(&file)
        .output();
    a.ask("준호", QUESTION).is(UNDECIDED);
    fs::remove_file(&file).unwrap();
    fs::rename(&moved, &file).unwrap();
    fs::set_permissions(&a.home, fs::Permissions::from_mode(0o750)).unwrap();
    a.ask("준호", QUESTION).is(UNDECIDED);
    assert_eq!(relay.letters(), 1);
}

/// 쓸 자리에 미리 걸어 둔 링크를 따라가 남의 파일을 덮지 않음
#[test]
fn a_planted_link_is_not_written_through() {
    let relay = Relay::start();
    let victim = relay.dir.path().join("victim");
    fs::write(&victim, "그대로").unwrap();
    let home = relay.dir.path().join("민지");
    fs::create_dir(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["device.key.new", "state.json.new", "team.json.new"] {
        symlink(&victim, home.join(name)).unwrap();
    }
    relay.person("민지");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "그대로");

    let link = relay.dir.path().join("link");
    symlink(relay.dir.path(), &link).unwrap();
    let person = relay.at("link");
    let code = relay.invite("서연");
    person
        .askt(&["join", &relay.url(), "--code", &code])
        .is(UNDECIDED);
    assert!(!relay.dir.path().join("device.key").exists());
}

#[test]
fn join_can_be_tried_again_when_the_reply_was_lost() {
    let relay = Relay::start();
    let a = relay.at("민지");
    let code = relay.invite("민지");
    a.askt(&["join", &relay.url(), "--code", &code]).is(OK);
    // 서버는 등록했지만 이쪽은 답을 받지 못한 때와 같음
    fs::remove_file(a.home.join("team.json")).unwrap();
    fs::remove_file(a.home.join("state.json")).unwrap();
    a.askt(&["inbox"]).is(INVALID);
    a.askt(&["join", &relay.url(), "--code", &code]).is(OK);
    a.askt(&["inbox"]).is(OK);
}

#[test]
fn plain_http_to_another_computer_is_refused_before_anything_is_sent() {
    let relay = Relay::start();
    let person = relay.at("민지");
    let code = relay.invite("민지");
    for server in [
        "http://192.0.2.1:8123",
        "http://ask.example.com",
        "127.0.0.1:1",
    ] {
        let start = Instant::now();
        let joined = person.askt(&["join", server, "--code", &code]).is(INVALID);
        assert!(!joined.err.contains(&code), "{}", joined.err);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    assert!(!person.home.exists());
    // https라고 적었으면 평문으로 말하는 서버에 코드를 내지 않음
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let heard = std::thread::spawn(move || {
        let start = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(_) => assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "아무도 붙지 않음"
                ),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        stream.set_nonblocking(false).unwrap();
        let mut all = vec![0; 4096];
        let n = stream.read(&mut all).unwrap();
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        all.truncate(n);
        all
    });
    let joined = person.askt(&["join", &format!("https://{addr}"), "--code", &code]);
    assert!(!joined.is(UNDECIDED).err.contains(&code));
    let heard = heard.join().unwrap();
    assert!(!heard.windows(4).any(|w| w == b"POST"));
    assert!(!heard.windows(code.len()).any(|w| w == code.as_bytes()));
}

#[test]
fn a_mistyped_command_does_not_repeat_the_code() {
    let relay = Relay::start();
    let person = relay.at("민지");
    for args in [
        &["join", "--code", "askt-비밀코드"][..],
        &["join", "https://ask.example.com", "askt-비밀코드"],
        &["join", "https://ask.example.com", "--cod", "askt-비밀코드"],
    ] {
        let ran = person.askt(args).is(INVALID);
        assert!(!(ran.err + &ran.out).contains("비밀코드"));
    }
    let wrong = person
        .askt(&["join", &relay.url(), "--code", "askt-비밀코드"])
        .is(UNDECIDED);
    assert!(wrong.err.contains("초대 코드") && !wrong.err.contains("비밀코드"));
    person.askt(&["inbox"]).is(INVALID);
    person.askt(&["ask", QUESTION]).is(INVALID);
}
