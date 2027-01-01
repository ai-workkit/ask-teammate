//! 진짜 `askt-server` 프로세스에 대고 전달, 거절, 상한, 보관을 시험함.
//! 임시 폴더와 빈 포트만 쓰고 이름과 글은 지어낸 것임

use askt_proto::WrittenBy;
use askt_proto::relay::{
    ACK, Ack, CLOCK_SECONDS, FETCH, Fetch, Fetched, Head, JOIN, Join, Joined, KEEP_SECONDS, Kind,
    Letter, MAX_BODY, MAX_LETTER, PEOPLE, People, Refused, SEND, Send,
};
use askt_seal::{Keys, open, seal, sign_request};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const QUESTION: &str = "재시도를 왜 3번으로 뒀어? 표식-가나다-7141";
const ANSWER: &str = "결제사가 1분에 3번까지만 받아서야. 표식-라마바-9020";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn id() -> String {
    askt_seal::hex(&askt_seal::random::<16>().unwrap())
}

fn question_id() -> String {
    format!("q-{}", askt_seal::hex(&askt_seal::random::<5>().unwrap()))
}

fn askt_server(args: &[&str], data: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_askt-server"))
        .args(args)
        .arg("--data")
        .arg(data)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// 떠서는 안 되는 `serve`. 떠 버리면 기다리지 않고 끔
fn serve_exit(data: &Path, listen: &[&str]) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_askt-server"))
        .arg("serve")
        .args(listen)
        .arg("--data")
        .arg(data)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&[&out.stdout[..], &out.stderr[..]].concat()).into_owned()
}

struct Server {
    dir: tempfile::TempDir,
    child: Child,
    addr: SocketAddr,
    /// 지금까지 서버 프로세스들이 낸 글이 모두 쌓이는 파일
    log: PathBuf,
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let made = askt_server(&["init"], &data);
        assert!(made.status.success(), "{}", text(&made));
        let log = dir.path().join("log");
        let (child, addr) = serve(&data, &log);
        Self {
            dir,
            child,
            addr,
            log,
        }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    /// `SIGKILL`. 정리할 틈을 주지 않음
    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    fn restart(&mut self) {
        (self.child, self.addr) = serve(&self.data(), &self.log);
    }

    fn admin(&self, args: &[&str]) -> Output {
        askt_server(args, &self.data())
    }

    fn invite(&self, name: &str) -> String {
        let out = self.admin(&["invite", name]);
        assert!(out.status.success(), "{}", text(&out));
        let out = String::from_utf8(out.stdout).unwrap();
        out.split_whitespace()
            .find(|word| word.starts_with("askt-"))
            .expect("초대 코드")
            .to_owned()
    }

    fn member(&self, name: &str) -> Member {
        let code = self.invite(name);
        let keys = Keys::generate().unwrap();
        let joined: Joined = self.join(&keys, &code).unwrap();
        assert_eq!(joined.name, name);
        Member {
            name: name.to_owned(),
            keys,
        }
    }

    fn join(&self, keys: &Keys, code: &str) -> Result<Joined, Refused> {
        let join = Join {
            code: code.to_owned(),
            device: keys.public().wire(),
        };
        self.call(keys, JOIN, &join)
    }

