//! `askt draft`: 남이 보낸 질문에 답의 초안 하나를 만듦. 아무에게도 보내지 않음.
//!
//! 저장소마다 켠 때에만 답함. 최근 Claude Code 세션을 복사해 읽기 도구만 주고 묻고(`copy`),
//! 복사할 수 없으면 `askt ask --local --records`와 같은 길로 답함. 둘을 잇달아 부르지는 않음

use crate::ai::watch_signals;
use crate::ask::{
    self, DEFAULT_SECONDS, Found, Options, Outcome, Spent, TOOL_MARK, claude_of, cost_line,
    dollars, mark, masker, one_blank, think, write_lines,
};
use crate::copy::{self, Copied, pick};
use crate::limits::{DAILY_COST, Limits, Mode};
use crate::records::Folders;
use crate::verify::{
    Failure, UNDECIDED, clean, clean_whole, git_failure, invalid, is_unsafe, short,
};
use askt_evidence::{CommitId, Mask, Repo};
use askt_proto::Status;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// 초안 하나의 비용 상한(시작값). 문맥 10만 토큰을 캐시 없이 다시 읽는 값에 여유를 둔 것
const DEFAULT_COST: f64 = 0.50;
/// 복사하는 대화의 크기(시작값)
const DEFAULT_CONTEXT: u64 = 100_000;

const USAGE: &str = "사용법: askt draft [<옵션>] \"<질문>\"
        askt draft --mode off|ask [--repo <폴더>]

남이 보낸 질문에 답의 초안을 하나 씀. 아무에게도 보내지 않고 화면에만 냄

  --repo <폴더>      저장소의 맨 위 폴더. 기본은 현재 폴더
  --mode <방식>      이 저장소의 방식을 정하고 끝냄. off(기본)는 답하지 않음, ask는 초안을 씀
  --fetched          원격을 방금 받았음. 없으면 지금도 맞는지는 확인 못 함으로 냄
  --max-context <토큰>  이보다 큰 대화는 복사하지 않고 `askt ask --local --records`처럼 찾음.
                     기본 100000
  --max-cost <달러>  초안 하나의 비용 상한. 기본 0.50, 최대 1. 하루 상한은 30개와 $2
  --time-limit <초>  초안 하나의 시간 상한. 기본 90, 최대 300
  --model <이름>     답하는 모델. 기본 sonnet
  --claude <파일>    Claude Code 실행 파일. 기본은 PATH의 claude

이 저장소에서 한 가장 최근의 Claude Code 세션을 복사해, 저장소를 읽는 도구만 주고 물음. 원래
세션은 바꾸지 않음. 복사한 대화에는 저장소 밖의 내용도 들어 있을 수 있으니 보내기 전에 읽음

종료 코드: 0 사실만 묻는 질문이고 모든 문장에 근거 줄이 있음(문장이 맞다는 뜻이 아님),
2 모름, 확인 못 함, 사람이 정할 질문, 켜지 않은 저장소, 하루 상한, 3 명령이나 설정이 잘못됨
";

/// 초안을 부르는 쪽이 정하는 것
pub struct Request {
    pub options: Options,
    /// 복사하는 대화의 크기 상한(토큰)
    pub max_context: u64,
}

impl Request {
    /// 받은 질문 하나에 쓰는 기본값
    pub fn received(repo: PathBuf, question: String, claude: Option<PathBuf>) -> Self {
        Self {
            options: Options {
                repo,
                question,
                fetched: false,
                records: true,
                team_records: false,
                guides: false,
                full: false,
                keep: false,
                cost: DEFAULT_COST,
                time: Duration::from_secs(DEFAULT_SECONDS),
                model: "sonnet".into(),
                claude,
                received: true,
            },
            max_context: DEFAULT_CONTEXT,
        }
    }
}

/// 답의 초안. 글은 모두 가린 것
pub struct Draft {
    pub sentences: Vec<Sentence>,
    pub basis: Vec<Basis>,
    /// 사람이 정해야 하는 질문으로 보는 까닭. 비어 있으면 사실만 묻는 질문
    pub for_person: Vec<&'static str>,
    /// 세션을 복사하지 않고 기록에서 찾았으면 그 까닭
    pub not_copied: Option<String>,
    /// 문장이 없으면 그 까닭
    pub unknown: Option<String>,
    /// 읽지 못한 것과 뺀 것
    pub notes: Vec<String>,
    /// 견준 브랜치와 커밋
    pub checked_at: String,
    pub spent: Spent,
    /// 이 초안까지 오늘 쓴 돈
    pub today: f64,
}

