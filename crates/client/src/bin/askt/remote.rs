//! 동료에게 묻고 답하는 명령: `askt join`, `people`, `ask <사람>`, `inbox`, `answer`, `cancel`.
//!
//! 보낼 글은 먼저 내 컴퓨터에 적고, 서버가 저장했다고 답한 뒤에만 「보냄」이라고 함.
//! 받은 글은 서명과 봉투를 확인하고 내 컴퓨터에 적은 뒤에 서버에 알림

use crate::ask::{self, Options, Standing, asked, masker};
use crate::keys::{Answer, Drafted, Home, Proposed, Question, State, Team, Waiting, Written};
use crate::link::{Link, Trouble, address, now};
use crate::terminal::{Terminal, only_by_person};
use crate::verify::{Failure, UNDECIDED, clean_whole, invalid};
use askt_evidence::{Error, Repo};
use askt_proto::relay::{
    ACK, Ack, Body, CLOCK_SECONDS, FETCH, Fetch, Fetched, Head, JOIN, Join, Joined, KEEP_SECONDS,
    Kind, Letter, MAX_TEXT, PEOPLE, People, Refusal, SEND, Send,
};
use askt_proto::{NOTICE, PROTOCOL_VERSION, WrittenBy};
use askt_seal::{Keys, Public, hex, open, random, seal};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::DirBuilder;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const OK: u8 = 0;
const DEFAULT_WAIT: Duration = Duration::from_secs(20);
const MAX_WAIT: u64 = 600;
const POLL: Duration = Duration::from_secs(2);
/// 서버가 끝없이 준다고 해도 한 번에 읽는 쪽수
const MAX_PAGES: usize = 100;
/// 보낸 쪽이 30일, 서버가 30일 쥐고 있을 수 있음. 이보다 오래된 글은 받지 않고, 받은 글의
/// 번호는 그보다 길게 기억해 같은 글을 두 번 보이지 않음
const OLDEST: u64 = 2 * KEEP_SECONDS + 2 * CLOCK_SECONDS;
const REMEMBER: u64 = OLDEST + 24 * 60 * 60;
/// 확인하지 않은 AI의 질문을 두는 기간과 수(시작값)
const KEEP_PROPOSED: u64 = 7 * 24 * 60 * 60;
const MAX_PROPOSED: usize = 20;
const SHOWN_NAMES: usize = 5;
/// 이미 낸 알림을 기억하는 수
const MAX_SAID: usize = 1000;

const USAGE: &str = "사용법: askt <명령>

  join <주소> --code <초대 코드>   팀의 중계 서버에 이 컴퓨터를 등록함. 기기 열쇠를 만듦
  people                           팀원과 열쇠 지문. 처음 본 열쇠를 기억함
  people --trust <지문>            본인에게 물어 확인한, 바뀐 열쇠를 믿음
  ask <사람> \"<질문>\"              동료에게 물음. `askt ask --help`
  inbox [--all]                    답할 질문과 새로 온 답. --all은 지난 것도
  answer <질문 번호> \"<답>\"        받은 질문에 답함
  answer <질문 번호> --draft       `asktd`가 둔 AI 초안을 보고 그대로 보냄. 터미널에서 확인함
  answer <질문 번호> --edit        초안을 EDITOR로 고쳐 내 답으로 보냄. 터미널에서 확인함
  confirm <질문 번호>              내 AI가 남긴 질문을 보고 보냄. 터미널에서 확인함
  cancel <질문 번호>               내가 보낸 질문을 거둠. 확인하지 않은 AI의 질문은 버림

`http://`는 이 컴퓨터의 서버에만 씀. 그 밖은 `https://`
Claude Code가 띄운 명령이면 ask <사람>, answer, confirm, people --trust는 하지 않음
비밀 열쇠와 오간 글은 `~/.askt`(또는 ASKT_HOME)에 나만 읽는 파일로 둠

종료 코드: 0 됨, 2 아직 보내지 못했거나 답이 없거나 확인 못 함, 3 명령이나 입력이 잘못됨
";

/// 누구에게 어떻게 물을지. `askt ask <사람>`에서 옴
pub(super) struct To {
    pub(super) name: String,
    /// 내 저장소를 보지 않고 바로 보냄
    pub(super) direct: bool,
    /// 답을 기다리는 시간
    pub(super) wait: Duration,
    /// 어느 저장소의 질문인지 함께 적을 폴더
    pub(super) repo: Option<PathBuf>,
}

impl To {
    pub(super) fn wait_of(text: Option<&str>) -> Result<Duration, Failure> {
        text.and_then(|s| s.parse().ok())
            .filter(|s| *s <= MAX_WAIT)
            .map(Duration::from_secs)
            .ok_or_else(|| invalid("--wait 뒤에 0~600의 초가 필요함"))
    }

    pub(super) const WAIT: Duration = DEFAULT_WAIT;
}

pub fn run(command: &str, args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        say(USAGE);
        return ExitCode::SUCCESS;
    }
    // 어떤 인자가 틀렸는지는 옮기지 않음. 초대 코드나 질문일 수 있음
    let words: Option<Vec<&str>> = args.iter().map(|a| a.to_str()).collect();
    let result = match (command, words.as_deref()) {
        ("join", Some([server, "--code", code] | ["--code", code, server])) => join(server, code),
        ("people", Some([])) => people(),
        ("people", Some(["--trust", fingerprint])) => trust(fingerprint),
        ("inbox", Some([])) => inbox(false),
        ("inbox", Some(["--all"])) => inbox(true),
        ("answer", Some([id, "--draft"])) => answer_draft(id, false),
        ("answer", Some([id, "--edit"])) => answer_draft(id, true),
        ("answer", Some([id, text])) => answer(id, text),
        ("cancel", Some([id])) => cancel(id),
        ("confirm", Some([id])) => confirm(id),
        _ => Err(invalid(format!(
            "askt {command}의 인자가 틀림. `askt {command} --help`"
        ))),
    };
    finish(result)
}