    fn call<T: DeserializeOwned>(
        &self,
        keys: &Keys,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, Refused> {
        let body = serde_json::to_vec(body).unwrap();
        let auth = sign_request(keys, path, &body, now()).unwrap();
        answer(post(self.addr, path, Some(&auth), &body).unwrap())
    }

    /// 편지를 봉해 보냄
    fn send(&self, letters: Vec<Letter>) -> impl FnOnce(&Member) -> Result<(), Refused> {
        let addr = self.addr;
        move |m: &Member| {
            let body = serde_json::to_vec(&Send { letters }).unwrap();
            let auth = sign_request(&m.keys, SEND, &body, now()).unwrap();
            answer::<serde_json::Value>(post(addr, SEND, Some(&auth), &body).unwrap()).map(|_| ())
        }
    }

    /// 아직 확인하지 않은 편지를 끝까지 받아 읽음
    fn read(&self, to: &Member, from: &Member) -> Vec<(Head, String)> {
        self.fetch(to)
            .iter()
            .map(|letter| open(&to.keys, letter, &from.keys.public()).unwrap())
            .collect()
    }

    fn fetch(&self, to: &Member) -> Vec<Letter> {
        let mut all = Vec::new();
        let mut after = 0;
        loop {
            let got: Fetched = self.call(&to.keys, FETCH, &Fetch { after }).unwrap();
            let Some(last) = got.letters.last() else {
                return all;
            };
            after = last.seq;
            all.extend(got.letters.into_iter().map(|s| s.letter));
        }
    }

    fn ack(&self, by: &Member, ids: &[&str]) {
        let ids = ids.iter().map(|id| (*id).to_owned()).collect();
        self.call::<serde_json::Value>(&by.keys, ACK, &Ack { ids })
            .unwrap();
    }

    fn sql(&self, sql: &str) -> Vec<String> {
        let db = rusqlite::Connection::open(self.data().join("relay.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let mut statement = db.prepare(sql).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|n| Ok(format!("{:?}", row.get_ref(n)?)))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|cells| cells.join(" "))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(data: &Path, log: &Path) -> (Child, SocketAddr) {
    let log = std::fs::File::options()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_askt-server"))
        .arg("serve")
        .arg("--data")
        .arg(data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log.try_clone().unwrap())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    (&log).write_all(line.as_bytes()).unwrap();
    let addr = line
        .trim()
        .rsplit_once("http://")
        .unwrap_or_else(|| panic!("주소를 내지 않음: {line:?}"))
        .1
        .parse()
        .unwrap();
    (child, addr)
}

struct Member {
    name: String,
    keys: Keys,
}

struct Written {
    id: String,
    question: String,
    kind: Kind,
    by: WrittenBy,
    at: u64,
    text: String,
}

fn ask(question: &str) -> Written {
    Written {
        id: id(),
        question: question.to_owned(),
        kind: Kind::Question,
        by: WrittenBy::Person,
        at: now(),
        text: QUESTION.to_owned(),
    }
}

fn reply(question: &str) -> Written {
    Written {
        kind: Kind::Answer,
        text: ANSWER.to_owned(),
        ..ask(question)
    }
}

fn cancel(question: &str) -> Written {
    Written {
        kind: Kind::Cancel,
        text: String::new(),
        ..ask(question)
    }
}

impl Member {
    fn letter(&self, to: &Member, w: &Written) -> Letter {
        let to_device = to.keys.public();
        let head = Head {
            v: 1,
            id: w.id.clone(),
            question: w.question.clone(),
            kind: w.kind.clone(),
            by: w.by.clone(),
            from: self.name.clone(),
            from_device: self.keys.public().id(),
            to: to.name.clone(),
            to_device: to_device.id(),
            at: w.at,
        };
        seal(&self.keys, &head, &to_device, &w.text).unwrap()
    }
}

fn answer<T: DeserializeOwned>((status, body): (u16, Vec<u8>)) -> Result<T, Refused> {
    if status == 200 {
        Ok(serde_json::from_slice(&body).unwrap())
    } else {
        Err(serde_json::from_slice(&body)
            .unwrap_or_else(|_| panic!("{status} {}", String::from_utf8_lossy(&body))))
    }
}

fn request(path: &str, auth: Option<&str>, body: &[u8]) -> Vec<u8> {
    let auth = auth
        .map(|a| format!("Authorization: {a}\r\n"))
        .unwrap_or_default();
    let mut out = format!(
        "POST {path} HTTP/1.1\r\nHost: relay\r\nContent-Length: {}\r\n{auth}\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn post(
    addr: SocketAddr,
    path: &str,
    auth: Option<&str>,
    body: &[u8],
) -> std::io::Result<(u16, Vec<u8>)> {
    raw(addr, &request(path, auth, body))
}

fn raw(addr: SocketAddr, bytes: &[u8]) -> std::io::Result<(u16, Vec<u8>)> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    // 서버가 다 읽기 전에 거절하고 닫을 수 있음
    let _ = stream.write_all(bytes);
    let mut all = Vec::new();
    let read = stream.read_to_end(&mut all);
    let end = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            read.err()
                .unwrap_or_else(|| std::io::ErrorKind::UnexpectedEof.into())
        })?;
    let head = String::from_utf8_lossy(&all[..end]).into_owned();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Ok((status, all[end + 4..].to_vec()))
}

fn why<T>(result: Result<T, Refused>) -> String {
    match result {
        Ok(_) => "받음".into(),
        Err(refused) => refused.error.as_str().to_owned(),
    }
}

// --- 전달

#[test]
fn a_question_waits_for_the_recipient_and_the_answer_comes_back() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let q = question_id();
    let asked = ask(&q);
    s.send(vec![a.letter(&b, &asked)])(&a).unwrap();

    let got = s.read(&b, &a);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, QUESTION);
    assert_eq!(got[0].0.question, q);
    // 확인하기 전에는 다시 줌
    assert_eq!(s.read(&b, &a), got);
    s.ack(&b, &[&asked.id]);
    assert_eq!(s.read(&b, &a), []);

    s.send(vec![b.letter(&a, &reply(&q))])(&b).unwrap();
    assert_eq!(s.read(&a, &b)[0].1, ANSWER);
    assert_eq!(s.fetch(&b), []);
}

