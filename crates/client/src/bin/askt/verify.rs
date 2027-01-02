//! `askt verify`: 근거 목록을 받아 저장소에서 판정함. 네트워크도 모델도 쓰지 않음.
//! 입출력 형식과 종료 코드는 docs/05-기술-설계.md의 「askt verify」.
//!
//! 입력과 저장소의 글은 모두 믿지 못할 것으로 보고, 터미널에 낼 때 제어 문자를 바꿈

use askt_evidence::{
    Anchors, Caveat, CodeCheck, CodeRef, CommitCheck, Error, History, Limits, Repo, Search,
    Support, TestCheck, Unverifiable, check_code_with, check_commit, check_test, claim_status,
};
use askt_proto::{CheckedAt, Claim, Evidence, EvidenceKind, EvidenceState, Extra, Status};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// 모든 문장의 근거가 그대로임
pub(super) const FRESH: u8 = 0;
/// 낡았거나 틀린 근거가 있음
pub(super) const STALE: u8 = 1;
/// 판단하지 못한 것이 있음
pub(super) const UNDECIDED: u8 = 2;
/// 명령이나 입력이 잘못됨
pub const INVALID: u8 = 3;

/// 입력의 상한(시작값)
const MAX_INPUT: u64 = 1024 * 1024;
const MAX_CLAIMS: usize = 100;
const MAX_EVIDENCE: usize = 100;
const MAX_READ: usize = 1000;
const MAX_ID: usize = 64;
/// 판정 전체의 시간. 근거와 문장마다의 상한(30초)이 여럿 겹쳐 길어지지 않게 함
pub(super) const TOTAL_SECONDS: u64 = 120;
/// 화면에 내는 글 한 조각과 관련 커밋의 수
const SHOWN_CHARS: usize = 200;
const SHOWN_RELATED: usize = 5;

pub(super) const MEANING: &str =
    "「근거 그대로」는 근거가 낡지 않았다는 뜻. 문장이 맞는지는 보지 않음";

const USAGE: &str =
    "사용법: askt verify [--repo <폴더>] [--fetched] [--json] [--time-limit <초>] [<파일>|-]

  <파일>        근거 목록(JSON). 없거나 `-`면 표준 입력
  --repo <폴더>  저장소의 맨 위 폴더. 기본은 현재 폴더
  --fetched     원격을 방금 받았음. 없으면 「근거 그대로」를 내지 않음
  --json        결과를 JSON으로 냄
  --time-limit <초>  판정 전체의 시간. 0~120이며 기본 120. 넘은 것은 판단하지 못한 것

