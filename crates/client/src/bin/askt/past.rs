//! `askt past`: `askt ask --local --keep`으로 남긴 답을 찾아, 근거가 지금 기본 브랜치에서도
//! 그대로인지 `askt verify`와 같은 규칙으로 다시 봄. AI와 네트워크를 쓰지 않음.
//!
//! 답은 나만 읽는 파일 하나(`answers.json`)에 둠. 코드는 적지 않고 커밋, 경로, 줄만 적음

use crate::ask::{TOOL_MARK, line_terms, mark, one_blank};
use crate::limits::{Limits, fits};
use crate::link::now;
use crate::remote::utc;
use crate::verify::{
    FRESH, Failure, InClaim, InEvidence, Input, STALE, TOTAL_SECONDS, UNDECIDED, Verdict, clean,
    git_failure, head, invalid, judge, label, short, write_details,
};
use askt_evidence::{Mask, Repo};
use askt_proto::{EvidenceKind, Status};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const ANSWERS: &str = "answers.json";
/// 남기는 답의 수(시작값). 넘으면 오래된 것부터 지움
const MAX_ANSWERS: usize = 200;
/// 한 번에 판정해 보이는 답과, 낱말 없이 부를 때 보이는 질문의 수
const SHOWN: usize = 3;
const LISTED: usize = 20;

const USAGE: &str = "사용법: askt past [<옵션>] [<낱말>...]

`askt ask --local --keep`으로 남긴 이 저장소의 답을 낱말로 찾아, 근거가 지금도 그대로인지
다시 봄. 낱말의 절반 이상이 맞는 것을 많이 맞는 차례로 3개까지. 낱말이 없으면 최근 질문의 목록

  --repo <폴더>      저장소의 맨 위 폴더. 기본은 현재 폴더
  --fetched          원격을 방금 받았음. 없으면 「근거 그대로」를 내지 않음
  --forget <번호>    남긴 답을 지움. `all`이면 이 저장소의 답을 모두 지움

AI와 네트워크를 쓰지 않음

종료 코드: 0 보인 답의 근거가 모두 그대로임(문장이 맞다는 뜻이 아님)이거나 목록, 지움,
1 낡았거나 틀린 근거가 있음, 2 맞는 답이 없거나 확인 못 함, 3 명령이나 입력이 잘못됨
";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    v: u32,
    /// 마지막으로 쓴 번호. 지운 번호를 다시 쓰지 않음
    last: u64,
    answers: Vec<Past>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Past {
    number: u64,
    /// 저장소의 신원(공용 git 폴더)
    repo: String,
    /// 1970-01-01부터 센 초(UTC)
    at: u64,
    /// 답할 때의 기본 브랜치 커밋
    commit: String,
    question: String,
    claims: Vec<Sentence>,
    evidence: Vec<Place>,
}

/// 답의 문장 하나
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sentence {
    pub(super) text: String,
    pub(super) evidence: Vec<String>,
    /// 답할 때의 상태. 원격을 방금 받았는지는 빼고 봄
    pub(super) was: Status,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    id: String,
    kind: EvidenceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lines: Option<[u32; 2]>,
}

/// 남긴 답을 둔 곳
pub(super) struct Shelf(Limits);

impl Shelf {
    /// 쓸 수 없는 파일이면 AI에 돈을 쓰기 전에 알 수 있게 미리 읽어 봄
    pub(super) fn open(repo: &Repo) -> Result<Self, Failure> {
        let shelf = Self(Limits::of(repo)?);
        shelf.read()?;
        Ok(shelf)
    }

    fn read(&self) -> Result<Answers, Failure> {
        Ok(self.0.read(ANSWERS)?.unwrap_or(Answers {
            v: 1,
            last: 0,
            answers: Vec::new(),
        }))
    }

    /// 가린 글만 남김. 돌려주는 것은 답의 번호
    pub(super) fn keep(
        &self,
        question: &str,
        commit: &str,
        mut claims: Vec<Sentence>,
        evidence: Vec<InEvidence>,
        mask: Mask,
    ) -> Result<String, Failure> {
        for claim in &mut claims {
            claim.text = mask(&claim.text);
        }
        let evidence = evidence.into_iter().map(|e| {
            // 가린 경로로는 다시 판정할 수 없고, 그대로 적으면 비밀값이 남음
            if e.path.as_deref().is_some_and(|p| mask(p) != p) {
                return Err(invalid("근거의 경로에 가릴 값이 있음"));
            }
            Ok(Place {
                id: e.id,
                kind: e.kind,
                commit: e.commit,
                path: e.path,
                lines: e.lines,
            })
        });
        let evidence = evidence.collect::<Result<_, _>>()?;
        let _lock = self.0.lock()?;
        let mut all = self.read()?;
        all.last += 1;
        let number = all.last;
        all.answers.push(Past {
            number,
            repo: self.0.repo.clone(),
            at: now(),
            commit: commit.to_owned(),
            question: mask(question),
            claims,
            evidence,
        });
        let over = all.answers.len().saturating_sub(MAX_ANSWERS);
        all.answers.drain(..over);
        while all.answers.len() > 1 && !fits(&all)? {
            // 하나씩 지우며 매번 재지 않게 묶어서 지움
            all.answers.drain(..all.answers.len().div_ceil(20));
        }
        self.0.write(ANSWERS, &all)?;
        Ok(format!("a-{number}"))
    }

