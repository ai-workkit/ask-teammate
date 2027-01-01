//! 두 도구의 기록에서 읽어 낸 것과, 믿지 못할 파일을 읽는 공통부

use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    ClaudeCode,
    Codex,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub tool: Tool,
    pub tool_version: String,
    /// 한 파일에 번호가 섞여 있어 확인할 수 없으면 `None`
    pub session_id: Option<String>,
    /// 세션을 시작한 커밋. Claude Code 기록에는 없음
    pub commit: Option<String>,
    /// 이 세션이 갈라져 나온 세션. Codex의 복사 세션은 앞 이력을 담지 않음
    pub forked_from: Option<String>,
    /// 마지막 답을 낼 때 모델에 들어가고 나온 토큰. 압축한 뒤 아직 답이 없으면 압축하기 전의 값.
    /// 도구가 적지 않았거나 Codex의 기록이면 없음
    pub context_tokens: Option<u64>,
    pub events: Vec<Event>,
    /// 처음 보지만 뽑는 내용과 무관해 지나간 종류와 그 수. 부르는 쪽이 알림
    pub unknown: BTreeMap<String, usize>,
    /// 사람의 말이 아니라고 보고 뺀 글의 까닭과 그 수
    pub skipped: BTreeMap<&'static str, usize>,
    /// 쓰는 중이라 마지막 줄이 잘려 있었음
    pub cut_tail: bool,
    /// 다른 AI가 시작한 세션. 부르는 쪽이 통째로 건너뛸 수 있음.
    /// Claude Code 기록에서는 늘 `false`. 하위 에이전트의 줄을 만나면 읽기를 멈춤
    pub agent_session: bool,
    /// 앞 이력이 다른 파일에 있음(Codex의 복사와 되감기)
    pub history_base: Option<HistoryBase>,
}

/// 이 파일 앞에 이어지는 이력의 자리
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryBase {
    /// 앞 이력이 담긴 기록 파일의 번호(rollout id). 세션 번호와 다를 수 있음
    pub rollout_id: String,
    pub end_ordinal_exclusive: Option<u64>,
    pub end_byte_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub at: String,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// 사람이 쓴 글
    Person(String),
    /// 도구가 제안한 글을 사람이 받아들임
    Suggested(String),
    /// 누가 썼는지 알 수 없는 글. 사람의 말로 다루지 않음
    Unattributed(String),
    /// 사람이 붙여 넣어 건넨 자료. 그 사람의 말이나 결정이 아님
    Pasted(String),
    /// AI가 쓴 글
    Ai(String),
    /// 대화를 압축하며 AI가 만든 요약
    Summary(String),
    /// 도구가 읽은 경로
    Read(String),
    /// 도구가 고친 경로
    Edit(String),
    /// 도구가 부른 명령
    Command { command: String, outcome: Outcome },
}

/// 명령이 어떻게 됐는지. 결과의 근거가 되는 것은 `Exited`뿐임
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 끝났고 종료 코드를 앎
    Exited(i32),
    /// 돌았지만 결과를 모름. 결과 줄이 없으면 돌았는지도 알 수 없음
    Unknown,
    /// 거절됐거나 실행하지 못해 돌지 않음
    NotRun,
}

impl Event {
    /// 메모리에 차지하는 크기의 어림
    pub(crate) fn size(&self) -> u64 {
        let text = match &self.what {
            What::Person(s)
            | What::Suggested(s)
            | What::Unattributed(s)
            | What::Pasted(s)
            | What::Ai(s)
            | What::Summary(s)
            | What::Read(s)
            | What::Edit(s) => s.len(),
            What::Command { command, .. } => command.len(),
        };
        let meta = [&self.cwd, &self.branch]
            .iter()
            .map(|s| s.as_ref().map_or(0, String::len))
            .sum::<usize>();
        (size_of::<Self>() + self.at.len() + meta + text) as u64
    }
}

