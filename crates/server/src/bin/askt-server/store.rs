//! 데이터 파일(SQLite 하나)과 부탁의 처리. 부탁 하나가 트랜잭션 하나이고, 저장이 끝난 뒤에만
//! 답함

use crate::{Failure, identity};
use askt_proto::WrittenBy;
use askt_proto::relay::{
    ACK, Ack, CLOCK_SECONDS, FETCH, Fetch, Fetched, Head, JOIN, Join, Joined, KEEP_SECONDS, Kind,
    Letter, MAX_BODY, MAX_COPIES, MAX_LETTER, PEOPLE, People, Person, Refusal, Refused, SEND, Send,
    Stored,
};
use askt_seal::{Public, Request, read_request, sha256, signed_head};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::fs::{DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 아래의 상한은 재지 않고 정한 시작값(docs/05-기술-설계.md)
const QUESTIONS_A_DAY: u64 = 50;
const LETTERS_A_DAY: u64 = 500;
const AI_LETTERS_IN_A_ROW: u64 = 4;
/// 한 번에 주는 편지
const FETCH_LETTERS: u64 = 50;

const DAY: u64 = 24 * 60 * 60;
const KEEP_AUDIT: u64 = 365 * DAY;
/// 부탁의 시각은 서버보다 `CLOCK_SECONDS`만큼 앞설 수 있어, 처음 본 뒤로 그 두 배 동안 유효함
const KEEP_NONCE: u64 = 2 * CLOCK_SECONDS;

/// 데이터 파일의 판. 다르면 열지 않음
const SCHEMA_VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE person (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
) STRICT;
CREATE TABLE invite (
  hash BLOB PRIMARY KEY,
  name TEXT NOT NULL,
  expires INTEGER NOT NULL,
  used_by TEXT
) STRICT;
CREATE TABLE device (
  id TEXT PRIMARY KEY,
  person INTEGER NOT NULL REFERENCES person ON DELETE CASCADE,
  sign BLOB NOT NULL,
  seal BLOB NOT NULL
) STRICT;
CREATE TABLE question (
  id TEXT PRIMARY KEY,
  asker INTEGER NOT NULL REFERENCES person ON DELETE CASCADE,
  target INTEGER NOT NULL REFERENCES person ON DELETE CASCADE,
  made INTEGER NOT NULL,
  closed INTEGER NOT NULL DEFAULT 0,
  ai_run INTEGER NOT NULL DEFAULT 0
) STRICT;
-- envelope는 봉한 편지의 JSON. 받은 기기가 확인하면 비우고, 번호와 해시는 같은 편지가
-- 다시 오는 것을 알아보려고 남김
CREATE TABLE letter (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL,
  to_device TEXT NOT NULL REFERENCES device ON DELETE CASCADE,
  from_person INTEGER NOT NULL REFERENCES person ON DELETE CASCADE,
  question TEXT NOT NULL,
  stored INTEGER NOT NULL,
  digest BLOB NOT NULL,
  envelope TEXT,
  UNIQUE (id, to_device)
) STRICT;
CREATE INDEX letter_waiting ON letter (to_device, seq) WHERE envelope IS NOT NULL;
CREATE TABLE nonce (
  device TEXT NOT NULL REFERENCES device ON DELETE CASCADE,
  nonce TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (device, nonce)
) STRICT;
CREATE TABLE audit (
  at INTEGER NOT NULL,
  actor TEXT NOT NULL,
  action TEXT NOT NULL,
  target TEXT NOT NULL
) STRICT;
CREATE INDEX audit_actor ON audit (actor, at);
";

const ADMIN: &str = "관리자";

pub struct Store {
    db: Connection,
}

/// 확인을 마친 부탁한 사람
struct Caller {
    person: i64,
    name: String,
    device: String,
    public: Public,
}

fn refuse(error: Refusal, message: &str) -> Refused {
    Refused {
        error,
        message: message.to_owned(),
    }
}

fn invalid(message: &str) -> Refused {
    refuse(Refusal::Invalid, message)
}

/// 까닭은 관리자의 로그에만 남기고 밖에는 저장하지 못했다고만 함
fn broken(e: rusqlite::Error) -> Refused {
    crate::log(&format!("데이터 파일: {e}"));
    refuse(Refusal::Broken, "서버가 저장하지 못함")
}

fn file(data: &Path) -> PathBuf {
    data.join("relay.db")
}

impl Store {
    /// 새 폴더와 데이터 파일. 둘 다 새로 만들기만 하므로 걸려 있는 링크를 따라가지 않음
    pub fn create(data: &Path) -> Result<(), Failure> {
        let failed = |e: std::io::Error| {
            Failure::Failed(format!("새 폴더를 만들지 못함({}): {e}", data.display()))
        };
        DirBuilder::new().mode(0o700).create(data).map_err(failed)?;
        File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(file(data))
            .map_err(failed)?;
        let mut db = Self::connect(data)?;
        let tx = db.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(())
    }

    pub fn open(data: &Path) -> Result<Self, Failure> {
        let meta = std::fs::symlink_metadata(data)
            .map_err(|e| Failure::Failed(format!("{}: {e}", data.display())))?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            let why = "링크가 아닌, 나만 여는 폴더(0700)여야 함";
            return Err(Failure::Failed(format!("{}: {why}", data.display())));
        }
        let db = Self::connect(data)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            let why =
                format!("데이터 파일의 판이 {version}이고 이 프로그램은 {SCHEMA_VERSION}만 앎");
            return Err(Failure::Failed(why));
        }
        Ok(Self { db })
    }

    fn connect(data: &Path) -> rusqlite::Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        // NOFOLLOW는 경로 가운데의 링크도 거절하므로 폴더까지는 풀어서 줌
        let data = data.canonicalize().unwrap_or_else(|_| data.to_owned());
        let db = Connection::open_with_flags(file(&data), flags)?;
        // `invite`나 `member remove`가 서버와 함께 쓸 때 기다리는 시간
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "secure_delete", true)?;
        // 저장했다고 답한 글은 전원이 나가도 남게 함
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "fullfsync", true)?;
        Ok(db)
    }

    pub fn invite(&mut self, name: &str, now: u64) -> Result<String, Failure> {
        let tx = self.db.transaction()?;
        let code = identity::invite(&tx, name, now)?;
        audit(&tx, now, ADMIN, "invite", name)?;
        tx.commit()?;
        Ok(code)
    }

    pub fn members(&self) -> Result<Vec<(String, Vec<Public>)>, Failure> {
        Ok(members(&self.db)?)
    }

    /// 기기, 질문, 편지는 `ON DELETE CASCADE`로 함께 지워짐
    pub fn remove(&mut self, name: &str, now: u64) -> Result<bool, Failure> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // 아직 쓰지 않은 초대만 있는 이름도 지움
        let invites = tx.execute("DELETE FROM invite WHERE name = ?1", [name])?;
        let found = invites + tx.execute("DELETE FROM person WHERE name = ?1", [name])? > 0;
        if found {
            audit(&tx, now, ADMIN, "remove", name)?;
        }
        tx.commit()?;
        Ok(found)
    }

    /// 쓴 지 `KEEP_SECONDS`가 지난 글은 받지 않으므로, 그보다 시계 차이만큼 더 두면 번호를
    /// 지운 글이 다시 들어오지 못함
    pub fn purge(&mut self, now: u64) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        let old = now.saturating_sub(KEEP_SECONDS + CLOCK_SECONDS);
        tx.execute("DELETE FROM letter WHERE stored < ?1", [old])?;
        tx.execute("DELETE FROM question WHERE made < ?1", [old])?;
        tx.execute("DELETE FROM invite WHERE expires < ?1", [now])?;
        let old = now.saturating_sub(KEEP_AUDIT);
        tx.execute("DELETE FROM audit WHERE at < ?1", [old])?;
        tx.commit()
    }

    /// 부탁 하나를 처리함. 거절해도 부탁의 난수는 남겨, 같은 부탁을 다시 쓰지 못하게 함
    pub fn handle(
        &mut self,
        path: &str,
        auth: Option<&str>,
        body: &[u8],
        now: u64,
    ) -> Result<Vec<u8>, Refused> {
        let stranger = || refuse(Refusal::Unauthorized, "등록된 기기의 서명이 아님");
        let request = auth.and_then(read_request).ok_or_else(stranger)?;
        let mut tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(broken)?;
        if path == JOIN {
            let join: Join = read(body)?;
            let device =
                Public::from_wire(&join.device).map_err(|_| invalid("열쇠의 모양이 틀림"))?;
            if !request.by(&device, path, body) {
                return Err(stranger());
            }
            on_time(request.time, now)?;
            let reply = register(&tx, &join.code, &device, now)?;
            tx.commit().map_err(broken)?;
            return Ok(json(&reply));
        }
        let caller = authenticate(&tx, &request, path, body)?.ok_or_else(stranger)?;
        on_time(request.time, now)?;
        if !remember(&tx, &request, now).map_err(broken)? {
            return Err(stranger());
        }
        let work = tx.savepoint().map_err(broken)?;
        let reply = match path {
            PEOPLE => people(&work),
            SEND => send(&work, &caller, read(body)?, now),
            FETCH => fetch(&work, &caller, read(body)?),
            ACK => ack(&work, &caller, read(body)?),
            _ => Err(invalid("없는 경로")),
        };
        match &reply {
            Ok(_) => work.commit().map_err(broken)?,
            Err(_) => drop(work),
        }
        tx.commit().map_err(broken)?;
        reply
    }
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Refused> {
    // 오류의 글에는 본문의 조각이 들어갈 수 있어 옮기지 않음
    serde_json::from_slice(body).map_err(|_| invalid("본문의 모양이 틀림"))
}