pub(super) fn finish(result: Result<u8, Failure>) -> ExitCode {
    match result {
        Ok(code) => ExitCode::from(code),
        Err(f) => {
            note(&f.message);
            ExitCode::from(f.code)
        }
    }
}

fn say(text: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// 줄마다 제어 문자를 글자로 바꿔 표준 오류에 냄
pub(super) fn note(text: &str) {
    let mut out = String::new();
    for (n, line) in text.lines().enumerate() {
        let start = if n == 0 { "askt: " } else { "      " };
        let _ = writeln!(out, "{start}{}", clean_whole(line));
    }
    let _ = std::io::stderr().write_all(out.as_bytes());
}

/// 되풀이해 묻는 동안 서버에 그대로 있는 글의 알림. 한 프로세스에서 한 번만 냄
fn note_once(text: String) {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if said.len() >= MAX_SAID {
        said.clear();
    }
    if !said.contains(&text) {
        note(&text);
        said.insert(text);
    }
}

fn undecided(message: impl Into<String>) -> Failure {
    Failure {
        code: UNDECIDED,
        message: message.into(),
    }
}

impl From<Trouble> for Failure {
    fn from(t: Trouble) -> Self {
        match t {
            Trouble::Offline(why) => undecided(format!("서버에 닿지 못함: {why}")),
            Trouble::Refused(r) if r.error == Refusal::Unauthorized => {
                undecided("서버가 이 기기를 받지 않음. 관리자가 끊었을 수 있음")
            }
            Trouble::Refused(r) => undecided(format!("서버가 거절함: {}", r.message)),
        }
    }
}

/// 받은 글. 줄마다 막대를 붙여 이 도구가 쓴 줄과 섞이지 않게 함
fn quoted(out: &mut String, text: &str) {
    for line in text.lines() {
        let _ = writeln!(out, "    | {}", clean_whole(line));
    }
}

/// `2027-01-02 10:11 UTC`. 날짜 셈은 그레고리력의 400년 주기(146097일)를 씀
pub(super) fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// 나갈 수 있는 글을 가린 것
fn masked(text: &str) -> Result<String, Failure> {
    if text.trim().is_empty() {
        return Err(invalid("보낼 글이 비었음"));
    }
    if text.len() > MAX_TEXT {
        return Err(invalid("글이 16KiB를 넘음"));
    }
    Ok(masker()(text))
}

/// 나가는 글을 가림. 가린 곳이 있으면 보이고 물음. 답이 없으면 보내지 않음
fn leaving(text: &str) -> Result<String, Failure> {
    let masked = masked(text)?;
    if masked == text {
        return Ok(masked);
    }
    let mut shown = String::from("비밀값처럼 보이는 곳을 가림. 나갈 글\n");
    quoted(&mut shown, &masked);
    let _ = write!(shown, "이대로 보낼까요? [y/N] ");
    let _ = std::io::stderr().write_all(shown.as_bytes());
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if !std::io::stdin().is_terminal() {
        let _ = writeln!(std::io::stderr());
    }
    if read.is_ok() && matches!(line.trim(), "y" | "Y" | "yes") {
        Ok(masked)
    } else {
        Err(undecided("보내지 않음"))
    }
}

fn prints(devices: &[Public]) -> String {
    let all: Vec<String> = devices.iter().map(Public::fingerprint).collect();
    all.join(", ")
}

/// 설정 폴더를 잠그고 여는 한 번의 일
pub(super) struct Session {
    home: Home,
    team: Team,
    keys: Keys,
    link: Link,
    state: State,
    /// 서버가 방금 알린 사람과 기기. 닿지 못했으면 없음
    directory: Option<BTreeMap<String, Vec<Public>>>,
}

fn cpu() -> Result<(), Failure> {
    if askt_seal::is_cpu_supported() {
        return Ok(());
    }
    Err(undecided(
        "이 CPU에는 암호에 필요한 명령이 없어 동료에게 묻기를 쓰지 못함",
    ))
}

/// 봉할 글
struct Text<'a> {
    text: &'a str,
    by: WrittenBy,
    repo: Option<String>,
}

impl Session {
    pub(super) fn open() -> Result<Self, Failure> {
        cpu()?;
        let home = Home::open()?;
        let (Some(team), Some(keys)) = (home.team()?, home.keys()?) else {
            return Err(invalid(
                "아직 팀에 들어가지 않음. 먼저 `askt join <주소> --code <초대 코드>`",
            ));
        };
        let mut state = home.state()?;
        let old = now().saturating_sub(REMEMBER);
        state.seen.retain(|_, at| *at >= old);
        state.questions.retain(|q| q.at >= old);
        let old = now().saturating_sub(KEEP_PROPOSED);
        state.proposed.retain(|p| p.at >= old);
        Ok(Self {
            link: Link::new(team.server.clone()),
            home,
            team,
            keys,
            state,
            directory: None,
        })
    }

    pub(super) fn save(&self) -> Result<(), Failure> {
        self.home.set_state(&self.state)
    }

    /// 서버의 사람 목록을 받고, 처음 보는 사람의 기기를 기억함
    fn refresh(&mut self) -> Result<(), Failure> {
        if self.directory.is_some() {
            return Ok(());
        }
        let People { people } = self.link.call(&self.keys, PEOPLE, &())?;
        let mut directory = BTreeMap::new();
        for person in people {
            let devices: Result<Vec<Public>, _> =
                person.devices.iter().map(Public::from_wire).collect();
            let devices = devices.map_err(|e| undecided(format!("서버가 준 {e}")))?;
            if !devices.is_empty() && !self.state.known.contains_key(&person.name) {
                note(&format!(
                    "{}의 열쇠를 처음 봄. 지문을 본인에게 다른 길로 견줘 보세요\n{}",
                    person.name,
                    prints(&devices)
                ));
                self.state
                    .known
                    .insert(person.name.clone(), person.devices.clone());
            }
            directory.insert(person.name, devices);
        }
        self.directory = Some(directory);
        self.save()
    }