pub struct Sentence {
    pub text: String,
    /// `Basis::number`. 비어 있으면 세션의 대화에만 있는 말
    pub numbers: Vec<usize>,
    pub status: Status,
    /// 원격을 방금 받았다면의 상태
    pub apart_from_fetch: Status,
}

/// 문장이 든 근거 하나
pub struct Basis {
    pub number: usize,
    pub place: Place,
    pub text: String,
}

/// 근거가 있는 자리
pub enum Place {
    Code {
        commit: String,
        path: String,
        lines: [u32; 2],
    },
    Commit(String),
    /// 대화 기록의 말. 말한 때와 말한 쪽, 도구
    Record {
        at: String,
        who: &'static str,
        tool: &'static str,
    },
}

pub fn run(args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    let done = command(args).and_then(|command| match command {
        Asked::Mode(options, mode) => {
            let repo = open(&options)?;
            Limits::of(&repo)?.set_mode(mode)?;
            Ok((0, format!("이 저장소의 방식을 {}로 정함\n", mode.name())))
        }
        Asked::Draft(request) => {
            watch_signals().map_err(|e| Failure {
                code: UNDECIDED,
                message: format!("신호를 받지 못해 AI를 띄우지 않음: {e}"),
            })?;
            let draft = write(&request)?;
            Ok((draft.code(), draft.screen(&request.options)))
        }
    });
    match done {
        Ok((code, out)) => {
            let _ = std::io::stdout().write_all(out.as_bytes());
            ExitCode::from(code)
        }
        Err(f) => {
            let _ = writeln!(std::io::stderr(), "askt: {}", clean(&f.message));
            ExitCode::from(f.code)
        }
    }
}

enum Asked {
    Mode(Options, Mode),
    Draft(Request),
}

fn command(args: &[OsString]) -> Result<Asked, Failure> {
    let Request {
        options: mut o,
        mut max_context,
    } = Request::received(".".into(), String::new(), None);
    let mut mode = None;
    let mut question = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = |what: &str| {
            args.next()
                .ok_or_else(|| invalid(format!("{what} 뒤에 값이 필요함")))
        };
        match arg.to_str() {
            Some("--fetched") => o.fetched = true,
            Some("--repo") => o.repo = value("--repo")?.into(),
            Some("--claude") => o.claude = Some(value("--claude")?.into()),
            Some("--mode") => mode = Some(Mode::parse(&value("--mode")?.to_string_lossy())?),
            Some("--model") => o.model = ask::model(value("--model")?)?,
            Some("--max-cost") => o.cost = ask::cost(value("--max-cost")?)?,
            Some("--time-limit") => o.time = ask::time(value("--time-limit")?)?,
            Some("--max-context") => {
                max_context = value("--max-context")?
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| invalid("--max-context 뒤에 토큰 수가 필요함"))?;
            }
            Some(s) if s.starts_with('-') => return Err(invalid(format!("모르는 옵션: {s}"))),
            Some(s) if question.is_none() => question = Some(s.to_owned()),
            _ => return Err(invalid("질문은 따옴표로 묶어 하나만 받음")),
        }
    }
    if let Some(mode) = mode {
        if question.is_some() {
            return Err(invalid("--mode는 방식만 정함. 질문은 따로 부름"));
        }
        return Ok(Asked::Mode(o, mode));
    }
    o.question = ask::asked(question)?;
    Ok(Asked::Draft(Request {
        options: o,
        max_context,
    }))
}

fn open(o: &Options) -> Result<Repo, Failure> {
    let dir = o
        .repo
        .canonicalize()
        .map_err(|_| invalid("저장소 폴더가 없음"))?;
    Repo::open(&dir).map_err(git_failure)
}