fn json(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("글과 수뿐임")
}

fn audit(
    db: &Connection,
    at: u64,
    actor: &str,
    action: &str,
    target: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO audit (at, actor, action, target) VALUES (?1, ?2, ?3, ?4)",
        params![at, actor, action, target],
    )?;
    Ok(())
}

fn members(db: &Connection) -> rusqlite::Result<Vec<(String, Vec<Public>)>> {
    let mut statement = db.prepare(
        "SELECT p.name, d.sign, d.seal FROM person p JOIN device d ON d.person = p.id
         ORDER BY p.name, d.rowid",
    )?;
    let rows = statement.query_map([], |row| {
        let public = Public {
            sign: row.get(1)?,
            seal: row.get(2)?,
        };
        Ok((row.get::<_, String>(0)?, public))
    })?;
    let mut all: Vec<(String, Vec<Public>)> = Vec::new();
    for row in rows {
        let (name, public) = row?;
        match all.last_mut() {
            Some((last, devices)) if *last == name => devices.push(public),
            _ => all.push((name, vec![public])),
        }
    }
    Ok(all)
}

fn on_time(time: u64, now: u64) -> Result<(), Refused> {
    if time.abs_diff(now) > CLOCK_SECONDS {
        let why = "이 컴퓨터의 시계가 서버와 5분 넘게 어긋남";
        return Err(refuse(Refusal::Clock, why));
    }
    Ok(())
}