#[test]
fn every_device_of_a_person_gets_its_own_copy() {
    let s = Server::start();
    let a = s.member("민지");
    let laptop = s.member("준호");
    let desktop = s.member("준호");
    let people: People = s.call(&a.keys, PEOPLE, &()).unwrap();
    let devices = |name| {
        let person = people.people.iter().find(|p| p.name == name).unwrap();
        person.devices.len()
    };
    assert_eq!((devices("민지"), devices("준호")), (1, 2));

    let w = ask(&question_id());
    s.send(vec![a.letter(&laptop, &w), a.letter(&desktop, &w)])(&a).unwrap();
    s.ack(&laptop, &[&w.id]);
    assert_eq!(s.read(&laptop, &a), []);
    assert_eq!(s.read(&desktop, &a)[0].1, QUESTION);
}

#[test]
fn the_same_letter_sent_twice_is_kept_once_even_after_it_was_read() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let w = ask(&question_id());
    let letter = a.letter(&b, &w);
    for _ in 0..2 {
        s.send(vec![letter.clone()])(&a).unwrap();
    }
    assert_eq!(s.fetch(&b).len(), 1);
    s.ack(&b, &[&w.id]);
    s.send(vec![letter.clone()])(&a).unwrap();
    assert_eq!(s.fetch(&b), []);
    // 같은 번호로 다른 글을 보내지 못함
    assert_eq!(why(s.send(vec![a.letter(&b, &w)])(&a)), "invalid");
    assert_eq!(
        s.sql("SELECT count(*) FROM audit WHERE action = 'question'"),
        ["Integer(1)"]
    );
}

#[test]
fn many_letters_come_in_order() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let q = question_id();
    s.send(vec![a.letter(&b, &ask(&q))])(&a).unwrap();
    // 한 번에 다 오지 않는 크기
    let long = "가".repeat(5000);
    for n in 0..60 {
        let w = Written {
            text: format!("{n} {long}"),
            ..reply(&q)
        };
        s.send(vec![b.letter(&a, &w)])(&b).unwrap();
    }
    let numbers: Vec<String> = s
        .read(&a, &b)
        .iter()
        .map(|(_, t)| t.split(' ').next().unwrap().to_owned())
        .collect();
    let expected: Vec<String> = (0..60).map(|n| n.to_string()).collect();
    assert_eq!(numbers, expected);
}

// --- 서버가 죽었을 때

/// 본문을 반만 보낸 때와, 저장했지만 답을 받지 못한 때
#[test]
fn killing_the_server_around_a_send_neither_loses_nor_repeats_the_letter() {
    let mut s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let w = ask(&question_id());
    let letter = a.letter(&b, &w);
    let body = serde_json::to_vec(&Send {
        letters: vec![letter.clone()],
    })
    .unwrap();

    let auth = sign_request(&a.keys, SEND, &body, now()).unwrap();
    let bytes = request(SEND, Some(&auth), &body);
    let mut half = TcpStream::connect(s.addr).unwrap();
    half.write_all(&bytes[..bytes.len() / 2]).unwrap();
    s.kill();
    s.restart();
    assert_eq!(s.fetch(&b), [], "반만 온 글");

    let mut whole = TcpStream::connect(s.addr).unwrap();
    whole.write_all(&bytes).unwrap();
    let start = Instant::now();
    while s.sql("SELECT id FROM letter").is_empty() {
        assert!(start.elapsed() < Duration::from_secs(10));
    }
    s.kill();
    s.restart();
    assert_eq!(s.read(&b, &a).len(), 1, "저장한 글");
    // 답을 받지 못한 쪽은 같은 편지를 다시 보냄
    s.send(vec![letter])(&a).unwrap();
    assert_eq!(s.read(&b, &a).len(), 1, "두 번 보낸 글");
}

/// 「받음」이라고 답한 바로 뒤에 죽어도 그 글이 있음
#[test]
fn a_letter_the_server_accepted_survives_a_kill() {
    let mut s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    for n in 1..=15 {
        s.send(vec![a.letter(&b, &ask(&question_id()))])(&a).unwrap();
        s.kill();
        s.restart();
        assert_eq!(s.fetch(&b).len(), n);
    }
}