종료 코드: 0 모두 근거 그대로, 1 낡았거나 틀린 근거, 2 판단하지 못한 것,
3 명령이나 입력이 잘못됨
";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub(super) v: Option<u32>,
    pub(super) claims: Option<Vec<InClaim>>,
    pub(super) evidence: Vec<InEvidence>,
    /// 이미 읽은 관련 변경. 커밋의 전체 해시이거나, 두 커밋의 차이면 `해시..해시`
    #[serde(default)]
    pub(super) read: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InClaim {
    #[serde(default)]
    pub(super) text: String,
    pub(super) evidence: Vec<String>,
    /// 답의 글을 그대로 넣을 수 있게 받고 버림
    #[serde(default, rename = "status")]
    pub(super) _status: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InEvidence {
    pub(super) id: String,
    pub(super) kind: EvidenceKind,
    pub(super) commit: Option<String>,
    pub(super) path: Option<String>,
    pub(super) lines: Option<[u32; 2]>,
    pub(super) text: Option<String>,
    pub(super) command: Option<String>,
    pub(super) exit_code: Option<i32>,
    /// 앞서 낸 판정은 받고 버림. 늘 다시 판정함
    #[serde(default, rename = "state")]
    pub(super) _state: Option<IgnoredAny>,
    #[serde(default, rename = "moved_to")]
    pub(super) _moved_to: Option<IgnoredAny>,
    #[serde(default, rename = "changed_by")]
    pub(super) _changed_by: Option<IgnoredAny>,
    #[serde(default, rename = "merged_at")]
    pub(super) _merged_at: Option<IgnoredAny>,
}

impl InEvidence {
    pub(super) fn new(id: String, kind: EvidenceKind) -> Self {
        Self {
            id,
            kind,
            commit: None,
            path: None,
            lines: None,
            text: None,
            command: None,
            exit_code: None,
            _state: None,
            _moved_to: None,
            _changed_by: None,
            _merged_at: None,
        }
    }
}

struct Options {
    repo: PathBuf,
    file: Option<PathBuf>,
    fetched: bool,
    json: bool,
    time_limit: Duration,
}

pub(super) struct Failure {
    pub(super) code: u8,
    pub(super) message: String,
}

pub(super) fn invalid(message: impl Into<String>) -> Failure {
    Failure {
        code: INVALID,
        message: message.into(),
    }
}

/// 저장소를 가리킨 것이 틀렸으면 입력 잘못, 나머지는 판단하지 못한 것
pub(super) fn git_failure(e: Error) -> Failure {
    Failure {
        code: match e {
            Error::NotARepository(_) => INVALID,
            _ => UNDECIDED,
        },
        message: e.to_string(),
    }
}

pub fn run(args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    match options(args).and_then(|o| verify(&o)) {
        Ok((code, out)) => {
            // 받는 쪽이 닫았어도 종료 코드는 판정을 따름
            let _ = std::io::stdout().write_all(out.as_bytes());
            ExitCode::from(code)
        }
        Err(f) => {
            let _ = writeln!(std::io::stderr(), "askt: {}", clean(&f.message));
            ExitCode::from(f.code)
        }
    }
}

fn options(args: &[OsString]) -> Result<Options, Failure> {
    let mut o = Options {
        repo: ".".into(),
        file: None,
        fetched: false,
        json: false,
        time_limit: Duration::from_secs(TOTAL_SECONDS),
    };
    let mut args = args.iter();
    let mut file_given = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--fetched") => o.fetched = true,
            Some("--json") => o.json = true,
            Some("--time-limit") => {
                let seconds = args
                    .next()
                    .and_then(|s| s.to_str()?.parse().ok())
                    .filter(|s| *s <= TOTAL_SECONDS)
                    .ok_or_else(|| invalid("--time-limit 뒤에 0~120의 초가 필요함"))?;
                o.time_limit = Duration::from_secs(seconds);
            }
            Some("--repo") => {
                o.repo = args
                    .next()
                    .ok_or_else(|| invalid("--repo 뒤에 폴더가 필요함"))?
                    .into();
            }
            Some(s) if s.starts_with('-') && s != "-" => {
                return Err(invalid(format!("모르는 옵션: {s}")));
            }
            _ if file_given => return Err(invalid("근거 목록 파일은 하나만 받음")),
            _ => {
                file_given = true;
                o.file = (arg != "-").then(|| arg.into());
            }
        }
    }
    Ok(o)
}

fn read_input(file: Option<&Path>) -> Result<Input, Failure> {
    let mut bytes = Vec::new();
    let read =
        |source: &mut dyn Read, bytes: &mut Vec<u8>| source.take(MAX_INPUT + 1).read_to_end(bytes);
    match file {
        Some(path) => File::open(path).and_then(|mut f| read(&mut f, &mut bytes)),
        None => read(&mut std::io::stdin().lock(), &mut bytes),
    }
    .map_err(|e| invalid(format!("근거 목록을 읽지 못함: {e}")))?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(invalid("근거 목록이 1MiB를 넘음"));
    }
    serde_json::from_slice(&bytes).map_err(|e| invalid(format!("근거 목록의 모양이 다름: {e}")))
}