    fn known(&self, name: &str) -> Vec<Public> {
        let wire = self.state.known.get(name).map(Vec::as_slice);
        wire.unwrap_or_default()
            .iter()
            .filter_map(|d| Public::from_wire(d).ok())
            .collect()
    }

    /// 서버가 알린 기기 가운데 아직 믿지 않는 것
    fn strange(&self, name: &str) -> Vec<Public> {
        let known = self.known(name);
        let listed = self.directory.as_ref().and_then(|d| d.get(name));
        listed
            .into_iter()
            .flatten()
            .filter(|d| !known.contains(d))
            .copied()
            .collect()
    }

    /// 글을 봉할 기기. 모르는 이름이거나 열쇠가 바뀌었으면 보내지 않음
    fn recipients(&self, name: &str) -> Result<Vec<Public>, Failure> {
        if name == self.team.name {
            return Err(invalid("나에게는 보낼 수 없음"));
        }
        let known = self.known(name);
        let listed = match &self.directory {
            Some(directory) => directory.get(name).cloned().unwrap_or_default(),
            None => known.clone(),
        };
        if listed.is_empty() {
            return Err(self.nobody(name));
        }
        let strange = self.strange(name);
        if !strange.is_empty() {
            return Err(undecided(changed(name, &known, &strange)));
        }
        Ok(listed)
    }

    fn nobody(&self, name: &str) -> Failure {
        let mut names: Vec<&String> = match &self.directory {
            Some(directory) => directory.keys().collect(),
            None => self.state.known.keys().collect(),
        };
        names.retain(|n| **n != self.team.name);
        names.sort_by_key(|n| distance(n, name));
        let mut why = format!("{name}이라는 팀원이 없어 보내지 않음");
        if self.directory.is_none() {
            why.push_str("(기억한 이름만 봄)");
        }
        if !names.is_empty() {
            let near: Vec<&str> = names.iter().take(SHOWN_NAMES).map(|n| n.as_str()).collect();
            let _ = write!(why, "\n비슷한 이름: {}", near.join(", "));
        }
        invalid(why)
    }

    /// 봉해서 보낼 글에 더함. 아직 나가지 않음
    fn write(
        &mut self,
        kind: Kind,
        question: &str,
        to: &str,
        devices: &[Public],
        text: Text<'_>,
    ) -> Result<(), Failure> {
        let broken = |e: askt_seal::Error| undecided(format!("봉하지 못함: {e}"));
        let id = hex(&random::<16>().map_err(broken)?);
        let body = serde_json::to_string(&Body {
            text: text.text.to_owned(),
            repo: text.repo,
        })
        .expect("글뿐임");
        let mut letters: Vec<Letter> = Vec::new();
        for device in devices {
            let head = Head {
                v: PROTOCOL_VERSION,
                id: id.clone(),
                question: question.to_owned(),
                kind: kind.clone(),
                by: text.by.clone(),
                from: self.team.name.clone(),
                from_device: self.keys.public().id(),
                to: to.to_owned(),
                to_device: device.id(),
                at: now(),
            };
            letters.push(seal(&self.keys, &head, device, &body).map_err(broken)?);
        }
        self.state.outbox.push(Waiting {
            question: question.to_owned(),
            kind,
            letters,
        });
        Ok(())
    }

    /// 남겨 둔 글을 차례로 보냄. 서버가 저장했다고 한 것만 지움
    fn flush(&mut self) -> Result<(), Failure> {
        let mut at = 0;
        while let Some(waiting) = self.state.outbox.get(at) {
            let letters = waiting.letters.clone();
            let (question, kind) = (waiting.question.clone(), waiting.kind.clone());
            match self.link.call::<()>(&self.keys, SEND, &Send { letters }) {
                Ok(()) => {
                    self.state.outbox.remove(at);
                }
                // 내일 다시 하면 되는 것
                Err(Trouble::Refused(r)) if r.error == Refusal::Limit => {
                    note_once(format!("{question} 아직 보내지 못함: {}", r.message));
                    at += 1;
                    continue;
                }
                // 나간 적이 없는 질문의 취소. 서버에 거둘 것이 없음
                Err(Trouble::Refused(r))
                    if r.error == Refusal::Question && kind == Kind::Cancel =>
                {
                    self.state.outbox.remove(at);
                }
                // 다시 해도 같은 것
                Err(Trouble::Refused(r))
                    if matches!(
                        r.error,
                        Refusal::Recipient
                            | Refusal::Question
                            | Refusal::Invalid
                            | Refusal::TooLarge
                    ) =>
                {
                    self.state.outbox.remove(at);
                    self.undo(&question, &kind);
                    note(&format!("{question} 보내지 못해 버림: {}", r.message));
                }
                Err(t) => return Err(t.into()),
            }
            self.save()?;
        }
        Ok(())
    }

    /// 나가지 못한 글이 나간 것처럼 남지 않게 함
    fn undo(&mut self, question: &str, kind: &Kind) {
        for q in self.state.questions.iter_mut().filter(|q| q.id == question) {
            match kind {
                Kind::Question => q.closed = true,
                Kind::Answer => q.answered = false,
                _ => {}
            }
        }
    }

    fn is_waiting(&self, question: &str, kind: &Kind) -> bool {
        self.state
            .outbox
            .iter()
            .any(|w| w.question == question && w.kind == *kind)
    }

    /// 새 글을 받아 적은 뒤에 받았다고 알림. 적고 알리기 전에 멈추면 다음에 또 오지만 번호로
    /// 알아봄
    fn receive(&mut self) -> Result<(), Failure> {
        let mut after = 0;
        for _ in 0..MAX_PAGES {
            let got: Fetched = self.link.call(&self.keys, FETCH, &Fetch { after })?;
            let Some(last) = got.letters.last() else {
                break;
            };
            after = last.seq;
            // 앞에 받은 목록에는 그 뒤에 들어온 사람이 없어, 그 글을 모르는 기기의 것으로 버리게 됨
            self.directory = None;
            self.refresh()?;
            let mut ids = Vec::new();
            for stored in &got.letters {
                ids.extend(self.take(&stored.letter));
            }
            self.save()?;
            self.link.call::<()>(&self.keys, ACK, &Ack { ids })?;
        }
        Ok(())
    }