fn register(db: &Connection, code: &str, device: &Public, now: u64) -> Result<Joined, Refused> {
    let id = device.id();
    let name = identity::confirm(db, code, &id, now)
        .map_err(broken)?
        .ok_or_else(|| {
            refuse(
                Refusal::Invite,
                "초대 코드가 없거나 이미 썼거나 기한이 지남",
            )
        })?;
    let known: Option<String> = db
        .query_row(
            "SELECT p.name FROM device d JOIN person p ON p.id = d.person WHERE d.id = ?1",
            [&id],
            |row| row.get(0),
        )
        .optional()
        .map_err(broken)?;
    match known {
        Some(known) if known == name => return Ok(Joined { name }),
        Some(_) => return Err(invalid("다른 이름으로 등록된 기기임")),
        None => {}
    }
    let insert = || {
        db.execute(
            "INSERT INTO person (name) VALUES (?1) ON CONFLICT DO NOTHING",
            [&name],
        )?;
        db.execute(
            "INSERT INTO device (id, person, sign, seal)
             SELECT ?1, id, ?3, ?4 FROM person WHERE name = ?2",
            params![id, name, device.sign, device.seal],
        )?;
        audit(db, now, &name, "join", "")
    };
    insert().map_err(broken)?;
    Ok(Joined { name })
}