/// 문장이 없으면 근거 하나를 문장 하나로 봄. 판정할 것이 없거나 짝이 맞지 않으면 거절
fn claims_of(input: &mut Input) -> Result<Vec<InClaim>, Failure> {
    if input.v.is_some_and(|v| v != 1) {
        return Err(invalid("이 판이 읽는 v는 1뿐임"));
    }
    let claims = input.claims.take().unwrap_or_else(|| {
        input
            .evidence
            .iter()
            .map(|e| InClaim {
                text: String::new(),
                evidence: vec![e.id.clone()],
                _status: None,
            })
            .collect()
    });
    if claims.is_empty() {
        return Err(invalid("판정할 문장이나 근거가 없음"));
    }
    if claims.len() > MAX_CLAIMS
        || input.evidence.len() > MAX_EVIDENCE
        || claims.iter().any(|c| c.evidence.len() > MAX_EVIDENCE)
        || input.read.len() > MAX_READ
    {
        return Err(invalid(format!(
            "상한을 넘음: 문장 {MAX_CLAIMS}개, 근거 {MAX_EVIDENCE}개, read {MAX_READ}개"
        )));
    }
    let mut ids = HashSet::new();
    for e in &input.evidence {
        if e.id.is_empty() || e.id.len() > MAX_ID || !ids.insert(e.id.as_str()) {
            return Err(invalid("근거의 id는 겹치지 않는 1~64바이트여야 함"));
        }
    }
    let mut used = HashSet::new();
    for id in claims.iter().flat_map(|c| &c.evidence) {
        if !ids.contains(id.as_str()) {
            return Err(invalid(format!("문장이 가리키는 근거가 없음: {id}")));
        }
        used.insert(id.as_str());
    }
    if used.len() != ids.len() {
        return Err(invalid("어느 문장도 가리키지 않는 근거가 있음"));
    }
    let full = |h: &str| {
        matches!(h.len(), 40 | 64) && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    // `해시..해시`는 두 커밋의 차이를 읽었다는 뜻
    let named = |r: &String| match r.split_once("..") {
        Some((a, b)) => full(a) && full(b),
        None => full(r),
    };
    if !input.read.iter().all(named) {
        return Err(invalid(
            "read에는 커밋의 전체 해시(소문자)나 `해시..해시`를 적음",
        ));
    }
    Ok(claims)
}

// 근거는 100개까지라 가장 큰 갈래의 크기는 문제가 되지 않음
#[allow(clippy::large_enum_variant)]
pub(super) enum Checked {
    Code(CodeRef, CodeCheck),
    Commit(CommitCheck),
    Test(TestCheck),
    /// 코드와 견줄 수 없는 근거와 그 까닭
    Other(&'static str),
}

impl Checked {
    pub(super) fn support(&self) -> Support<'_> {
        match self {
            Self::Code(_, c) => Support::Code(c),
            Self::Commit(c) => Support::Commit(c),
            Self::Test(t) => Support::Test(t),
            Self::Other(_) => Support::Record,
        }
    }
}

pub(super) struct Judge {
    pub(super) dir: PathBuf,
    pub(super) deadline: Instant,
}

impl Judge {
    /// 남은 시간 안에서만 일하는 저장소
    pub(super) fn repo(&self) -> Result<Repo, Error> {
        let mut limits = Limits::default();
        limits.time = limits
            .time
            .min(self.deadline.saturating_duration_since(Instant::now()));
        Ok(Repo::open(&self.dir)?.with_limits(limits))
    }

    pub(super) fn check(
        &self,
        target: &askt_evidence::CommitId,
        e: &InEvidence,
    ) -> Result<Checked, Failure> {
        self.check_with(target, e, &mut Anchors::default())
    }

    /// 여러 근거를 잇달아 판정할 때. `anchors`를 함께 씀
    fn check_with(
        &self,
        target: &askt_evidence::CommitId,
        e: &InEvidence,
        anchors: &mut Anchors,
    ) -> Result<Checked, Failure> {
        let need = |what: &str| invalid(format!("근거 {}에 {what} 항목이 필요함", e.id));
        let commit = || e.commit.clone().ok_or_else(|| need("commit"));
        let repo = self.repo().map_err(git_failure)?;
        let checked = match e.kind {
            EvidenceKind::Code => {
                let r = CodeRef {
                    commit: commit()?,
                    path: e.path.clone().ok_or_else(|| need("path"))?,
                    lines: e.lines.ok_or_else(|| need("lines"))?,
                    text: e.text.clone(),
                };
                check_code_with(&repo, target, &r, anchors).map(|c| Checked::Code(r, c))
            }
            EvidenceKind::Commit => check_commit(&repo, target, &commit()?).map(Checked::Commit),
            EvidenceKind::Test => {
                let exit_code = e.exit_code.ok_or_else(|| need("exit_code"))?;
                check_test(&repo, target, &commit()?, exit_code).map(Checked::Test)
            }
            EvidenceKind::Record => Ok(Checked::Other("record_only")),
            EvidenceKind::Wiki | EvidenceKind::Unrecognized(_) => {
                Ok(Checked::Other("unsupported_kind"))
            }
        };
        // git이 실패한 근거 하나 때문에 나머지를 버리지 않음
        Ok(checked.unwrap_or_else(|e| {
            Checked::Other(match e {
                Error::Timeout | Error::OutputTooLarge => "limit",
                _ => "git_failed",
            })
        }))
    }
}

fn reason_name(r: Unverifiable) -> &'static str {
    use Unverifiable as U;
    match r {
        U::BadPath => "bad_path",
        U::BadCommit => "bad_commit",
        U::BadLines => "bad_lines",
        U::CommitMissing => "commit_missing",
        U::NotAtCommit => "not_at_commit",
        U::TextMismatch => "text_mismatch",
        U::Blank => "blank",
        U::Limit => "limit",
        U::NotOnTarget => "not_on_target",
    }
}