/// 낱말로 본 질문의 종류. 빈칸을 뺀 소문자에서 찾음. 걸리지 않아도 AI가 사실로 봐야 사실임
const FOR_PERSON: [(&str, &[&str]); 5] = [
    (
        "결정",
        &[
            "할까",
            "쓸까",
            "갈까",
            "둘까",
            "결정",
            "정해",
            "정하",
            "골라",
            "고를",
            "선택",
            "추천",
            "어느쪽",
            "뭐가나",
            "뭐가좋",
            "나을",
            "좋을",
            "should",
            "whichone",
            "recommend",
            "decide",
        ],
    ),
    (
        "허락",
        &[
            "도돼",
            "도되",
            "도될",
            "괜찮",
            "허락",
            "승인",
            "허가",
            "cani",
            "canwe",
            "mayi",
            "maywe",
            "allowed",
            "permission",
            "approve",
        ],
    ),
    (
        "약속이나 일정",
        &[
            "언제",
            "일정",
            "마감",
            "기한",
            "약속",
            "내일",
            "이번주",
            "다음주",
            "이번달",
            "다음달",
            "요일까지",
            "일까지",
            "주까지",
            "달까지",
            "월까지",
            "줄수있",
            "줄래",
            "주실",
            "when",
            "deadline",
            "schedule",
            "promise",
        ],
    ),
    (
        "사람 평가",
        &[
            "일을잘",
            "일잘",
            "일을못",
            "실력",
            "평가",
            "성과",
            "누구잘못",
            "누구탓",
            "누가잘못",
            "어떤사람",
            "믿을만",
            "whosefault",
            "goodat",
            "performancereview",
        ],
    ),
    (
        "접근 권한",
        &[
            "권한",
            "접근",
            "계정",
            "비밀번호",
            "암호",
            "토큰",
            "초대",
            "password",
            "credential",
            "access",
            "token",
            "secret",
            "apikey",
        ],
    ),
];

/// 사람이 정해야 하는 질문으로 보는 까닭. `fact`는 AI가 사실만 묻는다고 봤는지이고, 보지 않았으면
/// `None`. 낱말과 AI가 다르면 사람에게 감
fn for_person(question: &str, hidden: bool, fact: Option<bool>) -> Vec<&'static str> {
    let plain: String = question
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    let mut why: Vec<&str> = FOR_PERSON
        .iter()
        .filter(|(_, words)| words.iter().any(|w| plain.contains(w)))
        .map(|(kind, _)| *kind)
        .collect();
    if hidden {
        why.push("질문에 숨은 글자가 있어 뺌");
    }
    match fact {
        Some(true) => {}
        Some(false) => why.push("AI가 사실만 묻는 질문으로 보지 않음"),
        None => why.push("사실만 묻는 질문인지 AI가 보지 않음"),
    }
    why
}