    pub(super) fn sync(&mut self) -> Result<(), Failure> {
        self.flush()?;
        self.receive()
    }

    /// 편지 하나를 확인해 적음. 서버에서 지워도 되면 그 번호를, 남겨 둘 것이면 없음을 냄
    fn take(&mut self, letter: &Letter) -> Option<String> {
        // 서명을 확인하기 전이라 누구의 열쇠로 확인할지를 고르는 데만 씀
        let Ok(claimed) = serde_json::from_str::<Head>(&letter.head) else {
            note_once("읽을 수 없는 글이 서버에 있음".to_owned());
            return None;
        };
        if claimed.v != PROTOCOL_VERSION || matches!(claimed.kind, Kind::Unrecognized(_)) {
            note_once("이 판이 모르는 글이 있음. 새 판이 필요함".to_owned());
            return None;
        }
        if self.state.seen.contains_key(&claimed.id) {
            return Some(claimed.id);
        }
        let by = |d: &Public| d.id() == claimed.from_device;
        let known = self.known(&claimed.from);
        let strange = self.strange(&claimed.from);
        let Some(from) = known.iter().copied().find(by) else {
            if strange.iter().any(by) {
                note_once(format!(
                    "온 글 하나를 보이지 않고 서버에 남겨 둠. {}",
                    changed(&claimed.from, &known, &strange)
                ));
                return None;
            }
            note("모르는 기기가 쓴 글 하나를 버림");
            return Some(claimed.id);
        };
        match self.accept(letter, &from) {
            Ok(head) => {
                self.state.seen.insert(head.id.clone(), head.at);
                Some(head.id)
            }
            Err(why) => {
                note(&format!("확인하지 못한 글 하나를 버림: {why}"));
                Some(claimed.id)
            }
        }
    }

    fn accept(&mut self, letter: &Letter, from: &Public) -> Result<Head, String> {
        let (head, body) = open(&self.keys, letter, from).map_err(|e| e.to_string())?;
        if head.to != self.team.name {
            return Err("받는 사람이 내가 아님".into());
        }
        if !is_question(&head.question) {
            return Err("질문 번호의 모양이 틀림".into());
        }
        let now = now();
        if head.at > now + 2 * CLOCK_SECONDS || head.at + OLDEST < now {
            return Err("쓴 때가 앞날이거나 너무 오래됨".into());
        }
        let Body { text, repo } = serde_json::from_str(&body).map_err(|_| "모양이 틀림")?;
        let found = self
            .state
            .questions
            .iter_mut()
            .find(|q| q.id == head.question);
        match (&head.kind, found) {
            (Kind::Question, None) => self.state.questions.push(Question {
                id: head.question.clone(),
                with: head.from.clone(),
                mine: false,
                text,
                by: head.by.clone(),
                repo,
                at: head.at,
                closed: false,
                answered: false,
                answers: Vec::new(),
                draft: None,
            }),
            (Kind::Answer, Some(q)) if q.mine && q.with == head.from => q.answers.push(Answer {
                text,
                by: head.by.clone(),
                at: head.at,
                shown: false,
                told: false,
            }),
            (Kind::Cancel, Some(q)) if !q.mine && q.with == head.from => {
                q.closed = true;
                let id = q.id.clone();
                self.state.outbox.retain(|w| w.question != id);
                note(&format!("{}의 질문 {id}는 취소됨", head.from));
            }
            // 질문을 가져가기 전에 취소된 것. 뒤에 질문이 와도 열지 않게 적어 둠
            (Kind::Cancel, None) => self.state.questions.push(Question {
                id: head.question.clone(),
                with: head.from.clone(),
                mine: false,
                text: String::new(),
                by: head.by.clone(),
                repo: None,
                at: head.at,
                closed: true,
                answered: false,
                answers: Vec::new(),
                draft: None,
            }),
            _ => return Err("이 기기에서 묻거나 받은 질문의 글이 아님".into()),
        }
        Ok(head)
    }

    fn question(&mut self, id: &str) -> Option<&mut Question> {
        self.state.questions.iter_mut().find(|q| q.id == id)
    }

    /// 아직 초안을 만들어 보지 않은 질문 하나의 번호, 글, 저장소의 첫 커밋
    pub(super) fn undrafted(&self) -> Option<(String, String, Option<String>)> {
        let mut all = self.state.questions.iter();
        let q = all.find(|q| is_open(q) && q.draft.is_none())?;
        Some((q.id.clone(), q.text.clone(), q.repo.clone()))
    }

    /// 켠 저장소가 바뀌었으니 저장소를 정하지 못한 질문을 다시 보게 함
    pub(super) fn forget_unplaced(&mut self) {
        for q in &mut self.state.questions {
            if matches!(q.draft, Some(Drafted::Unplaced(_))) {
                q.draft = None;
            }
        }
    }

    /// 만드는 사이에 취소됐거나 답한 질문이면 버리고 거짓
    pub(super) fn set_draft(&mut self, id: &str, draft: Drafted) -> Result<bool, Failure> {
        let Some(q) = self.question(id).filter(|q| is_open(q)) else {
            return Ok(false);
        };
        q.draft = Some(draft);
        self.save()?;
        Ok(true)
    }
}

/// 내가 받았고 아직 답하지 않은 질문
fn is_open(q: &Question) -> bool {
    !q.mine && !q.closed && !q.answered && !q.text.is_empty()
}

fn changed(name: &str, known: &[Public], strange: &[Public]) -> String {
    format!(
        "{name}의 열쇠가 기억한 것과 다름\n기억한 지문: {}\n새 지문: {}\n\
         본인에게 다른 길로 물어 새 지문이 맞으면 `askt people --trust <새 지문>`",
        prints(known),
        prints(strange)
    )
}