/// 지어냈거나 잘못 적은 근거
fn is_wrong(r: Unverifiable) -> bool {
    !matches!(
        r,
        Unverifiable::CommitMissing | Unverifiable::NotOnTarget | Unverifiable::Limit
    )
}

/// 낸 결과의 근거 하나와, 낡았거나 틀렸는지
pub(super) fn report(e: &InEvidence, checked: &Checked) -> (Evidence, bool) {
    let mut extra = Extra::new();
    let mut moved_to = None;
    let mut changed_by = Vec::new();
    let mut reason = None;
    let (state, wrong) = match checked {
        Checked::Code(_, c) => {
            if let Some(a) = &c.anchor {
                extra.insert("merged_at".into(), a.merged.clone().into());
            }
            moved_to = c.moved_to.clone();
            changed_by = c.changed_by.clone();
            reason = c.reason;
            let changed = matches!(c.state, EvidenceState::Changed | EvidenceState::Gone);
            if !c.commit_found && c.state == EvidenceState::Same {
                extra.insert("reason".into(), "commit_missing".into());
            }
            (c.state.clone(), changed || c.reason.is_some_and(is_wrong))
        }
        Checked::Commit(c) => {
            changed_by = c.changed_by.clone();
            reason = c.reason;
            let changed = c.state == EvidenceState::Changed;
            (c.state.clone(), changed || c.reason.is_some_and(is_wrong))
        }
        Checked::Test(t) => {
            let wrong = t.reason.is_some_and(is_wrong);
            // 해시 모양이 아니면 지난 사실로 옮길 것이 없음
            if !wrong {
                extra.insert("summary".into(), t.summary().into());
                extra.insert("reason".into(), "past_result".into());
            }
            reason = t.reason;
            (EvidenceState::Unverifiable, wrong)
        }
        Checked::Other(why) => {
            extra.insert("reason".into(), (*why).into());
            (EvidenceState::Unverifiable, false)
        }
    };
    if let Some(r) = reason {
        extra.insert("reason".into(), reason_name(r).into());
    }
    let evidence = Evidence {
        id: e.id.clone(),
        kind: e.kind.clone(),
        commit: e.commit.clone(),
        path: e.path.clone(),
        lines: e.lines,
        text: None,
        command: e.command.clone(),
        exit_code: e.exit_code,
        state,
        moved_to,
        changed_by,
        extra,
    };
    (evidence, wrong)
}

fn caveat_name(c: &Caveat) -> &'static str {
    match c {
        Caveat::Unread(_) => "unread",
        Caveat::SearchIncomplete => "search_incomplete",
        Caveat::StaleTarget => "stale_target",
        Caveat::NotOnTarget => "not_on_target",
    }
}

fn verify(o: &Options) -> Result<(u8, String), Failure> {
    let verdict = judge(
        read_input(o.file.as_deref())?,
        &o.repo,
        o.fetched,
        o.time_limit,
    )?;
    let out = if o.json {
        let pretty =
            serde_json::to_string_pretty(&verdict.json()).map_err(|e| invalid(e.to_string()))?;
        escape_json(&pretty)
    } else {
        text(
            &verdict.checked_at,
            o.fetched,
            &verdict.claims,
            &verdict.evidence,
        )
    };
    Ok((verdict.code, out + "\n"))
}