/// 여러 글을 보내는 아무 때나 죽임. 답을 받은 글은 남고, 모두 다시 보내도 한 번씩만 있음
#[test]
fn killing_the_server_at_any_moment_keeps_each_letter_once() {
    let mut s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let mut letters: Vec<(String, Letter)> = Vec::new();
    for round in 0..6u64 {
        let fresh: Vec<(String, Letter)> = (0..8)
            .map(|_| {
                let w = ask(&question_id());
                (w.id.clone(), a.letter(&b, &w))
            })
            .collect();
        let addr = s.addr;
        let accepted = std::thread::scope(|scope| {
            let senders: Vec<_> = fresh
                .iter()
                .map(|(id, letter)| {
                    let a = &a;
                    scope.spawn(move || {
                        let body = serde_json::to_vec(&Send {
                            letters: vec![letter.clone()],
                        })
                        .unwrap();
                        let auth = sign_request(&a.keys, SEND, &body, now()).unwrap();
                        let reply = post(addr, SEND, Some(&auth), &body);
                        reply
                            .is_ok_and(|(status, _)| status == 200)
                            .then(|| id.clone())
                    })
                })
                .collect();
            std::thread::sleep(Duration::from_millis(round * 4));
            s.kill();
            let ids: Vec<String> = senders
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect();
            ids
        });
        s.restart();
        let there: Vec<String> = s.read(&b, &a).into_iter().map(|(h, _)| h.id).collect();
        for id in &accepted {
            assert!(there.contains(id), "받았다고 한 글이 없음");
        }
        letters.extend(fresh);
        for (_, letter) in &letters {
            s.send(vec![letter.clone()])(&a).unwrap();
        }
        let mut there: Vec<String> = s.read(&b, &a).into_iter().map(|(h, _)| h.id).collect();
        let mut sent: Vec<String> = letters.iter().map(|(id, _)| id.clone()).collect();
        there.sort();
        sent.sort();
        assert_eq!(there, sent, "{round}");
    }
}

// --- 서버가 읽지 못하는 것

#[test]
fn nothing_the_server_keeps_or_logs_has_the_text_or_the_invite_code() {
    let mut s = Server::start();
    let code = s.invite("민지");
    let a = Member {
        name: "민지".into(),
        keys: Keys::generate().unwrap(),
    };
    s.join(&a.keys, &code).unwrap();
    let unused = s.invite("서연");
    let b = s.member("준호");
    let q = question_id();
    let asked = ask(&q);
    s.send(vec![a.letter(&b, &asked)])(&a).unwrap();
    s.send(vec![b.letter(&a, &reply(&q))])(&b).unwrap();
    let wrong = "askt-틀린코드";
    assert_eq!(why(s.join(&Keys::generate().unwrap(), wrong)), "invite");
    // 쓰는 도중의 파일도 봄
    let mut files = everything(s.dir.path());
    s.kill();
    files.extend(everything(s.dir.path()));
    assert!(files.iter().any(|(p, _)| p.ends_with("relay.db")));
    assert!(
        files
            .iter()
            .any(|(p, b)| p.ends_with("log") && !b.is_empty())
    );
    for (path, bytes) in files {
        // 코드는 일부만 남아도 안 됨
        for secret in [
            QUESTION,
            ANSWER,
            "표식-",
            &code[5..15],
            &unused[5..15],
            wrong,
        ] {
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{}에 {secret}", path.display());
        }
    }
}

fn everything(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(everything(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push((path, bytes));
        }
    }
    out
}

/// 감사 기록은 누가, 누구에게, 언제, 무슨 종류인지만
#[test]
fn the_audit_says_who_to_whom_and_when() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let q = question_id();
    s.send(vec![a.letter(&b, &ask(&q))])(&a).unwrap();
    s.admin(&["member", "remove", "준호"]);
    let columns = s.sql("SELECT name FROM pragma_table_info('audit')");
    assert_eq!(columns.len(), 4, "{columns:?}");
    let rows = s.sql("SELECT actor, action, target FROM audit ORDER BY rowid");
    let bytes = |s: &str| format!("Text({:?})", s.as_bytes());
    let row = |cells: [&str; 3]| cells.map(bytes).join(" ");
    assert!(
        rows.contains(&row(["민지", "question", "준호"])),
        "{rows:?}"
    );
    assert!(rows.contains(&row(["관리자", "remove", "준호"])));
    assert!(rows.contains(&row(["관리자", "invite", "민지"])));
    assert!(rows.contains(&row(["준호", "join", ""])));
}

// --- 거절

#[test]
fn an_invite_works_once_and_not_after_it_expires() {
    let s = Server::start();
    let keys = Keys::generate().unwrap();
    let code = s.invite("민지");
    assert!(s.join(&keys, &code).is_ok());
    // 답을 받지 못한 같은 기기는 다시 물을 수 있음
    assert!(s.join(&keys, &code).is_ok());
    assert_eq!(why(s.join(&Keys::generate().unwrap(), &code)), "invite");
    assert_eq!(s.sql("SELECT count(*) FROM device"), ["Integer(1)"]);

    let late = s.invite("준호");
    s.sql("UPDATE invite SET expires = 1");
    assert_eq!(why(s.join(&Keys::generate().unwrap(), &late)), "invite");
    for code in ["", "askt-", "askt-0000"] {
        assert_eq!(why(s.join(&Keys::generate().unwrap(), code)), "invite");
    }
}