/// `q-`와 16진수 10자리. 화면에 그대로 나가고 사람이 명령에 옮겨 적는 값임
pub(super) fn is_question(id: &str) -> bool {
    id.strip_prefix("q-").is_some_and(|hex| {
        hex.len() == 10
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// 글자 하나를 넣거나 빼거나 바꾸는 횟수
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut before = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let change = before + usize::from(x != *y);
            before = row[j + 1];
            row[j + 1] = change.min(row[j] + 1).min(before + 1);
        }
    }
    row[b.len()]
}

fn join(server: &str, code: &str) -> Result<u8, Failure> {
    cpu()?;
    let server = address(server).map_err(invalid)?;
    let home = Home::open()?;
    if home.team()?.is_some() {
        return Err(invalid(format!(
            "이미 팀에 들어가 있음. 다른 팀이면 ASKT_HOME을 달리함({})",
            home.dir().display()
        )));
    }
    // 서버의 답을 받지 못하고 끝났으면 같은 열쇠로 다시 물음. 코드는 처음 쓴 기기에만 답함
    let keys = match home.keys()? {
        Some(keys) => keys,
        None => home.make_keys()?,
    };
    let device = keys.public().wire();
    let join = Join {
        code: code.to_owned(),
        device: device.clone(),
    };
    let Joined { name } = Link::new(server.clone()).call(&keys, JOIN, &join)?;
    // 내 이름으로 다른 기기가 나타나면 알 수 있게 내 것도 기억함
    let mut state = State::default();
    state.known.insert(name.clone(), vec![device]);
    home.set_state(&state)?;
    home.set_team(&Team {
        server,
        name: name.clone(),
    })?;
    say(&format!(
        "{}로 들어감\n이 기기의 지문: {}\n동료가 물으면 이 지문을 알려 주세요\n",
        clean_whole(&name),
        keys.public().fingerprint()
    ));
    Ok(OK)
}

fn people() -> Result<u8, Failure> {
    let mut s = Session::open()?;
    let reached = s.refresh();
    let names: Vec<String> = match &s.directory {
        Some(directory) => directory.keys().cloned().collect(),
        None => s.state.known.keys().cloned().collect(),
    };
    let mut out = String::new();
    for name in names {
        let me = if name == s.team.name { " (나)" } else { "" };
        let _ = writeln!(out, "{}{me}", clean_whole(&name));
        let strange = s.strange(&name);
        let listed = s.directory.as_ref().and_then(|d| d.get(&name)).cloned();
        for device in listed.unwrap_or_else(|| s.known(&name)) {
            let mark = if device == s.keys.public() {
                "  이 기기"
            } else if !strange.contains(&device) {
                ""
            } else if name == s.team.name {
                "  기억한 것과 다름. 내가 등록하지 않았으면 관리자에게 알려야 함"
            } else {
                "  기억한 것과 다름. 이 사람에게는 보내지 않음"
            };
            let _ = writeln!(out, "  {}{mark}", device.fingerprint());
        }
    }
    say(&out);
    reached?;
    Ok(OK)
}

fn trust(fingerprint: &str) -> Result<u8, Failure> {
    only_by_person("열쇠의 주인에게 지문을 물어 확인한 사람이 터미널에서 직접 침")?;
    let mut s = Session::open()?;
    s.refresh()?;
    let wanted = fingerprint.replace('-', "").to_lowercase();
    let directory = s.directory.iter().flatten();
    let found = directory
        .flat_map(|(name, devices)| devices.iter().map(move |d| (name.clone(), *d)))
        .find(|(_, device)| device.fingerprint().replace('-', "") == wanted);
    let Some((name, device)) = found else {
        return Err(invalid(
            "서버가 알린 기기 가운데 그 지문이 없음. 지문을 끝까지 적어야 함",
        ));
    };
    if !s.known(&name).contains(&device) {
        let known = s.state.known.entry(name.clone()).or_default();
        known.push(device.wire());
        s.save()?;
    }
    say(&format!(
        "{}의 기기 {}를 믿음\n",
        clean_whole(&name),
        device.fingerprint()
    ));
    Ok(OK)
}

/// `askt ask <사람> "<질문>"`
pub(super) fn ask(o: &Options, to: &To) -> Result<u8, Failure> {
    only_by_person(
        "사람이 터미널에서 직접 치거나, MCP 도구 `ask_person`으로 남긴 글을 사람이 \
         `askt confirm`으로 보냄. 저장소에서만 찾으려면 `askt ask --local`",
    )?;
    // 이름이 틀렸거나 열쇠가 바뀌었으면 AI를 부르기 전에 그만둠
    addressed(&to.name)?;
    if !to.direct {
        let direct = "저장소를 보지 않고 바로 보내려면 --direct";
        let local = ask::answer(o).map_err(|f| Failure {
            code: f.code,
            message: format!("{}\n저장소를 보지 못해 보내지 않음. {direct}", f.message),
        })?;
        say(&local.text);
        match local.standing {
            Standing::Enough => {
                say(&format!(
                    "\n저장소에 답이 있어 {}에게 보내지 않음. 그래도 물으려면 --direct\n",
                    clean_whole(&to.name)
                ));
                return Ok(OK);
            }
            Standing::Stopped => {
                return Err(undecided(format!(
                    "저장소를 다 보지 못해 보내지 않음. {direct}"
                )));
            }
            Standing::Short => say("\n저장소로는 모자람\n"),
        }
    }
    let text = leaving(&o.question)?;
    let repo = to.repo.as_deref().and_then(first_commit);

    let id = new_question()?;
    let question = Proposed {
        id: id.clone(),
        to: to.name.clone(),
        text,
        repo,
        at: now(),
    };
    let (mut s, devices) = addressed(&to.name)?;
    if !s.send_question(question, &devices, WrittenBy::Person)? {
        return Ok(UNDECIDED);
    }
    drop(s);

    let until = Instant::now() + to.wait;
    let reached = loop {
        // 기다리는 동안 다른 `askt`가 쓸 수 있게 물을 때만 잠금
        let mut s = Session::open()?;
        let reached = s.receive();
        if let Some(out) = s.new_answers(Some(&id)) {
            say(&out);
            s.save()?;
            return Ok(OK);
        }
        drop(s);
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break reached;
        }
        std::thread::sleep(POLL.min(left));
    };
    if let Err(f) = reached {
        note(&f.message);
    }
    say(&format!(
        "아직 답이 없음. 답은 `askt inbox`, 거두려면 `askt cancel {id}`\n"
    ));
    Ok(UNDECIDED)
}