/// 근거 목록 하나를 판정한 결과
pub(super) struct Verdict {
    /// 종료 코드
    pub(super) code: u8,
    status: Status,
    pub(super) checked_at: CheckedAt,
    pub(super) claims: Vec<Claim>,
    pub(super) evidence: Vec<Evidence>,
}

impl Verdict {
    /// `--json`의 모양
    pub(super) fn json(&self) -> Value {
        json!({
            "v": 1,
            "status": self.status,
            "exit_code": self.code,
            "meaning": MEANING,
            "checked_at": self.checked_at,
            "claims": self.claims,
            "evidence": self.evidence,
        })
    }
}

/// `fetched`는 부르는 쪽이 원격을 방금 받았다는 말
pub(super) fn judge(
    mut input: Input,
    repo: &Path,
    fetched: bool,
    time_limit: Duration,
) -> Result<Verdict, Failure> {
    let claims = claims_of(&mut input)?;
    // 견줄 대상을 정하는 일은 전체 시간에 묶지 않음. 호출 하나의 상한만 둠
    let (reference, target) = Repo::open(repo)
        .and_then(|r| r.default_branch())
        .map_err(git_failure)?;
    let judge = Judge {
        dir: repo.to_owned(),
        deadline: Instant::now() + time_limit,
    };

    let mut checked = HashMap::new();
    let mut evidence = Vec::new();
    let mut wrong = false;
    // squash한 근거의 자리를 찾는 일이 다른 근거를 판정할 시간을 다 쓰지 않게 따로 묶음
    let mut anchors = Anchors::new(time_limit / 4);
    for e in &input.evidence {
        let c = judge.check_with(&target, e, &mut anchors)?;
        let (out, is_wrong) = report(e, &c);
        wrong |= is_wrong;
        evidence.push(out);
        checked.insert(e.id.as_str(), c);
    }

    let read: HashSet<String> = input.read.iter().cloned().collect();
    // 문장의 근거 가운데 코드 근거. 탐색은 코드 근거에만 필요함
    let code_of = |claim: &InClaim| -> Vec<(&CodeRef, &CodeCheck)> {
        claim
            .evidence
            .iter()
            .filter_map(|id| match checked.get(id.as_str()) {
                Some(Checked::Code(r, check)) => Some((r, check)),
                _ => None,
            })
            .collect()
    };
    // 같은 커밋의 이력을 문장마다 다시 읽지 않게, 찾을 것을 먼저 모두 알려 줌
    let mut history = History::new(target.clone());
    for claim in &claims {
        history.expect(&claim.text, &code_of(claim));
    }
    let mut judged = Vec::new();
    for claim in claims {
        let mine: Vec<&Checked> = claim
            .evidence
            .iter()
            .filter_map(|id| checked.get(id.as_str()))
            .collect();
        let code = code_of(&claim);
        // 실패하면 다 살피지 못한 것
        let search = if code.is_empty() {
            Search::default()
        } else {
            judge
                .repo()
                .and_then(|r| history.related_to_claim(&r, &claim.text, &code))
                .unwrap_or_default()
        };
        let supports: Vec<Support> = mine.iter().map(|c| c.support()).collect();
        let (status, caveats) = claim_status(&supports, &search, &read, fetched);

        let related: Vec<Value> = search
            .related
            .iter()
            .map(|r| {
                json!({"commit": r.commit, "matched": r.matched, "read": read.contains(&r.commit)})
            })
            .collect();
        let mut extra = Extra::new();
        let caveats: Vec<&str> = caveats.iter().map(caveat_name).collect();
        extra.insert("caveats".into(), caveats.into());
        extra.insert("related".into(), related.into());
        judged.push(Claim {
            text: claim.text,
            evidence: claim.evidence,
            status,
            extra,
        });
    }

    let status = Status::lowest(judged.iter().map(|c| &c.status));
    let code = if wrong || judged.iter().any(|c| c.status == Status::Changed) {
        STALE
    } else if judged.iter().any(|c| c.status != Status::Confirmed) {
        UNDECIDED
    } else {
        FRESH
    };
    let checked_at = CheckedAt {
        reference,
        commit: target.as_str().to_owned(),
        fetched: None,
        extra: Extra::from_iter([("just_fetched".to_owned(), fetched.into())]),
    };
    Ok(Verdict {
        code,
        status,
        checked_at,
        claims: judged,
        evidence,
    })
}