    /// 이 저장소의 답. 새것부터
    fn mine(&self) -> Result<Vec<Past>, Failure> {
        let mut mine = self.read()?.answers;
        mine.retain(|a| a.repo == self.0.repo);
        mine.sort_by_key(|a| Reverse(a.number));
        Ok(mine)
    }

    /// `None`이면 이 저장소의 것을 모두 지움
    fn forget(&self, number: Option<u64>) -> Result<String, Failure> {
        let _lock = self.0.lock()?;
        let mut all = self.read()?;
        let before = all.answers.len();
        all.answers
            .retain(|a| a.repo != self.0.repo || number.is_some_and(|n| n != a.number));
        let gone = before - all.answers.len();
        if gone == 0 && number.is_some() {
            return Err(invalid("이 저장소에 그 번호로 남긴 답이 없음"));
        }
        self.0.write(ANSWERS, &all)?;
        Ok(format!("남긴 답 {gone}개를 지움\n"))
    }
}

struct Options {
    repo: PathBuf,
    fetched: bool,
    words: Vec<String>,
    forget: Option<Option<u64>>,
}

pub fn run(args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    match options(args).and_then(|o| past(&o)) {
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

fn options(args: &[OsString]) -> Result<Options, Failure> {
    let mut o = Options {
        repo: ".".into(),
        fetched: false,
        words: Vec::new(),
        forget: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--fetched") => o.fetched = true,
            Some("--repo") => {
                let dir = args.next();
                o.repo = dir
                    .ok_or_else(|| invalid("--repo 뒤에 폴더가 필요함"))?
                    .into();
            }
            Some("--forget") => {
                let which = args.next().and_then(|a| a.to_str());
                let number = match which {
                    Some("all") => None,
                    Some(id) => id.strip_prefix("a-").and_then(|n| n.parse().ok()),
                    None => None,
                };
                if which != Some("all") && number.is_none() {
                    return Err(invalid("--forget 뒤에 a-1 같은 번호나 all이 필요함"));
                }
                o.forget = Some(number);
            }
            Some(s) if s.starts_with('-') => return Err(invalid(format!("모르는 옵션: {s}"))),
            Some(s) => o.words.push(s.to_owned()),
            None => return Err(invalid("낱말이 UTF-8이 아님")),
        }
    }
    if o.forget.is_some() && !o.words.is_empty() {
        return Err(invalid("--forget은 낱말과 함께 쓰지 않음"));
    }
    Ok(o)
}

fn past(o: &Options) -> Result<(u8, String), Failure> {
    let dir = o.repo.canonicalize();
    let dir = dir.map_err(|_| invalid("저장소 폴더가 없음"))?;
    let shelf = Shelf::open(&Repo::open(&dir).map_err(git_failure)?)?;
    if let Some(number) = o.forget {
        return Ok((FRESH, shelf.forget(number)?));
    }
    let asked = asked(&o.words)?;
    let mine = shelf.mine()?;
    if mine.is_empty() {
        let none = "이 저장소에 남긴 답이 없음. `askt ask --local --keep`으로 물으면 남음\n";
        return Ok((UNDECIDED, none.to_owned()));
    }
    if asked.is_empty() {
        return Ok((FRESH, listed(&mine)));
    }
    let found = matching(mine, &asked);
    if found.is_empty() {
        let none = "맞는 답이 없음. 낱말 없이 부르면 최근 질문의 목록\n";
        return Ok((UNDECIDED, none.to_owned()));
    }
    judged(&dir, o.fetched, &found)
}

/// 찾을 낱말마다 견줄 모양들(조사를 뗀 것 포함). 적은 낱말이 있는데 쓸 것이 없으면 거절
fn asked(words: &[String]) -> Result<Vec<BTreeSet<String>>, Failure> {
    let asked: Vec<_> = words
        .iter()
        .flat_map(|w| w.split_whitespace())
        .map(line_terms)
        .filter(|forms| !forms.is_empty())
        .collect();
    if asked.is_empty() && !words.is_empty() {
        return Err(invalid("찾을 낱말이 없음. 한글은 두 글자부터"));
    }
    Ok(asked)
}

/// 낱말의 절반 이상이 맞는 답. 많이 맞는 것, 새것의 차례
fn matching(mine: Vec<Past>, asked: &[BTreeSet<String>]) -> Vec<Past> {
    let mut found: Vec<(usize, Past)> = mine
        .into_iter()
        .filter_map(|answer| {
            let mut text = answer.question.clone();
            for part in answer.claims.iter().map(|c| &c.text) {
                let _ = write!(text, "\n{part}");
            }
            for path in answer.evidence.iter().filter_map(|e| e.path.as_ref()) {
                let _ = write!(text, "\n{path}");
            }
            let terms = line_terms(&text);
            // 한글은 붙여 쓴 낱말(`재시도횟수`) 안에서도 찾음
            let has = |form: &String| {
                terms.contains(form) || (!form.is_ascii() && text.contains(form.as_str()))
            };
            let hits = asked.iter().filter(|forms| forms.iter().any(has)).count();
            (hits * 2 >= asked.len()).then_some((hits, answer))
        })
        .collect();
    found.sort_by_key(|(hits, _)| Reverse(*hits));
    found.into_iter().map(|(_, answer)| answer).collect()
}

/// 번호와 언제 무엇을 물었는지 한 줄
fn title(answer: &Past) -> String {
    format!(
        "a-{}  {}  {}",
        answer.number,
        utc(answer.at),
        clean(&one_blank(&answer.question))
    )
}

fn listed(mine: &[Past]) -> String {
    let mut out = String::new();
    for answer in mine.iter().take(LISTED) {
        let _ = writeln!(out, "{}", title(answer));
    }
    if mine.len() > LISTED {
        let _ = writeln!(
            out,
            "그 앞의 것 {}개. 낱말을 적어 찾음",
            mine.len() - LISTED
        );
    }
    out.push_str("\n근거가 지금도 그대로인지 보려면 `askt past <낱말>`\n");
    out
}

fn judged(dir: &std::path::Path, fetched: bool, found: &[Past]) -> Result<(u8, String), Failure> {
    let deadline = Instant::now() + Duration::from_secs(TOTAL_SECONDS);
    let mut out = String::new();
    let mut codes = Vec::new();
    for answer in found.iter().take(SHOWN) {
        let left = deadline.saturating_duration_since(Instant::now());
        let verdict = judge(input(answer), dir, fetched, left)?;
        if out.is_empty() {
            out = head(&verdict.checked_at, fetched);
        }
        let _ = write!(
            out,
            "\n{}\n  {} 기준으로 답함\n",
            title(answer),
            clean(&short(&answer.commit))
        );
        codes.push(write_answer(&mut out, answer, verdict));
    }
    if found.len() > SHOWN {
        let _ = writeln!(
            out,
            "\n맞는 답이 {}개 더 있음. 낱말을 더 적으면 좁혀짐",
            found.len() - SHOWN
        );
    }
    let code = if codes.contains(&STALE) {
        out.push_str("\n낡은 답은 다시 물음: `askt ask --local --fetched --keep \"<질문>\"`\n");
        STALE
    } else if codes.contains(&UNDECIDED) {
        UNDECIDED
    } else {
        FRESH
    };
    let _ = writeln!(
        out,
        "\n{TOOL_MARK} 줄만 도구가 붙인 것. 「그대로」는 근거 줄이 낡지 않았다는 뜻이며 문장이 맞는지는 보지 않음\nAI가 쓴 답이며 사람이 확인하지 않음"
    );
    Ok((code, out))
}

fn input(answer: &Past) -> Input {
    let claims = answer.claims.iter().map(|c| InClaim {
        text: one_blank(&c.text),
        evidence: c.evidence.clone(),
        _status: None,
    });
    let evidence = answer.evidence.iter().map(|e| {
        let mut out = InEvidence::new(e.id.clone(), e.kind.clone());
        out.commit = e.commit.clone();
        out.path = e.path.clone();
        out.lines = e.lines;
        out
    });
    Input {
        v: Some(1),
        claims: Some(claims.collect()),
        evidence: evidence.collect(),
        read: Vec::new(),
    }
}

/// 문장에는 「근거 그대로」를 붙이지 않고(D-009) 낮은 상태만 적음.
/// 답할 때 근거 그대로가 아니던 문장(까닭을 물은 것, 대화에서 온 것, 되돌린 커밋의 말)은
/// 근거 줄이 그대로여도 올리지 않음
fn write_answer(out: &mut String, answer: &Past, mut verdict: Verdict) -> u8 {
    let mut code = verdict.code;
    for (claim, before) in verdict.claims.iter_mut().zip(&answer.claims) {
        if before.was == Status::Changed && claim.status != Status::Unknown {
            claim.status = Status::Changed;
            code = STALE;
        } else if claim.status == Status::Confirmed {
            claim.status = Status::lowest([&claim.status, &before.was]);
        }
        if code == FRESH && claim.status != Status::Confirmed {
            code = UNDECIDED;
        }
        let text = clean(&claim.text).replace(TOOL_MARK, "*");
        let _ = writeln!(out, "\n  {text}");
        if let Some(mark) = mark(&claim.status) {
            let _ = writeln!(out, "    {TOOL_MARK} ({mark})");
        }
        if before.was != Status::Confirmed {
            let _ = writeln!(out, "    {TOOL_MARK} 답할 때도 {}", label(&before.was));
        }
        let mut details = String::new();
        write_details(&mut details, claim, &verdict.evidence);
        for line in details.lines() {
            let line = line.strip_prefix("  ").unwrap_or(line);
            let _ = writeln!(out, "    {TOOL_MARK} {line}");
        }
    }
    code
}