/// 등록된 기기가 바로 이 경로와 본문으로 한 부탁이면 그 사람
fn authenticate(
    db: &Connection,
    request: &Request,
    path: &str,
    body: &[u8],
) -> Result<Option<Caller>, Refused> {
    let caller = db
        .query_row(
            "SELECT p.id, p.name, d.sign, d.seal FROM device d JOIN person p ON p.id = d.person
             WHERE d.id = ?1",
            [&request.device],
            |row| {
                let public = Public {
                    sign: row.get(2)?,
                    seal: row.get(3)?,
                };
                Ok(Caller {
                    person: row.get(0)?,
                    name: row.get(1)?,
                    device: request.device.clone(),
                    public,
                })
            },
        )
        .optional()
        .map_err(broken)?;
    Ok(caller.filter(|c| request.by(&c.public, path, body)))
}

/// 처음 보는 부탁이면 적어 두고 참
fn remember(db: &Connection, request: &Request, now: u64) -> rusqlite::Result<bool> {
    db.execute(
        "DELETE FROM nonce WHERE at < ?1",
        [now.saturating_sub(KEEP_NONCE)],
    )?;
    let added = db.execute(
        "INSERT INTO nonce (device, nonce, at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        params![request.device, request.nonce, now],
    )?;
    Ok(added == 1)
}

fn people(db: &Connection) -> Result<Vec<u8>, Refused> {
    let people = members(db).map_err(broken)?;
    let people = people.into_iter().map(|(name, devices)| Person {
        name,
        devices: devices.iter().map(Public::wire).collect(),
    });
    Ok(json(&People {
        people: people.collect(),
    }))
}