/// 터미널을 움직이거나 글의 차례를 속이거나 보이지 않는 글자
pub(super) fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}')
}

/// 화면에 낼 글 한 조각. 줄바꿈도 바꿔 한 줄에 둠
pub(super) fn clean(s: &str) -> String {
    escaped(s, SHOWN_CHARS)
}

/// 길이를 자르지 않은 `clean`. 부르는 쪽이 글의 길이를 이미 묶은 때에만 씀
pub(super) fn clean_whole(s: &str) -> String {
    escaped(s, usize::MAX)
}

fn escaped(s: &str, shown: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == shown {
            out.push('…');
            break;
        }
        if is_unsafe(c) {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// JSON의 문자열 안에 그대로 남는 글자(DEL, C1, 방향 바꿈)를 `\uXXXX`로 바꿈. 값은 같음.
/// 줄바꿈은 JSON의 모양이며 문자열 안의 것은 이미 바뀌어 있음
pub(super) fn escape_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c != '\n' && is_unsafe(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn label(status: &Status) -> &'static str {
    match status {
        Status::Confirmed => "근거 그대로",
        Status::Changed => "근거 바뀜",
        Status::RecordOnly => "확인 못 함",
        _ => "모름",
    }
}

pub(super) fn short(hash: &str) -> String {
    clean(hash.get(..12).unwrap_or(hash))
}

/// 관련 변경의 이름. 두 커밋의 차이는 그대로 `git diff`에 줄 수 있는 모양
fn change_name(name: &str) -> String {
    match name.split_once("..") {
        Some((a, b)) => format!("git diff {}..{}", short(a), short(b)),
        None => short(name),
    }
}

fn reason_text(reason: &str) -> &str {
    match reason {
        "bad_path" => "저장소 안의 경로가 아님",
        "bad_commit" => "커밋 해시의 모양이 아님",
        "bad_lines" => "줄 번호가 틀림",
        "commit_missing" => "근거 커밋이 이 저장소에 없음",
        "not_at_commit" => "근거 커밋에 그 파일이 없음",
        "text_mismatch" => "기록한 글이 근거 커밋의 줄과 다름",
        "blank" => "빈 줄만 가리킴",
        "limit" => "시간이나 크기 상한에 닿음",
        "not_on_target" => "근거 커밋이 기본 브랜치에 없음",
        "record_only" => "기록에만 있는 근거",
        "unsupported_kind" => "이 판이 판정하지 않는 종류",
        "git_failed" => "git이 실패함",
        other => other,
    }
}

fn evidence_line(e: &Evidence) -> String {
    let mut out = format!("  {} {}", clean(&e.id), clean(e.kind.as_str()));
    if let (Some(path), Some([a, b])) = (&e.path, e.lines) {
        let _ = write!(out, " {}:{a}", clean(path));
        if b != a {
            let _ = write!(out, "-{b}");
        }
    } else if let Some(commit) = &e.commit {
        let _ = write!(out, " {}", short(commit));
    }
    let why = e.extra.get("reason").and_then(Value::as_str);
    let state = match (&e.state, why) {
        _ if e.extra.contains_key("summary") => format!(
            "{}. 지금 통과하는지는 알 수 없음",
            clean(e.extra["summary"].as_str().unwrap_or(""))
        ),
        (EvidenceState::Same, _) if e.kind == EvidenceKind::Commit => {
            "되돌리지 않음. 그 뒤 값이 바뀌었는지는 알 수 없음".to_owned()
        }
        (EvidenceState::Same, Some("commit_missing")) => {
            "같은 글이 있음. 근거 커밋이 없어 기록한 글로만 견줌".to_owned()
        }
        (EvidenceState::Same, _) => match &e.moved_to {
            Some(to) => format!("그대로, 지금은 {}:{}", clean(&to.path), to.lines[0]),
            None => "그대로".to_owned(),
        },
        (EvidenceState::Changed, _) => "바뀜".to_owned(),
        (EvidenceState::Gone, _) => "없어짐".to_owned(),
        (EvidenceState::Ambiguous, _) => "어느 줄인지 알 수 없음".to_owned(),
        (_, why) => format!("판정 못 함: {}", reason_text(why.unwrap_or("까닭 없음"))),
    };
    let _ = write!(out, "  {state}");
    if let Some(merged) = e.extra.get("merged_at").and_then(Value::as_str) {
        let _ = write!(out, " (근거 커밋 대신 {} 기준)", short(merged));
    }
    if !e.changed_by.is_empty() {
        let by: Vec<String> = e
            .changed_by
            .iter()
            .take(SHOWN_RELATED)
            .map(|c| short(c))
            .collect();
        let _ = write!(out, " (바꾼 커밋 {})", by.join(", "));
    }
    out
}

/// 무엇과 견주었는지
pub(super) fn head(at: &CheckedAt, fetched: bool) -> String {
    format!(
        "견준 것: {} {}{}\n",
        clean(&at.reference),
        short(&at.commit),
        if fetched {
            " (방금 받았다고 함)"
        } else {
            " (방금 받았는지 모름. 받았으면 --fetched)"
        }
    )
}

/// 문장 하나의 근거마다의 판정, 관련 변경, 주의
pub(super) fn write_details(out: &mut String, claim: &Claim, evidence: &[Evidence]) {
    for id in &claim.evidence {
        if let Some(e) = evidence.iter().find(|e| e.id == *id) {
            let _ = writeln!(out, "{}", evidence_line(e));
        }
    }
    if claim.evidence.is_empty() {
        out.push_str("  근거 없음\n");
    }
    let related = claim.extra["related"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let unread: Vec<&Value> = related.iter().filter(|r| r["read"] == false).collect();
    if !unread.is_empty() {
        let _ = writeln!(out, "  읽지 않은 관련 변경 {}개", unread.len());
        for r in unread.iter().take(SHOWN_RELATED) {
            let matched: Vec<&str> = r["matched"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let _ = writeln!(
                out,
                "    {}  {}",
                change_name(r["commit"].as_str().unwrap_or("")),
                clean(&matched.join(", "))
            );
        }
        if unread.len() > SHOWN_RELATED {
            let _ = writeln!(out, "    그 밖에 {}개", unread.len() - SHOWN_RELATED);
        }
    }
    if related.len() > unread.len() {
        let _ = writeln!(
            out,
            "  읽었다고 한 관련 변경 {}개",
            related.len() - unread.len()
        );
    }
    let caveats = claim.extra["caveats"].as_array().into_iter().flatten();
    for caveat in caveats.filter_map(Value::as_str) {
        out.push_str(match caveat {
            "search_incomplete" => "  근거 커밋 뒤의 이력을 다 살피지 못함\n",
            "not_on_target" => "  근거 커밋이 기본 브랜치에 없음\n",
            "stale_target" => "  원격을 방금 받았는지 알 수 없음\n",
            // 읽지 않은 관련 변경은 위에 적음
            _ => "",
        });
    }
}

fn text(at: &CheckedAt, fetched: bool, claims: &[Claim], evidence: &[Evidence]) -> String {
    let mut out = head(at, fetched);
    for claim in claims {
        let title = if claim.text.is_empty() {
            format!("근거 {}", claim.evidence.join(", "))
        } else {
            claim.text.clone()
        };
        let _ = writeln!(out, "\n[{}] {}", label(&claim.status), clean(&title));
        write_details(&mut out, claim, evidence);
    }
    let count = |s: Status| claims.iter().filter(|c| c.status == s).count();
    let _ = write!(
        out,
        "\n문장 {}개: 근거 그대로 {}, 근거 바뀜 {}, 확인 못 함 {}, 모름 {}\n{MEANING}",
        claims.len(),
        count(Status::Confirmed),
        count(Status::Changed),
        count(Status::RecordOnly),
        count(Status::Unknown),
    );
    out
}