/// 남의 공개 열쇠로 등록하지 못함. 등록하는 부탁도 그 기기의 서명이 있어야 함
#[test]
fn joining_needs_the_signing_key_being_registered() {
    let s = Server::start();
    let (mine, other) = (Keys::generate().unwrap(), Keys::generate().unwrap());
    let join = Join {
        code: s.invite("민지"),
        device: other.public().wire(),
    };
    let result: Result<Joined, _> = s.call(&mine, JOIN, &join);
    assert_eq!(why(result), "unauthorized");
    assert_eq!(s.sql("SELECT count(*) FROM device"), ["Integer(0)"]);
}

#[test]
fn a_removed_device_is_refused_at_once() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let code = s.invite("서연");
    let c = Keys::generate().unwrap();
    s.join(&c, &code).unwrap();
    s.send(vec![a.letter(&b, &ask(&question_id()))])(&a).unwrap();
    s.send(vec![b.letter(&a, &ask(&question_id()))])(&b).unwrap();

    let list = text(&s.admin(&["member", "list"]));
    assert!(list.contains("준호") && list.contains(&b.keys.public().fingerprint()));
    let out = s.admin(&["member", "remove", "준호"]);
    assert!(out.status.success(), "{}", text(&out));
    for path in [PEOPLE, FETCH] {
        let result: Result<serde_json::Value, _> = s.call(&b.keys, path, &Fetch { after: 0 });
        assert_eq!(why(result), "unauthorized", "{path}");
    }
    assert!(!text(&s.admin(&["member", "list"])).contains("준호"));
    // 오가던 글도 지움. 쓴 기기의 열쇠를 더는 확인할 수 없음
    assert_eq!(s.fetch(&a), []);
    assert_eq!(s.sql("SELECT count(*) FROM letter"), ["Integer(0)"]);
    assert_eq!(
        why(s.send(vec![a.letter(&b, &ask(&question_id()))])(&a)),
        "recipient"
    );

    assert!(!s.admin(&["member", "remove", "준호"]).status.success());
    // 썼던 초대 코드로 다시 들어오지 못함
    s.admin(&["member", "remove", "서연"]);
    assert_eq!(why(s.join(&c, &code)), "invite");
}

/// 기한이 남은 초대가 있어도 내보낸 이름으로 다시 들어오지 못함
#[test]
fn removing_a_member_also_cancels_their_open_invites() {
    let s = Server::start();
    s.member("민지");
    let spare = s.invite("민지");
    s.admin(&["member", "remove", "민지"]);
    assert_eq!(why(s.join(&Keys::generate().unwrap(), &spare)), "invite");

    // 아직 들어오지 않은 사람의 초대도 거둠
    let never = s.invite("준호");
    assert!(s.admin(&["member", "remove", "준호"]).status.success());
    assert_eq!(why(s.join(&Keys::generate().unwrap(), &never)), "invite");
}

#[test]
fn a_request_without_a_good_signature_is_refused() {
    let s = Server::start();
    let (a, stranger) = (s.member("민지"), Keys::generate().unwrap());
    let body = serde_json::to_vec(&Fetch { after: 0 }).unwrap();
    let good = sign_request(&a.keys, FETCH, &body, now()).unwrap();
    let forged = good.replace(&a.keys.public().id(), &stranger.public().id());
    let unknown = sign_request(&stranger, FETCH, &body, now()).unwrap();
    for auth in [None, Some("x"), Some(&*forged), Some(&*unknown)] {
        let (status, _) = post(s.addr, FETCH, auth, &body).unwrap();
        assert_eq!(status, 401, "{auth:?}");
    }
    // 다른 본문이나 다른 경로에 옮겨 붙임
    let moved = [(FETCH, &b"{\"after\": 0}"[..]), (PEOPLE, &body)];
    for (path, body) in moved {
        assert_eq!(post(s.addr, path, Some(&good), body).unwrap().0, 401);
    }
    assert_eq!(post(s.addr, FETCH, Some(&good), &body).unwrap().0, 200);
}

#[test]
fn an_old_request_sent_again_is_refused_even_after_a_restart() {
    let mut s = Server::start();
    let a = s.member("민지");
    let body = serde_json::to_vec(&Fetch { after: 0 }).unwrap();
    let auth = sign_request(&a.keys, FETCH, &body, now()).unwrap();
    assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, 200);
    assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, 401);
    s.kill();
    s.restart();
    assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, 401);

    // 거절한 부탁도 다시 쓰지 못함
    let bad = serde_json::to_vec(&Send { letters: vec![] }).unwrap();
    let auth = sign_request(&a.keys, SEND, &bad, now()).unwrap();
    assert_eq!(post(s.addr, SEND, Some(&auth), &bad).unwrap().0, 400);
    assert_eq!(post(s.addr, SEND, Some(&auth), &bad).unwrap().0, 401);

    // 기억을 지울 만큼 지난 부탁은 시각으로 거절함
    for time in [now() - CLOCK_SECONDS - 5, now() + CLOCK_SECONDS + 5] {
        let auth = sign_request(&a.keys, FETCH, &body, time).unwrap();
        let reply = post(s.addr, FETCH, Some(&auth), &body).unwrap();
        assert_eq!(why(answer::<Fetched>(reply)), "clock");
    }
}