/// 초안을 하나 만듦. 켜지 않은 저장소, 하루 상한, 잘못된 설정은 오류이고, 답하지 못한 것은
/// `Draft::unknown`. 신호를 받아 AI를 끝내는 것(`watch_signals`)은 부르는 쪽이 켬. 도는 AI를
/// 하나만 적어 두므로 한 프로세스에서 한 번에 하나만 부름
pub fn write(request: &Request) -> Result<Draft, Failure> {
    let deadline = Instant::now() + request.options.time;
    let repo = open(&request.options)?;
    let limits = Limits::of(&repo)?;
    if limits.mode()? == Mode::Off {
        return Err(Failure {
            code: UNDECIDED,
            message: "이 저장소의 방식이 off라 답하지 않음. 켜려면 `askt draft --mode ask`"
                .to_owned(),
        });
    }
    // 줄바꿈과 탭은 JSON 안에서 글자로 적힘
    let is_hidden = |c: char| is_unsafe(c) && !matches!(c, '\n' | '\r' | '\t');
    let hidden = request.options.question.contains(is_hidden);
    let o = &Options {
        question: request.options.question.replace(is_hidden, ""),
        repo: request.options.repo.clone(),
        model: request.options.model.clone(),
        claude: request.options.claude.clone(),
        ..request.options
    };
    let (reference, target) = repo.default_branch().map_err(git_failure)?;
    let claude = claude_of(o, &repo)?;
    let mask: Mask = &masker();

    let folders = Folders::from_env(&repo);
    let picked = pick(
        &repo,
        folders.claude.as_deref(),
        request.max_context,
        deadline,
    );
    let mut notes = Vec::new();
    if picked.unread > 0 {
        notes.push(format!("읽지 못한 세션 기록 {}개", picked.unread));
    }
    // 커밋이 없는 작업 폴더에서는 근거로 삼을 것이 없음
    let found = match picked.found {
        Ok(original) => Repo::open(&original.session.dir)
            .and_then(|r| r.head())
            .map_err(git_failure)?
            .map(|head| (original, head))
            .ok_or_else(|| "작업 폴더에 커밋이 없어 세션을 복사하지 않음".to_owned()),
        Err(why) => Err(why),
    };

    let held = limits.hold(o.cost)?;
    let mut spent = Spent::default();
    let (outcome, fact, not_copied, at) = match found {
        Ok((original, head)) => {
            let _ = writeln!(
                std::io::stderr(),
                "askt: 세션을 복사함. {}에서 한 대화(약 {}토큰)와 질문이 내 Claude 계정으로 나감",
                clean(&original.session.dir.to_string_lossy()),
                original.tokens
            );
            let commits = (&head, &target);
            let copied = copy::ask(o, mask, &claude, &original, commits, deadline, &mut spent);
            let Copied { outcome, fact } = copied?;
            (outcome, Some(fact), None, head)
        }
        Err(why) => {
            let outcome = think(o, mask, &claude, &target, deadline, &mut spent)?;
            (outcome, None, Some(why), target.clone())
        }
    };
    let today = held.settle((!spent.unknown).then_some(spent.dollars))?;
    if let Some(r) = &outcome.records {
        let missed = r.unread + r.unplaced + r.packed + r.shut;
        if missed > 0 {
            notes.push(format!("읽지 못한 대화 기록 {missed}개"));
        }
    }
    let dropped: usize = outcome.dropped.values().sum();
    if dropped > 0 {
        let kinds: Vec<String> = outcome
            .dropped
            .iter()
            .map(|(why, count)| format!("{why} {count}"))
            .collect();
        notes.push(format!(
            "근거 확인에 걸려 뺀 문장 {dropped}개({})",
            kinds.join(", ")
        ));
    }
    Ok(Draft {
        for_person: for_person(&o.question, hidden, fact),
        not_copied,
        unknown: outcome
            .claims
            .is_empty()
            .then(|| outcome.why_empty().to_owned()),
        notes,
        checked_at: format!("{} {}", mask(&reference), short(target.as_str())),
        spent,
        today,
        basis: basis(&outcome, &at, mask),
        sentences: outcome
            .claims
            .into_iter()
            .map(|c| Sentence {
                text: mask(&c.text),
                numbers: c.numbers,
                status: c.status,
                apart_from_fetch: c.apart_from_fetch,
            })
            .collect(),
    })
}

/// 문장이 든 근거만. `at`은 코드 조각을 읽은 커밋
fn basis(outcome: &Outcome, at: &CommitId, mask: Mask) -> Vec<Basis> {
    let cited: BTreeSet<usize> = outcome
        .claims
        .iter()
        .flat_map(|c| c.numbers.iter().copied())
        .collect();
    cited
        .into_iter()
        .map(|number| {
            let (place, text) = match &outcome.found[number - 1] {
                Found::Code(s) => (
                    Place::Code {
                        commit: at.as_str().to_owned(),
                        path: mask(&s.path),
                        lines: s.lines,
                    },
                    &s.shown,
                ),
                Found::Commit(m) => (Place::Commit(m.commit.clone()), &m.text),
                Found::Record(r) => (
                    Place::Record {
                        at: r.at.clone(),
                        who: r.who,
                        tool: r.tool,
                    },
                    &r.text,
                ),
            };
            Basis {
                number,
                place,
                text: text.clone(),
            }
        })
        .collect()
}

impl Draft {
    fn code(&self) -> u8 {
        let confirmed = Status::lowest(self.sentences.iter().map(|s| &s.status));
        if confirmed == Status::Confirmed && self.for_person.is_empty() {
            0
        } else {
            UNDECIDED
        }
    }