fn new_question() -> Result<String, Failure> {
    let random = random::<5>().map_err(|e| undecided(e.to_string()))?;
    Ok(format!("q-{}", hex(&random)))
}

impl Session {
    /// 적고 보냄. 아직 나가지 않았으면 거짓
    fn send_question(
        &mut self,
        question: Proposed,
        devices: &[Public],
        by: WrittenBy,
    ) -> Result<bool, Failure> {
        let Proposed {
            id, to, text, repo, ..
        } = question;
        let leaves = Text {
            text: &text,
            by: by.clone(),
            repo: repo.clone(),
        };
        self.write(Kind::Question, &id, &to, devices, leaves)?;
        self.state.proposed.retain(|p| p.id != id);
        self.state.questions.push(Question {
            id: id.clone(),
            with: to.clone(),
            mine: true,
            text,
            by,
            repo,
            at: now(),
            closed: false,
            answered: false,
            answers: Vec::new(),
            draft: None,
        });
        self.save()?;
        sent(self, &id, &Kind::Question, &to)
    }

    fn proposed(&self, id: &str) -> Option<Proposed> {
        self.state.proposed.iter().find(|p| p.id == id).cloned()
    }

    /// 물은 번호들에 온 답. 알린 것으로 적으므로 같은 답을 두 번 알리지 않음
    pub(super) fn arrived(&mut self, asked: &BTreeSet<String>) -> Result<Arrival, Failure> {
        let mut came = Vec::new();
        let mut waiting = self.state.proposed.iter().any(|p| asked.contains(&p.id));
        let mine = self.state.questions.iter_mut();
        for q in mine.filter(|q| q.mine && asked.contains(&q.id)) {
            waiting |= !q.closed && q.answers.is_empty();
            let mut fresh = false;
            for answer in q.answers.iter_mut().filter(|a| !a.shown && !a.told) {
                answer.told = true;
                fresh = true;
            }
            if fresh {
                came.push((q.with.clone(), q.id.clone()));
            }
        }
        if !came.is_empty() {
            self.save()?;
            return Ok(Arrival::Came(came));
        }
        Ok(if waiting {
            Arrival::Waiting
        } else {
            Arrival::Nothing
        })
    }
}

/// 훅이 기다리는 질문들의 지금
pub(super) enum Arrival {
    /// 답한 사람과 질문 번호
    Came(Vec<(String, String)>),
    Waiting,
    /// 내가 물은 것이 아니거나, 거뒀거나, 이미 알렸거나 읽음
    Nothing,
}

/// AI가 물으려는 글을 적어 둠. 보내지 않고 서버와 말하지도 않음
pub(super) fn propose(to: &str, question: String, repo: &Path) -> Result<Proposed, Failure> {
    let text = masked(&asked(Some(question))?)?;
    let repo = first_commit(repo);
    let mut s = Session::open()?;
    s.recipients(to)?;
    if s.state.proposed.len() >= MAX_PROPOSED {
        return Err(undecided(format!(
            "확인을 기다리는 질문이 이미 {MAX_PROPOSED}개라 남기지 않음"
        )));
    }
    let left = Proposed {
        id: new_question()?,
        to: to.to_owned(),
        text,
        repo,
        at: now(),
    };
    s.state.proposed.push(left.clone());
    s.save()?;
    Ok(left)
}

/// AI가 남긴 질문을 사람이 보고 보냄
fn confirm(id: &str) -> Result<u8, Failure> {
    let mut terminal = Terminal::open()?;
    let missing = || invalid("내 AI가 남긴 질문 가운데 그 번호가 없음. `askt inbox`");
    let question = Session::open()?.proposed(id).ok_or_else(missing)?;
    let mut shown = format!(
        "{}에게 나갈 글. AI가 쓴 것으로 적혀 나감\n",
        clean_whole(&question.to)
    );
    quoted(&mut shown, &question.text);
    if !terminal.agrees(&shown, "이대로 보낼까요?")? {
        return Err(undecided(format!(
            "보내지 않음. 버리려면 `askt cancel {id}`"
        )));
    }
    let (mut s, devices) = addressed(&question.to)?;
    // 묻는 사이에 다른 터미널에서 보냈거나 버렸을 수 있음
    let question = s.proposed(id).ok_or_else(missing)?;
    Ok(if s.send_question(question, &devices, WrittenBy::Ai)? {
        OK
    } else {
        UNDECIDED
    })
}

/// 질문에 함께 적는, 어느 저장소의 것인지. 상대도 그 저장소를 가졌을 때만 알아봄. 저장소가 아니거나
/// 원격 기본 브랜치를 모르면 적지 않음
fn first_commit(repo: &Path) -> Option<String> {
    match Repo::open(repo).and_then(|r| r.first_commit()) {
        Ok(first) => first.map(|c| c.as_str().to_owned()),
        Err(Error::NotARepository(_) | Error::NoDefaultBranch) => None,
        Err(e) => {
            note(&format!("어느 저장소의 질문인지 적지 못함: {e}"));
            None
        }
    }
}

/// 이름과 열쇠를 확인한 세션. 서버에 닿지 못하면 기억한 열쇠로 봉함
fn addressed(name: &str) -> Result<(Session, Vec<Public>), Failure> {
    let mut s = Session::open()?;
    if let Err(f) = s.refresh() {
        note(&f.message);
    }
    let devices = s.recipients(name)?;
    Ok((s, devices))
}