/// 시각 창 안에 있는 부탁의 난수는 다른 부탁이 와도 잊지 않음
#[test]
fn a_nonce_is_kept_while_its_request_is_still_in_time() {
    let s = Server::start();
    let a = s.member("민지");
    let body = serde_json::to_vec(&Fetch { after: 0 }).unwrap();
    // 서버보다 시계가 빠른 기기. 창이 가장 늦게 닫힘
    let time = now() + CLOCK_SECONDS - 20;
    let auth = sign_request(&a.keys, FETCH, &body, time).unwrap();
    assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, 200);
    // 창이 닫히기 직전까지 시간이 흐른 것과 같게 만듦
    s.sql(&format!(
        "UPDATE nonce SET at = at - {}",
        2 * CLOCK_SECONDS - 30
    ));
    s.fetch(&a);
    assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, 401);
}

#[test]
fn nobody_takes_or_removes_letters_that_are_not_theirs() {
    let s = Server::start();
    let (a, b, c) = (s.member("민지"), s.member("준호"), s.member("서연"));
    let w = ask(&question_id());
    s.send(vec![a.letter(&b, &w)])(&a).unwrap();
    assert_eq!(s.fetch(&c), []);
    s.ack(&c, &[&w.id]);
    s.ack(&a, &[&w.id]);
    assert_eq!(s.fetch(&b).len(), 1);
}

#[test]
fn a_letter_must_come_from_the_device_that_signed_it() {
    let s = Server::start();
    let (a, b, c) = (s.member("민지"), s.member("준호"), s.member("서연"));
    let w = ask(&question_id());
    let letter = a.letter(&b, &w);
    // 남이 쓴 편지를 제 부탁에 실음
    assert_eq!(why(s.send(vec![letter.clone()])(&c)), "invalid");
    // 제 열쇠로 서명하고 남의 이름을 적음
    let posing = Member {
        name: "민지".into(),
        keys: Keys::from_bytes(&c.keys.to_bytes()).unwrap(),
    };
    assert_eq!(why(s.send(vec![posing.letter(&b, &w)])(&posing)), "invalid");
    // 받는 사람의 이름과 기기가 맞지 않음
    let wrong = Member {
        name: "서연".into(),
        keys: Keys::from_bytes(&b.keys.to_bytes()).unwrap(),
    };
    assert_eq!(why(s.send(vec![a.letter(&wrong, &w)])(&a)), "recipient");
    // 서명한 겉을 고침
    let mut forged = letter.clone();
    forged.head = forged.head.replace(&w.question, &question_id());
    assert_eq!(why(s.send(vec![forged])(&a)), "invalid");
    // 자기에게 보냄
    assert_eq!(why(s.send(vec![a.letter(&a, &w)])(&a)), "invalid");
    // 한 부탁에 서로 다른 글
    let second = s.member("준호");
    let two = vec![letter.clone(), a.letter(&second, &ask(&question_id()))];
    assert_eq!(why(s.send(two)(&a)), "invalid");
    // 같은 기기에 두 번
    assert_eq!(
        why(s.send(vec![letter.clone(), letter.clone()])(&a)),
        "invalid"
    );
    assert_eq!(why(s.send(vec![])(&a)), "invalid");
    for member in [&a, &b, &c] {
        assert_eq!(s.fetch(member), []);
    }
}

#[test]
fn only_the_two_people_of_a_question_can_write_in_it() {
    let s = Server::start();
    let (a, b, c) = (s.member("민지"), s.member("준호"), s.member("서연"));
    let q = question_id();
    // 없는 질문의 답
    assert_eq!(why(s.send(vec![b.letter(&a, &reply(&q))])(&b)), "question");
    s.send(vec![a.letter(&b, &ask(&q))])(&a).unwrap();
    assert_eq!(why(s.send(vec![c.letter(&a, &reply(&q))])(&c)), "question");
    assert_eq!(why(s.send(vec![b.letter(&c, &reply(&q))])(&b)), "question");
    assert_eq!(why(s.send(vec![c.letter(&b, &ask(&q))])(&c)), "question");
    assert_eq!(why(s.send(vec![c.letter(&b, &cancel(&q))])(&c)), "question");
    // 받은 사람은 취소하지 못함
    assert_eq!(why(s.send(vec![b.letter(&a, &cancel(&q))])(&b)), "question");
    // 물은 사람이 제 질문에 답하지 못함
    assert_eq!(why(s.send(vec![a.letter(&b, &reply(&q))])(&a)), "question");
    s.send(vec![b.letter(&a, &reply(&q))])(&b).unwrap();
    assert_eq!(s.fetch(&a).len(), 1);
}