    /// 그대로 보낼 때 나가는 글. 문장이 없으면 없음. 근거는 자리만 적고, 대화 기록은 때와 도구도
    /// 적지 않음
    pub fn letter(&self) -> Option<String> {
        if self.sentences.is_empty() {
            return None;
        }
        let mut out = String::new();
        for s in &self.sentences {
            let text = clean_whole(&one_blank(&s.text)).replace(TOOL_MARK, "*");
            let numbers: String = s.numbers.iter().map(|n| format!("[{n}]")).collect();
            let note = match mark(&s.apart_from_fetch) {
                Some(m) if s.numbers.is_empty() => format!("({m}: 쓴 쪽의 대화에만 있음)"),
                Some(m) => format!("{numbers} ({m})"),
                None => numbers,
            };
            let _ = writeln!(out, "{text}\n  {TOOL_MARK} {note}");
        }
        out.push('\n');
        for basis in &self.basis {
            let place = match &basis.place {
                Place::Record { .. } => "쓴 쪽의 대화 기록".to_owned(),
                place => place.to_string(),
            };
            let _ = writeln!(out, "[{}] {place}", basis.number);
        }
        let _ = writeln!(
            out,
            "{} 기준. 이 커밋이 지금도 최신인지는 확인하지 않음",
            clean(&self.checked_at)
        );
        Some(out)
    }

    /// 그대로 보내기 전에 주인에게 한 번 더 물을 까닭
    pub fn doubts(&self) -> Vec<String> {
        let mut why = Vec::new();
        if !self.for_person.is_empty() {
            why.push(format!("사람이 정할 질문: {}", self.for_person.join(", ")));
        }
        let (talk, rest): (Vec<&Sentence>, Vec<&Sentence>) =
            self.sentences.iter().partition(|s| s.numbers.is_empty());
        if !talk.is_empty() {
            why.push(format!(
                "세션의 대화에만 있는 문장 {}개. 저장소 밖의 내용일 수 있음",
                talk.len()
            ));
        }
        let weak = rest.iter().filter(|s| mark(&s.apart_from_fetch).is_some());
        let weak = weak.count();
        if weak > 0 {
            why.push(format!("근거가 바뀌었거나 확인하지 못한 문장 {weak}개"));
        }
        why
    }

    pub fn screen(&self, o: &Options) -> String {
        let mut out = String::from("답의 초안. 아무에게도 보내지 않음\n");
        if let Some(why) = &self.not_copied {
            let _ = writeln!(out, "{why}. 저장소와 내 대화 기록에서 찾음");
        }
        if !self.for_person.is_empty() {
            let _ = writeln!(out, "사람이 정할 질문: {}", self.for_person.join(", "));
        }
        out.push('\n');
        if let Some(why) = &self.unknown {
            let _ = writeln!(out, "  모름: {}", clean(why));
        }
        for s in &self.sentences {
            let text = clean(&one_blank(&s.text)).replace(TOOL_MARK, "*");
            let numbers: String = s.numbers.iter().map(|n| format!("[{n}]")).collect();
            let apart = match mark(&s.apart_from_fetch) {
                Some(m) if s.numbers.is_empty() => format!("({m}: 세션의 대화에만 있음)"),
                Some(m) => format!("{numbers} ({m})"),
                None => numbers,
            };
            let _ = writeln!(out, "  {text}\n    {TOOL_MARK} {apart}");
        }
        if !self.sentences.is_empty() {
            let _ = writeln!(
                out,
                "\n  문장 바로 아래 {TOOL_MARK} 줄만 도구가 붙인 것. 번호는 근거 줄을 가리키며 문장이 맞는지는 확인하지 않음"
            );
            if !o.fetched {
                out.push_str(
                    "  원격을 방금 받지 않아 지금도 맞는지는 확인 못 함(`git fetch` 뒤 `--fetched`)\n",
                );
            }
        }
        for basis in &self.basis {
            let _ = writeln!(out, "\n [{}] {}", basis.number, basis.place);
            write_lines(&mut out, &basis.text, &[], true);
        }
        out.push('\n');
        for note in &self.notes {
            let _ = writeln!(out, "  {note}");
        }
        let _ = writeln!(out, "{} 기준", clean(&self.checked_at));
        if !self.sentences.is_empty() {
            out.push_str("AI가 쓴 답이며 사람이 확인하지 않음\n");
        }
        let _ = writeln!(
            out,
            "{}, 오늘 {} (상한 {})",
            cost_line(&self.spent, o.cost),
            dollars(self.today),
            dollars(DAILY_COST)
        );
        out
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code {
                commit,
                path,
                lines: [first, last],
            } => write!(f, "{}:{first}-{last} ({})", clean(path), short(commit)),
            Self::Commit(commit) => write!(f, "커밋 {}", short(commit)),
            Self::Record { at, who, tool } => write!(f, "기록 {}, {who} ({tool})", clean(at)),
        }
    }
}