/// 파일 하나를 읽는 상한(시작값). 파일은 줄 단위로 읽고 통째로 올리지 않음
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub line_bytes: u64,
    pub total_bytes: u64,
    /// 뽑아 메모리에 담는 것의 합
    pub result_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            line_bytes: 8 * 1024 * 1024,
            total_bytes: 1024 * 1024 * 1024,
            result_bytes: 256 * 1024 * 1024,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// 링크를 푼 경로가 기록 폴더 밖임
    Outside,
    NotAFile,
    Io(std::io::ErrorKind),
    LineTooLong {
        line: usize,
    },
    TooLarge,
    /// 뽑은 것이 상한보다 큼
    ResultTooLarge,
    /// JSON이 아니거나 너무 깊음
    Broken {
        line: usize,
        column: usize,
    },
    /// 모르는 모양. `at`은 자리, `found`는 종류 이름만 담음
    Shape {
        tool: Tool,
        version: String,
        line: usize,
        at: &'static str,
        found: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Outside => write!(f, "기록 폴더 밖을 가리킴"),
            Self::NotAFile => write!(f, "일반 파일이 아님"),
            Self::Io(kind) => write!(f, "기록을 읽지 못함: {kind}"),
            Self::LineTooLong { line } => write!(f, "{line}번째 줄이 상한보다 긺"),
            Self::TooLarge => write!(f, "기록이 상한보다 큼"),
            Self::ResultTooLarge => write!(f, "기록에서 뽑은 것이 상한보다 큼"),
            Self::Broken { line, column } => {
                write!(f, "{line}번째 줄 {column}칸에서 JSON을 읽지 못함")
            }
            Self::Shape {
                tool,
                version,
                line,
                at,
                found,
            } => {
                let tool = tool.name();
                write!(
                    f,
                    "모르는 기록 모양: {tool} {version}, {line}번째 줄, {at} = {found}"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

/// 종류 이름처럼 생겼으면 그대로, 아니면 가린 이름. 오류와 개수에 내용이 새지 않게 함
pub(crate) fn kind_name(name: &str) -> &str {
    let plain = name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if plain {
        name
    } else {
        "(이름이 아닌 값)"
    }
}

/// 처음 보는 것에 이 이름이 있으면 말, 명령, 폴더를 놓칠 수 있음
pub(crate) fn may_carry(v: &Value) -> bool {
    [
        "message", "role", "prompt", "content", "command", "cwd", "text",
    ]
    .iter()
    .any(|k| v.get(k).is_some_and(|x| !x.is_null()))
}

/// 처음 보는 최상위 줄은 한두 단계 안쪽의 이름까지 봄
pub(crate) fn may_carry_within(v: &Value, depth: u8) -> bool {
    may_carry(v)
        || depth > 0
            && match v {
                Value::Object(map) => map.values().any(|x| may_carry_within(x, depth - 1)),
                // 목록은 단계로 세지 않음
                Value::Array(all) => all.iter().any(|x| may_carry_within(x, depth)),
                _ => false,
            }
}

/// 처음 보는 종류를 셈. 이름 가짓수에 상한을 둠
pub(crate) fn count_unknown(unknown: &mut BTreeMap<String, usize>, at: &str, name: &str) {
    count_key(unknown, format!("{at}={}", kind_name(name)));
}

/// 이미 가린 이름으로 셈
pub(crate) fn count_key(unknown: &mut BTreeMap<String, usize>, mut key: String) {
    if unknown.len() >= 200 && !unknown.contains_key(&key) {
        key = "(그 밖의 종류)".to_owned();
    }
    *unknown.entry(key).or_default() += 1;
}

/// 모양을 확인하며 값을 꺼냄. 오류에 값을 싣지 않음
pub(crate) struct Cursor {
    pub tool: Tool,
    pub version: String,
    pub line: usize,
}

impl Cursor {
    pub fn new(tool: Tool) -> Self {
        Self {
            tool,
            version: "판 모름".to_owned(),
            line: 0,
        }
    }

    pub fn shape(&self, at: &'static str, found: impl Into<String>) -> Error {
        Error::Shape {
            tool: self.tool,
            version: self.version.clone(),
            line: self.line,
            at,
            found: found.into(),
        }
    }

    /// 모르는 종류 이름. 이름처럼 생기지 않았으면 옮기지 않음
    pub fn unknown(&self, at: &'static str, name: &str) -> Error {
        self.shape(at, kind_name(name))
    }

    fn wrong(&self, at: &'static str, value: Option<&Value>) -> Error {
        let found = match value {
            None => "없음",
            Some(Value::Null) => "null",
            Some(Value::Bool(_)) => "참거짓",
            Some(Value::Number(_)) => "수",
            Some(Value::String(_)) => "글",
            Some(Value::Array(_)) => "목록",
            Some(Value::Object(_)) => "묶음",
        };
        self.shape(at, found)
    }

    /// `at`의 마지막 조각이 `v`에서 꺼낼 이름
    fn get<'a>(&self, v: &'a Value, at: &'static str) -> Option<&'a Value> {
        v.get(at.rsplit('.').next().unwrap_or(at))
    }

    pub fn str<'a>(&self, v: &'a Value, at: &'static str) -> Result<&'a str, Error> {
        let got = self.get(v, at);
        got.and_then(Value::as_str)
            .ok_or_else(|| self.wrong(at, got))
    }

    /// 없거나 null이면 `None`
    pub fn opt_str<'a>(&self, v: &'a Value, at: &'static str) -> Result<Option<&'a str>, Error> {
        match self.get(v, at) {
            None | Some(Value::Null) => Ok(None),
            got => self.str(v, at).map(Some).map_err(|_| self.wrong(at, got)),
        }
    }

    pub fn flag(&self, v: &Value, at: &'static str) -> Result<bool, Error> {
        match self.get(v, at) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            got => Err(self.wrong(at, got)),
        }
    }

    pub fn array<'a>(&self, v: &'a Value, at: &'static str) -> Result<&'a [Value], Error> {
        let got = self.get(v, at);
        got.and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| self.wrong(at, got))
    }

    pub fn object<'a>(&self, v: &'a Value, at: &'static str) -> Result<&'a Value, Error> {
        let got = self.get(v, at);
        got.filter(|g| g.is_object())
            .ok_or_else(|| self.wrong(at, got))
    }
}

/// `root` 안의 일반 파일을 엶
pub(crate) fn open(root: &Path, path: &Path) -> Result<BufReader<File>, Error> {
    let io = |e: std::io::Error| Error::Io(e.kind());
    let root = root.canonicalize().map_err(io)?;
    let path = path.canonicalize().map_err(io)?;
    if !path.starts_with(&root) {
        return Err(Error::Outside);
    }
    // FIFO를 열면 멈추므로 열기 전에 봄
    if !path.metadata().map_err(io)?.is_file() {
        return Err(Error::NotAFile);
    }
    Ok(BufReader::new(File::open(&path).map_err(io)?))
}

/// 기록을 줄마다 넘김. 마지막 줄이 잘렸으면 `true`
pub(crate) fn each_line(
    mut reader: impl BufRead,
    limits: Limits,
    // 이 바이트 안에서 끝나는 줄까지만 읽음
    until: u64,
    mut row: impl FnMut(usize, Value) -> Result<(), Error>,
) -> Result<bool, Error> {
    let io = |e: std::io::Error| Error::Io(e.kind());
    let mut buf = Vec::new();
    let mut total = 0;
    for line in 1.. {
        buf.clear();
        let n = (&mut reader)
            .take(limits.line_bytes + 1)
            .read_until(b'\n', &mut buf)
            .map_err(io)? as u64;
        if n == 0 {
            break;
        }
        if n > limits.line_bytes {
            return Err(Error::LineTooLong { line });
        }
        total += n;
        if total > limits.total_bytes {
            return Err(Error::TooLarge);
        }
        if total > until {
            break;
        }
        match serde_json::from_slice(&buf) {
            Ok(value) => row(line, value)?,
            // 줄바꿈이 없는 마지막 줄은 아직 쓰는 중
            Err(_) if buf.last() != Some(&b'\n') => return Ok(true),
            Err(e) => {
                return Err(Error::Broken {
                    line,
                    column: e.column(),
                });
            }
        }
    }
    Ok(false)
}