#[test]
fn cancelling_takes_back_an_unread_question_and_closes_it() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let q = question_id();
    s.send(vec![a.letter(&b, &ask(&q))])(&a).unwrap();
    s.send(vec![a.letter(&b, &cancel(&q))])(&a).unwrap();
    let got = s.read(&b, &a);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0.kind, Kind::Cancel);
    assert_eq!(why(s.send(vec![b.letter(&a, &reply(&q))])(&b)), "question");

    // 보내지 못한 질문의 취소. 둘 것이 없고 잘못도 아님
    let never = question_id();
    s.send(vec![a.letter(&b, &cancel(&never))])(&a).unwrap();
    assert_eq!(s.fetch(&b).len(), 1);
}

// --- 상한

#[test]
fn the_server_counts_questions_per_person_per_day() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    for _ in 0..50 {
        s.send(vec![a.letter(&b, &ask(&question_id()))])(&a).unwrap();
    }
    assert_eq!(
        why(s.send(vec![a.letter(&b, &ask(&question_id()))])(&a)),
        "limit"
    );
    assert_eq!(s.sql("SELECT count(*) FROM question"), ["Integer(50)"]);
    // 다른 사람과 답은 막지 않음
    let q = question_id();
    s.send(vec![b.letter(&a, &ask(&q))])(&b).unwrap();
    s.send(vec![a.letter(&b, &reply(&q))])(&a).unwrap();
    // 하루가 지나면 다시 됨
    s.sql("UPDATE audit SET at = at - 86401");
    s.send(vec![a.letter(&b, &ask(&question_id()))])(&a).unwrap();
}

#[test]
fn ai_letters_stop_after_four_until_a_person_writes() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let q = question_id();
    let ai = |w: Written| Written {
        by: WrittenBy::Ai,
        ..w
    };
    s.send(vec![a.letter(&b, &ai(ask(&q)))])(&a).unwrap();
    for _ in 0..3 {
        s.send(vec![b.letter(&a, &ai(reply(&q)))])(&b).unwrap();
    }
    assert_eq!(why(s.send(vec![b.letter(&a, &ai(reply(&q)))])(&b)), "limit");
    s.send(vec![b.letter(&a, &reply(&q))])(&b).unwrap();
    s.send(vec![b.letter(&a, &ai(reply(&q)))])(&b).unwrap();
    // 누가 썼는지 모르는 값은 사람으로 치지 않음
    let odd = Written {
        by: WrittenBy::Unrecognized("robot".into()),
        ..reply(&q)
    };
    assert_eq!(why(s.send(vec![b.letter(&a, &odd)])(&b)), "invalid");
}

#[test]
fn sizes_are_limited_at_the_exact_byte() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let mut w = ask(&question_id());
    w.text = "가".repeat(20_000);
    let big = a.letter(&b, &w);
    assert!(big.body.len() > MAX_LETTER);
    assert_eq!(why(s.send(vec![big])(&a)), "too_large");

    // 본문이 정확히 상한이면 읽고, 한 바이트 넘으면 읽지 않음
    for (size, status) in [(MAX_BODY, 200), (MAX_BODY + 1, 413)] {
        let mut body = br#"{"after":0}"#.to_vec();
        body.resize(size, b' ');
        let auth = sign_request(&a.keys, FETCH, &body, now()).unwrap();
        assert_eq!(post(s.addr, FETCH, Some(&auth), &body).unwrap().0, status);
    }
}

// --- 보관

#[test]
fn letters_are_deleted_after_thirty_days_and_the_audit_after_a_year() {
    let mut s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    let (old, new) = (ask(&question_id()), ask(&question_id()));
    s.send(vec![a.letter(&b, &old)])(&a).unwrap();
    s.send(vec![a.letter(&b, &new)])(&a).unwrap();
    let aged = KEEP_SECONDS + CLOCK_SECONDS + 60;
    s.sql(&format!(
        "UPDATE letter SET stored = stored - {aged} WHERE id = '{}'",
        old.id
    ));
    s.sql(&format!(
        "UPDATE question SET made = made - {aged} WHERE id = '{}'",
        old.question
    ));
    let audits = s.sql("SELECT count(*) FROM audit");
    s.sql(&format!("UPDATE audit SET at = at - {aged}"));
    s.kill();
    s.restart();
    let left = s.read(&b, &a);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0.id, new.id);
    assert_eq!(s.sql("SELECT count(*) FROM question"), ["Integer(1)"]);
    assert_eq!(s.sql("SELECT count(*) FROM audit"), audits);
    s.sql("UPDATE audit SET at = at - 365 * 86400");
    s.kill();
    s.restart();
    assert_eq!(s.sql("SELECT count(*) FROM audit"), ["Integer(0)"]);
}