/// 보내고 결과를 알림. 서버가 저장했다고 하지 않았으면 「보냄」이라고 하지 않음
fn sent(s: &mut Session, id: &str, kind: &Kind, to: &str) -> Result<bool, Failure> {
    let reached = s.flush();
    if s.is_waiting(id, kind) {
        if let Err(f) = &reached {
            note(&f.message);
        }
        say(&format!(
            "{id} 아직 나가지 않음. 이 컴퓨터에 남겨 두고 다음 askt 명령 때 다시 해 봄\n"
        ));
        return Ok(false);
    }
    // 서버가 받지 않아 버렸으면 `flush`가 까닭을 이미 적음
    let gone = s.question(id).is_some_and(|q| match kind {
        Kind::Answer => !q.answered,
        _ => q.closed,
    });
    if gone {
        return Ok(false);
    }
    say(&format!("{}에게 보냄 ({id})\n", clean_whole(to)));
    Ok(true)
}

impl Session {
    /// 아직 보이지 않은 답을 글로 만들고 보인 것으로 적음
    fn new_answers(&mut self, only: Option<&str>) -> Option<String> {
        let mut out = String::new();
        for q in self.state.questions.iter_mut() {
            if only.is_some_and(|id| id != q.id) {
                continue;
            }
            for answer in q.answers.iter_mut().filter(|a| !a.shown) {
                write_answer(&mut out, &q.id, &q.with, &q.text, answer);
                answer.shown = true;
            }
        }
        if out.is_empty() {
            return None;
        }
        let _ = writeln!(out, "{NOTICE}");
        Some(out)
    }
}

fn write_answer(out: &mut String, id: &str, with: &str, question: &str, answer: &Answer) {
    let (with, at) = (clean_whole(with), utc(answer.at));
    let _ = match answer.by {
        WrittenBy::Person => writeln!(out, "{with}의 답 ({id}, {at})"),
        _ => writeln!(
            out,
            "{with}의 AI가 쓴 답 ({id}, {at})\n  보낸 사람이 맞다고 확인한 것은 아님"
        ),
    };
    let _ = writeln!(out, "  내 질문");
    quoted(out, question);
    let _ = writeln!(out, "  답");
    quoted(out, &answer.text);
}

fn inbox(all: bool) -> Result<u8, Failure> {
    let mut s = Session::open()?;
    let reached = s.sync();
    let mut out = String::new();
    let open: Vec<&Question> = s
        .state
        .questions
        .iter()
        .filter(|q| !q.mine && !q.text.is_empty())
        .filter(|q| all || !q.closed && !q.answered)
        .collect();
    if !open.is_empty() {
        let _ = writeln!(out, "받은 질문 {}개", open.len());
        for q in &open {
            let mark = match (q.closed, q.answered) {
                (true, _) => " 취소됨",
                (_, true) => " 답함",
                _ => "",
            };
            let by = match q.by {
                WrittenBy::Person => "",
                _ => "의 AI가 쓴 질문",
            };
            let _ = writeln!(
                out,
                "  {} {}{by}, {}{mark}",
                q.id,
                clean_whole(&q.with),
                utc(q.at)
            );
            quoted(&mut out, &q.text);
            if is_open(q) {
                write_draft(&mut out, &q.id, q.draft.as_ref());
            }
        }
        let _ = writeln!(out, "{NOTICE}\n답하기: askt answer <질문 번호> \"<답>\"");
    }
    if all {
        for q in s.state.questions.iter().filter(|q| q.mine) {
            for answer in &q.answers {
                write_answer(&mut out, &q.id, &q.with, &q.text, answer);
            }
        }
        for q in &mut s.state.questions {
            q.answers.iter_mut().for_each(|a| a.shown = true);
        }
    } else if let Some(answers) = s.new_answers(None) {
        out.push_str(&answers);
    }
    for q in s.state.questions.iter().filter(|q| q.mine && !q.closed) {
        if q.answers.is_empty() {
            let waiting = if s.is_waiting(&q.id, &Kind::Question) {
                "아직 나가지 않음"
            } else {
                "답을 기다림"
            };
            let _ = writeln!(out, "{} {}에게 물음, {waiting}", q.id, clean_whole(&q.with));
        }
    }
    if !s.state.proposed.is_empty() {
        let _ = writeln!(out, "내 AI가 물으려는 것. 확인하기 전에는 나가지 않음");
        for p in &s.state.proposed {
            let _ = writeln!(out, "  {} {}에게, {}", p.id, clean_whole(&p.to), utc(p.at));
            quoted(&mut out, &p.text);
            let _ = writeln!(out, "    보고 보내기: askt confirm {}", p.id);
        }
    }
    if out.is_empty() {
        out.push_str("새로 온 것이 없음\n");
    }
    say(&out);
    // 보이기 전에 멈추면 다음에 다시 보이도록 보인 뒤에 적음
    s.save()?;
    reached?;
    Ok(OK)
}

fn write_draft(out: &mut String, id: &str, draft: Option<&Drafted>) {
    let _ = match draft {
        None => return,
        Some(Drafted::Unplaced(why) | Drafted::Failed(why)) => {
            writeln!(out, "    초안 없음: {}", clean_whole(why))
        }
        Some(Drafted::Written(draft)) => {
            let _ = writeln!(out, "    AI 초안(보내지 않음)");
            for line in draft.screen.lines() {
                let _ = writeln!(out, "      {}", clean_whole(line));
            }
            writeln!(
                out,
                "    그대로 보내기: askt answer {id} --draft\n    고쳐 보내기: askt answer {id} --edit"
            )
        }
    };
}