fn fetch(db: &Connection, caller: &Caller, fetch: Fetch) -> Result<Vec<u8>, Refused> {
    let get = || -> rusqlite::Result<Vec<(u64, String)>> {
        let mut statement = db.prepare(
            "SELECT seq, envelope FROM letter
             WHERE to_device = ?1 AND seq > ?2 AND envelope IS NOT NULL ORDER BY seq LIMIT ?3",
        )?;
        let rows = statement.query_map(
            params![
                caller.device,
                fetch.after.min(i64::MAX as u64),
                FETCH_LETTERS
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        rows.collect()
    };
    let mut letters = Vec::new();
    let mut size = 0;
    for (seq, envelope) in get().map_err(broken)? {
        size += envelope.len();
        if size > MAX_BODY && !letters.is_empty() {
            break;
        }
        let letter: Letter = serde_json::from_str(&envelope)
            .map_err(|_| refuse(Refusal::Broken, "저장한 편지를 읽지 못함"))?;
        letters.push(Stored { seq, letter });
    }
    Ok(json(&Fetched { letters }))
}

/// 남의 편지의 번호는 아무 일도 하지 않음. 있는지도 알리지 않음
fn ack(db: &Connection, caller: &Caller, ack: Ack) -> Result<Vec<u8>, Refused> {
    for id in &ack.ids {
        db.execute(
            "UPDATE letter SET envelope = NULL WHERE id = ?1 AND to_device = ?2",
            params![id, caller.device],
        )
        .map_err(broken)?;
    }
    Ok(json(&()))
}

/// 번호는 화면과 명령에 그대로 나오므로 글자를 좁힘
fn is_id(id: &str, start: &str, digits: usize) -> bool {
    id.strip_prefix(start).is_some_and(|rest| {
        rest.len() == digits && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// 편지들이 부탁한 기기가 쓴 글 하나의 사본들인지 보고 그 겉을 냄
fn checked(caller: &Caller, letters: &[Letter], now: u64) -> Result<Head, Refused> {
    if letters.is_empty() || letters.len() > MAX_COPIES {
        return Err(invalid("받는 기기는 하나에서 열여섯까지"));
    }
    let mut first: Option<Head> = None;
    let mut devices = BTreeSet::new();
    for letter in letters {
        if letter.head.len() > MAX_LETTER || letter.body.len() > MAX_LETTER {
            return Err(refuse(Refusal::TooLarge, "글이 너무 김"));
        }
        let head = signed_head(letter, &caller.public)
            .map_err(|_| invalid("부탁한 기기가 쓴 편지가 아님"))?;
        if !devices.insert(head.to_device.clone()) {
            return Err(invalid("같은 기기에 가는 편지가 둘임"));
        }
        match &first {
            None => first = Some(head),
            Some(one) => {
                let same = Head {
                    to_device: one.to_device.clone(),
                    ..head
                };
                if same != *one {
                    return Err(invalid("서로 다른 글을 한 번에 보냄"));
                }
            }
        }
    }
    let head = first.expect("비어 있지 않음");
    if head.v != 1
        || matches!(head.kind, Kind::Unrecognized(_))
        || matches!(head.by, WrittenBy::Unrecognized(_))
    {
        return Err(invalid("이 서버가 모르는 판의 글"));
    }
    if !is_id(&head.id, "", 32) || !is_id(&head.question, "q-", 10) {
        return Err(invalid("번호의 모양이 틀림"));
    }
    if head.from != caller.name || head.to == caller.name {
        return Err(invalid("보낸 사람이나 받는 사람이 틀림"));
    }
    if head.at > now + CLOCK_SECONDS || head.at + KEEP_SECONDS < now {
        return Err(invalid("쓴 때가 앞날이거나 30일이 지남"));
    }
    Ok(head)
}

fn send(db: &Connection, caller: &Caller, send: Send, now: u64) -> Result<Vec<u8>, Refused> {
    let head = checked(caller, &send.letters, now)?;
    let done = Ok(json(&()));

    // 서명을 확인한 편지라 겉을 다시 읽을 수 있음
    let mut copies = Vec::new();
    for letter in &send.letters {
        let to: Head = serde_json::from_str(&letter.head).map_err(|_| invalid("겉이 틀림"))?;
        let envelope = String::from_utf8(json(letter)).expect("JSON은 UTF-8");
        let digest = sha256(&[envelope.as_bytes()]);
        copies.push((to.to_device, envelope, digest));
    }
    // 이미 저장한 편지면 받은 것으로 답하고 아무것도 세지 않음
    let mut known = 0;
    for (device, _, digest) in &copies {
        let stored: Option<[u8; 32]> = db
            .query_row(
                "SELECT digest FROM letter WHERE id = ?1 AND to_device = ?2",
                params![head.id, device],
                |row| row.get(0),
            )
            .optional()
            .map_err(broken)?;
        match stored {
            Some(stored) if stored == *digest => known += 1,
            Some(_) => return Err(invalid("같은 번호의 다른 글이 이미 있음")),
            None => {}
        }
    }
    if known == copies.len() {
        return done;
    }
    if known > 0 {
        return Err(invalid("같은 번호의 글이 이미 있음"));
    }

    let target = recipient(db, &head, &copies)?;
    if !in_question(db, caller, target, &head, now)? {
        return done;
    }
    within_limits(db, caller, &head, now)?;
    let insert = || {
        for (device, envelope, digest) in &copies {
            db.execute(
                "INSERT INTO letter (id, to_device, from_person, question, stored, digest, envelope)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![head.id, device, caller.person, head.question, now, digest, envelope],
            )?;
        }
        audit(db, now, &caller.name, head.kind.as_str(), &head.to)
    };
    insert().map_err(broken)?;
    done
}

/// 받는 기기가 모두 받는 사람의 것이면 그 사람의 번호
fn recipient(
    db: &Connection,
    head: &Head,
    copies: &[(String, String, [u8; 32])],
) -> Result<i64, Refused> {
    let mut person = None;
    for (device, _, _) in copies {
        person = db
            .query_row(
                "SELECT p.id FROM device d JOIN person p ON p.id = d.person
                 WHERE d.id = ?1 AND p.name = ?2",
                params![device, head.to],
                |row| row.get(0),
            )
            .optional()
            .map_err(broken)?;
        if person.is_none() {
            break;
        }
    }
    person.ok_or_else(|| refuse(Refusal::Recipient, "받는 사람의 등록된 기기가 아님"))
}

/// 이 질문에 쓸 수 있는 사람인지 보고 질문의 상태를 고침. 거짓이면 저장할 것이 없음
fn in_question(
    db: &Connection,
    caller: &Caller,
    target: i64,
    head: &Head,
    now: u64,
) -> Result<bool, Refused> {
    let closed_to = || refuse(Refusal::Question, "없거나 취소됐거나 쓸 수 없는 질문");
    let found: Option<(i64, i64, bool)> = db
        .query_row(
            "SELECT asker, target, closed FROM question WHERE id = ?1",
            [&head.question],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(broken)?;
    match (&head.kind, found) {
        (Kind::Question, None) => {
            db.execute(
                "INSERT INTO question (id, asker, target, made) VALUES (?1, ?2, ?3, ?4)",
                params![head.question, caller.person, target, now],
            )
            .map_err(broken)?;
            Ok(true)
        }
        (Kind::Answer, Some((asker, answerer, false)))
            if (answerer, asker) == (caller.person, target) =>
        {
            Ok(true)
        }
        // 질문이 서버에 닿기 전에 취소한 것
        (Kind::Cancel, None) => Ok(false),
        (Kind::Cancel, Some((asker, answerer, _)))
            if (asker, answerer) == (caller.person, target) =>
        {
            db.execute(
                "UPDATE question SET closed = 1 WHERE id = ?1",
                [&head.question],
            )
            .map_err(broken)?;
            db.execute(
                "UPDATE letter SET envelope = NULL WHERE question = ?1 AND from_person = ?2",
                params![head.question, caller.person],
            )
            .map_err(broken)?;
            Ok(true)
        }
        _ => Err(closed_to()),
    }
}

/// 상한은 감사 기록에서 셈. 기기를 여러 개 써도, 내보냈다 다시 불러도 사람마다 하나로 셈
fn within_limits(db: &Connection, caller: &Caller, head: &Head, now: u64) -> Result<(), Refused> {
    let (questions, letters): (u64, u64) = db
        .query_row(
            "SELECT count(*) FILTER (WHERE action = 'question'),
                    count(*) FILTER (WHERE action IN ('question', 'answer', 'cancel'))
             FROM audit WHERE actor = ?1 AND at > ?2",
            params![caller.name, now.saturating_sub(DAY)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(broken)?;
    if head.kind == Kind::Question && questions >= QUESTIONS_A_DAY {
        return Err(refuse(
            Refusal::Limit,
            "하루에 보낼 수 있는 질문 50개를 다 씀",
        ));
    }
    if letters >= LETTERS_A_DAY {
        return Err(refuse(
            Refusal::Limit,
            "하루에 보낼 수 있는 글 500개를 다 씀",
        ));
    }
    let run: u64 = db
        .query_row(
            "UPDATE question SET ai_run = CASE ?2 WHEN 'ai' THEN ai_run + 1 ELSE 0 END
             WHERE id = ?1 RETURNING ai_run",
            params![head.question, head.by.as_str()],
            |row| row.get(0),
        )
        .map_err(broken)?;
    if run > AI_LETTERS_IN_A_ROW {
        let why = "사람의 글 없이 AI가 쓴 글이 4개를 넘음. 사람이 써야 이어짐";
        return Err(refuse(Refusal::Limit, why));
    }
    Ok(())
}