/// 지운 뒤에 다시 보내도 받지 않음. 받으면 번호를 잊은 글이 한 번 더 전달됨
#[test]
fn a_letter_older_than_the_retention_is_refused() {
    let s = Server::start();
    let (a, b) = (s.member("민지"), s.member("준호"));
    for at in [now() - KEEP_SECONDS - 60, now() + CLOCK_SECONDS + 60] {
        let w = Written {
            at,
            ..ask(&question_id())
        };
        assert_eq!(why(s.send(vec![a.letter(&b, &w)])(&a)), "invalid");
    }
}

// --- 폴더와 포트

#[test]
fn init_makes_a_private_folder_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    assert!(askt_server(&["init"], &data).status.success());
    let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&data.join("relay.db")), 0o600);
    let again = askt_server(&["init"], &data);
    assert!(!again.status.success());

    // 남이 걸어 둔 링크를 따라가지 않음
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let link = dir.path().join("link");
    symlink(&elsewhere, &link).unwrap();
    assert!(!askt_server(&["init"], &link).status.success());
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());

    // 남이 읽을 수 있는 폴더로는 뜨지 않음
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(serve_exit(&data, &[]), Some(1));
    assert_eq!(serve_exit(&dir.path().join("none"), &[]), Some(1));
}

#[test]
fn it_listens_only_on_this_computer_unless_told() {
    let s = Server::start();
    assert!(s.addr.ip().is_loopback());
    assert_ne!(s.addr.port(), 0);
    for bad in ["relay.example", "127.0.0.1", "x:1"] {
        assert_eq!(serve_exit(&s.data(), &["--listen", bad]), Some(3), "{bad}");
    }
}

#[test]
fn names_that_could_mislead_are_refused() {
    let s = Server::start();
    for bad in [
        "",
        "-x",
        "a b",
        "a\u{200b}b",
        "a\u{202e}b",
        "a\nb",
        &"가".repeat(33),
    ] {
        let out = s.admin(&["invite", bad]);
        assert_eq!(out.status.code(), Some(3), "{bad:?}");
    }
    assert_eq!(s.sql("SELECT count(*) FROM invite"), ["Integer(0)"]);
}

// --- HTTP

#[test]
fn odd_http_is_refused_and_does_not_stop_the_server() {
    let s = Server::start();
    let a = s.member("민지");
    let cases: [(&[u8], u16); 7] = [
        (b"GET /v1/people HTTP/1.1\r\n\r\n", 405),
        (b"POST /v1/none HTTP/1.1\r\nContent-Length: 0\r\n\r\n", 404),
        (b"POST /v1/people HTTP/1.1\r\n\r\n", 411),
        (
            b"POST /v1/people HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            400,
        ),
        (
            b"POST /v1/people HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}",
            400,
        ),
        (b"POST /v1/people HTTP/1.1\r\nContent-Length: +2\r\n\r\n{}", 400),
        (b"\x16\x03\x01\x02\x00\x01\x00\r\n\r\n", 400),
    ];
    for (bytes, status) in cases {
        let shown = String::from_utf8_lossy(bytes).into_owned();
        assert_eq!(raw(s.addr, bytes).unwrap().0, status, "{shown}");
    }
    let long = [b"POST / HTTP/1.1\r\nX: ".as_slice(), &vec![b'a'; 20_000]].concat();
    assert_eq!(raw(s.addr, &long).unwrap().0, 431);
    // 덜 보내고 끊음
    let stream = TcpStream::connect(s.addr).unwrap();
    (&stream)
        .write_all(b"POST /v1/people HTTP/1.1\r\nContent-Length: 9\r\n\r\n{")
        .unwrap();
    stream.shutdown(Shutdown::Both).unwrap();
    assert_eq!(s.fetch(&a), []);
}

/// 느린 연결 여럿이 다른 사람의 부탁을 막지 않고, 정한 시간이 지나면 끊김
#[test]
fn slow_connections_do_not_block_others_and_are_closed() {
    let s = Server::start();
    let a = s.member("민지");
    let slow: Vec<TcpStream> = (0..20)
        .map(|_| {
            let mut stream = TcpStream::connect(s.addr).unwrap();
            stream.write_all(b"POST /v1/people HTTP/1.1\r\n").unwrap();
            stream
        })
        .collect();
    let start = Instant::now();
    assert_eq!(s.fetch(&a), []);
    assert!(start.elapsed() < Duration::from_secs(3));
    let mut one = slow.into_iter().next().unwrap();
    one.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut rest = Vec::new();
    one.read_to_end(&mut rest).unwrap();
    assert!(start.elapsed() < Duration::from_secs(15));
}