/// 초안을 그대로, 또는 편집기로 고쳐 보냄. 나갈 글을 늘 보이고 사람이 터미널에서 답해야 보냄
fn answer_draft(id: &str, edit: bool) -> Result<u8, Failure> {
    let mut terminal = Terminal::open()?;
    let (question, draft, folder) = {
        let mut s = Session::open()?;
        if let Err(f) = s.sync() {
            note(&f.message);
        }
        let folder = s.home.dir().join(format!("edit-{}", std::process::id()));
        let q = s.answerable(id)?;
        if q.answered {
            return Err(invalid("이미 답한 질문임"));
        }
        let Some(Drafted::Written(draft)) = q.draft.clone() else {
            return Err(invalid(
                "이 질문에는 초안이 없음. `asktd`가 켠 저장소의 질문에만 만듦",
            ));
        };
        (q.text.clone(), draft, folder)
    };
    let Written { text, doubts, .. } = draft;
    let edited = match edit {
        true => Some(edited(&terminal, &folder, &text)?).filter(|new| new.trim() != text.trim()),
        false => None,
    };
    let (text, by) = match edited {
        Some(new) => (masked(&new)?, WrittenBy::Person),
        None => (masked(&text)?, WrittenBy::Ai),
    };
    let mut shown = String::from("질문\n");
    quoted(&mut shown, &question);
    shown.push_str(match by {
        WrittenBy::Ai => "나갈 글. AI가 쓴 것으로 적혀 나감\n",
        _ => "나갈 글. 내가 쓴 것으로 적혀 나감\n",
    });
    quoted(&mut shown, &text);
    let mut agreed = terminal.agrees(&shown, "이대로 보낼까요?")?;
    if agreed && by == WrittenBy::Ai && !doubts.is_empty() {
        let mut shown = String::new();
        for doubt in &doubts {
            let _ = writeln!(shown, "  {}", clean_whole(doubt));
        }
        agreed = terminal.agrees(&shown, "그래도 그대로 보낼까요?")?;
    }
    if !agreed {
        return Err(undecided("보내지 않음"));
    }
    deliver(id, &text, by)
}

/// 나만 여는 빈 폴더에서 고치고 폴더째 지움. 편집기가 옆에 남기는 파일도 함께 지워짐
fn edited(terminal: &Terminal, folder: &Path, text: &str) -> Result<String, Failure> {
    let failed = |e: std::io::Error| undecided(format!("초안을 고치지 못함: {e}"));
    DirBuilder::new()
        .mode(0o700)
        .create(folder)
        .map_err(failed)?;
    let file = folder.join("answer.txt");
    let new = std::fs::write(&file, text)
        .map_err(failed)
        .and_then(|()| terminal.edit(&file))
        .and_then(|()| std::fs::read_to_string(&file).map_err(failed));
    std::fs::remove_dir_all(folder).map_err(failed)?;
    new
}

fn answer(id: &str, text: &str) -> Result<u8, Failure> {
    only_by_person(
        "사람이 터미널에서 직접 치거나, `asktd`가 둔 초안을 `askt answer <질문 번호> --draft`로 \
         보고 보냄",
    )?;
    // 묻는 동안 잠그지 않게 가림 확인을 먼저 함
    deliver(id, &leaving(text)?, WrittenBy::Person)
}

impl Session {
    /// 답할 수 있는 받은 질문
    fn answerable(&mut self, id: &str) -> Result<&mut Question, Failure> {
        match self.question(id).filter(|q| !q.mine) {
            None => Err(invalid("받은 질문 가운데 그 번호가 없음. `askt inbox`")),
            Some(q) if q.closed => Err(invalid("취소된 질문임")),
            Some(q) => Ok(q),
        }
    }
}

fn deliver(id: &str, text: &str, by: WrittenBy) -> Result<u8, Failure> {
    let mut s = Session::open()?;
    // 취소됐는지 먼저 봄. 닿지 못하면 남겨 두었다가 보내며, 그때 서버가 알림
    if let Err(f) = s.sync() {
        note(&f.message);
    }
    let with = s.answerable(id)?.with.clone();
    if let Err(f) = s.refresh() {
        note(&f.message);
    }
    let devices = s.recipients(&with)?;
    let leaves = Text {
        text,
        by,
        repo: None,
    };
    s.write(Kind::Answer, id, &with, &devices, leaves)?;
    if let Some(q) = s.question(id) {
        q.answered = true;
    }
    s.save()?;
    Ok(if sent(&mut s, id, &Kind::Answer, &with)? {
        OK
    } else {
        UNDECIDED
    })
}

fn cancel(id: &str) -> Result<u8, Failure> {
    let mut s = Session::open()?;
    if s.proposed(id).is_some() {
        s.state.proposed.retain(|p| p.id != id);
        s.save()?;
        say(&format!("{id}를 버림. 나간 적 없음\n"));
        return Ok(OK);
    }
    if let Err(f) = s.refresh() {
        note(&f.message);
    }
    let Some(q) = s.question(id).filter(|q| q.mine) else {
        return Err(invalid("내가 보낸 질문 가운데 그 번호가 없음"));
    };
    if q.closed {
        return Err(invalid("이미 거둔 질문임"));
    }
    let with = q.with.clone();
    q.closed = true;
    // 나가지 않은 질문은 여기서 끝남. 닿았는지 모르는 것도 있어 취소는 늘 보냄
    s.state.outbox.retain(|w| w.question != id);
    // 거두는 글에는 내용이 없어, 바뀐 열쇠가 있어도 믿는 기기에는 보냄
    let known = s.known(&with);
    let listed = s.directory.as_ref().and_then(|d| d.get(&with)).cloned();
    let devices: Vec<Public> = match listed {
        Some(listed) => listed.into_iter().filter(|d| known.contains(d)).collect(),
        None => known,
    };
    if !devices.is_empty() {
        let leaves = Text {
            text: "",
            by: WrittenBy::Person,
            repo: None,
        };
        s.write(Kind::Cancel, id, &with, &devices, leaves)?;
    }
    s.save()?;
    let reached = s.flush();
    if s.is_waiting(id, &Kind::Cancel) {
        if let Err(f) = &reached {
            note(&f.message);
        }
        say(&format!(
            "{id}를 여기서는 거둠. 서버에는 다음 askt 명령 때 알림\n"
        ));
        return Ok(UNDECIDED);
    }
    say(&format!(
        "{id}를 거둠. 이미 읽었으면 상대의 화면에서 되돌릴 수는 없음\n"
    ));
    Ok(OK)
}
