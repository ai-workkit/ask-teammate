//! 팀이 Entire로 git에 올린 대화 기록 가운데 이 컴퓨터에 이미 받아 둔 것에서 낱말이 든 말을 찾음.
//!
//! git으로 읽기만 함. 받아 오지 않고 Entire를 부르지 않음. 모르는 모양은 수와 까닭을 남기고,
//! 내는 글은 비밀값과 사람 이름을 가린 것

use crate::records::{MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, Said, Words};
use crate::verify::Judge;
use askt_agents::entire::{self, Session};
use askt_agents::{Error as RecordError, Limits as ReadLimits, Record, Tool, claude, codex};
use askt_evidence::{CommitId, Error, Limits, Mask, Repo, Stored, check_commit};
use askt_proto::EvidenceState;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// 메타데이터를 보는 checkpoint의 수와 그 파일 하나의 상한(시작값)
const MAX_CHECKPOINTS: usize = 5000;
const MAX_METADATA: u64 = 1024 * 1024;
/// git 한 번에 읽는 메타데이터의 수. 모두 상한만큼 커도 `Limits::total_bytes` 안
const METADATA_AT_ONCE: usize = 50;
/// 대화 하나가 나뉜 조각의 수. 조각은 50MB마다 나뉘므로 `MAX_FILE_BYTES`면 둘이 끝
const MAX_PARTS: usize = 2;

/// 말이 나온 checkpoint와 그 커밋
#[derive(Debug, Clone)]
pub struct Shared {
    pub checkpoint: String,
    /// 기본 브랜치에서 이 checkpoint를 적은 커밋
    pub commit: Option<(CommitId, Now)>,
}

/// 기록 때의 커밋을 지금의 기본 브랜치와 견준 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Now {
    Unknown,
    /// 되돌린 커밋
    Reverted(String),
    /// 그 커밋이 고친 파일의 수와, 그 가운데 그 뒤 바뀐 것의 수
    Standing {
        touched: usize,
        changed: usize,
    },
}

/// 받아 둔 checkpoint 하나
struct Place {
    id: String,
    commit: CommitId,
    /// 커밋 안의 자리. 비었거나 `/`로 끝남
    base: String,
}

impl Shared {
    pub fn is_reverted(&self) -> bool {
        matches!(self.commit, Some((_, Now::Reverted(_))))
    }
}

/// 이 컴퓨터에 받아 둔 것. 이름만 보고 내용은 읽지 않음
#[derive(Default)]
pub struct Shelf {
    places: Vec<Place>,
    /// ref마다 하나인 것과 옛 브랜치에 든 것의 수
    pub refs: usize,
    pub in_branch: usize,
    pub notes: Notes,
}

/// 읽은 것과 읽지 못한 것
#[derive(Default)]
pub struct Notes {
    /// 받아 둔 checkpoint
    pub stored: usize,
    /// 읽은 세션
    pub read: usize,
    /// 모르는 모양이라 읽지 않은 checkpoint와 세션, 처음 것의 까닭
    pub unknown: usize,
    pub first_unknown: Option<String>,
    /// 없거나 상한에 걸려 읽지 못한 것
    pub left: usize,
    /// 이 도구가 읽지 못하는 AI의 세션
    pub other_tools: usize,
    /// 읽다 멈춘 까닭
    pub stopped: Option<String>,
}

impl Notes {
    fn note(&mut self, why: impl ToString) {
        self.unknown += 1;
        self.first_unknown.get_or_insert_with(|| why.to_string());
    }
}

pub fn shelf(judge: &Judge) -> Result<Shelf, Error> {
    let mut shelf = Shelf::default();
    let mut seen = HashSet::new();
    let not_a_commit = "모르는 checkpoint 모양: 커밋이 아닌 ref";
    for stored in judge.repo()?.refs_under(entire::REFS)? {
        match (entire::id_of_ref(&stored.name), stored.commit) {
            (Ok(id), Some(commit)) => {
                // 같은 번호를 대소문자가 다른 폴더에 적은 것도 하나로 셈
                if seen.insert(id.to_owned()) {
                    shelf.refs += 1;
                    shelf.places.push(Place {
                        id: id.to_owned(),
                        commit,
                        base: String::new(),
                    });
                }
            }
            (Err(why), _) => shelf.notes.note(why),
            (Ok(_), None) => shelf.notes.note(not_a_commit),
        }
    }
    for branch in judge.repo()?.refs_under(entire::BRANCH)? {
        let Some(commit) = branch.commit else {
            shelf.notes.note(not_a_commit);
            continue;
        };
        for folder in judge.repo()?.folders(&commit)? {
            match entire::id_of_folder(&folder) {
                None => {}
                Some(Err(why)) => shelf.notes.note(why),
                Some(Ok(id)) if seen.insert(id.clone()) => {
                    shelf.in_branch += 1;
                    shelf.places.push(Place {
                        id,
                        commit: commit.clone(),
                        base: format!("{folder}/"),
                    });
                }
                // ref로도 있는 것
                Some(Ok(_)) => {}
            }
        }
    }
    shelf.notes.stored = shelf.places.len();
    Ok(shelf)
}

/// 세션 하나의 checkpoint들
struct Kept<'a> {
    place: &'a Place,
    folder: String,
    created_at: String,
}

/// 초까지. 도구마다 초 아래의 자릿수가 달라 글자로 견줄 수 없음
fn second(at: &str) -> &str {
    at.get(..19).unwrap_or(at)
}

/// 낱말이 든 말을 `words`에 더함
pub fn search(
    judge: &Judge,
    shelf: Shelf,
    target: &CommitId,
    words: &mut Words,
    mask: Mask,
) -> Notes {
    let mut notes = shelf.notes;
    let done = add_words(judge, &shelf.places, target, words, mask, &mut notes);
    notes.stopped = done.err().map(|e| e.to_string());
    notes
}

fn add_words(
    judge: &Judge,
    places: &[Place],
    target: &CommitId,
    words: &mut Words,
    mask: Mask,
    notes: &mut Notes,
) -> Result<(), Error> {
    let sessions = sessions(judge, places, notes)?;
    if sessions.is_empty() {
        return Ok(());
    }
    let mut commits = HashMap::new();
    for (commit, id) in judge.repo()?.commits_naming(target, entire::TRAILER)? {
        commits.entry(id).or_insert(commit);
    }
    // 이름을 다 알지 못하면 가릴 수 없으므로 실패하면 기록을 열지 않음
    let mut tips: BTreeSet<&str> = places.iter().map(|p| p.commit.as_str()).collect();
    tips.insert(target.as_str());
    let authors = judge.repo()?.authors(&tips)?;

    let mut bytes = 0;
    let total = sessions.len();
    for (i, ((tool, session_id), checkpoints)) in sessions.into_iter().enumerate() {
        if i >= MAX_FILES || bytes >= MAX_TOTAL_BYTES || Instant::now() >= judge.deadline {
            notes.left += total - i;
            break;
        }
        // 대화 파일은 세션의 처음부터 담으므로 마지막 것만 읽음
        let Some(last) = checkpoints.last() else {
            continue;
        };
        let Some(text) = transcript(judge, last)? else {
            notes.left += 1;
            continue;
        };
        bytes += text.len() as u64;
        let record = match read(tool, &text, &session_id) {
            Ok(record) => record,
            Err(RecordError::TooLarge | RecordError::ResultTooLarge) => {
                notes.left += 1;
                continue;
            }
            Err(why) => {
                notes.note(why);
                continue;
            }
        };
        if record.session_id.as_deref() != Some(session_id.as_str()) {
            notes.note("모르는 checkpoint 모양: 대화의 세션 번호가 메타데이터와 다름");
            continue;
        }
        notes.read += 1;
        if record.agent_session {
            continue;
        }
        let folders = || record.events.iter().filter_map(|e| e.cwd.as_deref());
        let Some(root) = folders().next().map(Path::new) else {
            continue;
        };
        let homes = folders().filter_map(|cwd| home_owner(cwd).map(str::to_owned));
        let names = Names::new(authors.iter().cloned().chain(homes));
        let hide: Mask = &|text| names.hide(&mask(text));
        for event in &record.events {
            if Instant::now() >= judge.deadline {
                break;
            }
            // 동료의 폴더는 이 컴퓨터에 없어 저장소를 확인하지 못함. 시작한 폴더 아래의 말만 씀
            if !event
                .cwd
                .as_ref()
                .is_some_and(|cwd| Path::new(cwd).starts_with(root))
            {
                continue;
            }
            // 말한 뒤 처음 만든 checkpoint
            let after = entire::is_utc(&event.at).then(|| {
                checkpoints
                    .iter()
                    .find(|c| second(&c.created_at) >= second(&event.at))
            });
            let after = after.flatten().unwrap_or(last);
            words.add(event, tool, hide, || {
                Some(Shared {
                    checkpoint: after.place.id.clone(),
                    commit: commits
                        .get(&after.place.id)
                        .map(|c| (c.clone(), Now::Unknown)),
                })
            });
        }
    }
    Ok(())
}

type Sessions<'a> = Vec<((Tool, String), Vec<Kept<'a>>)>;

/// 메타데이터를 읽어 세션마다 checkpoint를 만든 차례로 묶음. 새 세션부터
fn sessions<'a>(
    judge: &Judge,
    places: &'a [Place],
    notes: &mut Notes,
) -> Result<Sessions<'a>, Error> {
    notes.left += places.len().saturating_sub(MAX_CHECKPOINTS);
    let places = &places[..places.len().min(MAX_CHECKPOINTS)];
    let limits = (MAX_METADATA, Limits::default().total_bytes);
    let mut folders = Vec::new();
    for some in places.chunks(METADATA_AT_ONCE) {
        let asked: Vec<_> = some
            .iter()
            .map(|p| (&p.commit, format!("{}{}", p.base, entire::METADATA)))
            .collect();
        for (place, stored) in some.iter().zip(repo(judge, limits)?.read_stored(&asked)?) {
            let Stored::Content(bytes) = stored else {
                notes.left += 1;
                continue;
            };
            match entire::sessions(&bytes, &place.id) {
                Ok(all) => folders.extend(all.into_iter().map(|folder| (place, folder))),
                Err(why) => notes.note(why),
            }
        }
    }
    let mut others = HashSet::new();
    let mut found: BTreeMap<(&str, String), (Tool, Vec<Kept>)> = BTreeMap::new();
    for some in folders.chunks(METADATA_AT_ONCE) {
        let asked: Vec<_> = some
            .iter()
            .map(|(p, folder)| {
                let path = format!("{}{folder}/{}", p.base, entire::METADATA);
                (&p.commit, path)
            })
            .collect();
        for ((place, folder), stored) in some.iter().zip(repo(judge, limits)?.read_stored(&asked)?)
        {
            let Stored::Content(bytes) = stored else {
                notes.left += 1;
                continue;
            };
            let Session {
                session_id,
                tool,
                created_at,
                not_ours,
            } = match entire::session(&bytes, &place.id) {
                Ok(session) => session,
                Err(why) => {
                    notes.note(why);
                    continue;
                }
            };
            if not_ours {
                continue;
            }
            let Some(tool) = tool else {
                others.insert(session_id);
                continue;
            };
            let key = (tool.name(), session_id);
            let (_, kept) = found.entry(key).or_insert_with(|| (tool, Vec::new()));
            kept.push(Kept {
                place,
                folder: folder.clone(),
                created_at,
            });
        }
    }
    notes.other_tools = others.len();
    let mut out: Sessions = found
        .into_iter()
        .map(|((_, id), (tool, mut kept))| {
            kept.sort_by(|a, b| second(&a.created_at).cmp(second(&b.created_at)));
            ((tool, id), kept)
        })
        .collect();
    let newest = |kept: &[Kept]| kept.last().map(|k| k.created_at.clone());
    out.sort_by_key(|(_, kept)| std::cmp::Reverse(newest(kept)));
    Ok(out)
}

/// 남은 시간 안에서 파일 하나와 합의 상한으로 읽는 저장소
fn repo(judge: &Judge, (file_bytes, total_bytes): (u64, u64)) -> Result<Repo, Error> {
    let left = judge.deadline.saturating_duration_since(Instant::now());
    Ok(judge.repo()?.with_limits(Limits {
        time: left.min(Duration::from_secs(60)),
        total_bytes,
        file_bytes,
    }))
}

/// 나뉜 대화를 이어 붙인 것. 없거나 상한보다 크면 `None`
fn transcript(judge: &Judge, kept: &Kept) -> Result<Option<Vec<u8>>, Error> {
    let asked: Vec<_> = (0..=MAX_PARTS)
        .map(|part| {
            let name = entire::transcript_part(part);
            let path = format!("{}{}/{name}", kept.place.base, kept.folder);
            (&kept.place.commit, path)
        })
        .collect();
    let limits = (MAX_FILE_BYTES, MAX_FILE_BYTES * asked.len() as u64);
    let mut whole: Option<Vec<u8>> = None;
    let mut ended = false;
    for (part, stored) in repo(judge, limits)?
        .read_stored(&asked)?
        .into_iter()
        .enumerate()
    {
        match stored {
            Stored::Missing => ended = true,
            Stored::Content(more) if !ended && part < MAX_PARTS => match &mut whole {
                None => whole = Some(more),
                Some(whole) => {
                    whole.push(b'\n');
                    whole.extend(more);
                }
            },
            Stored::Content(_) | Stored::TooLarge => return Ok(None),
        }
    }
    Ok(whole.filter(|w| w.len() as u64 <= MAX_FILE_BYTES))
}

fn read(tool: Tool, text: &[u8], session_id: &str) -> Result<Record, RecordError> {
    let limits = ReadLimits {
        total_bytes: MAX_FILE_BYTES,
        result_bytes: MAX_FILE_BYTES,
        ..ReadLimits::default()
    };
    match tool {
        Tool::ClaudeCode => claude::read_from(text, session_id, limits),
        Tool::Codex => codex::read_from(text, limits),
    }
}

/// 말마다 그 커밋이 되돌려졌는지, 고친 파일이 그 뒤 바뀌었는지 봄
pub fn compare(judge: &Judge, target: &CommitId, said: &mut [Said]) {
    for said in said {
        let Some((commit, now)) = said.shared.as_mut().and_then(|s| s.commit.as_mut()) else {
            continue;
        };
        // 실패는 화면에 모름으로 나감
        if let Ok(known) = compared(judge, target, commit) {
            *now = known;
        }
    }
}

fn compared(judge: &Judge, target: &CommitId, commit: &CommitId) -> Result<Now, Error> {
    let check = check_commit(&judge.repo()?, target, commit.as_str())?;
    Ok(match (check.state, check.changed_by.first()) {
        (EvidenceState::Changed, Some(by)) => Now::Reverted(by.clone()),
        (EvidenceState::Same, _) => {
            let (touched, changed) = judge.repo()?.changed_since(commit, target)?;
            Now::Standing { touched, changed }
        }
        _ => Now::Unknown,
    })
}

/// 홈 폴더 아래의 경로에서 그 주인의 이름
fn home_owner(path: &str) -> Option<&str> {
    let rest = ["/Users/", "/home/"]
        .iter()
        .find_map(|home| path.strip_prefix(home))?;
    rest.split('/').next().filter(|name| !name.is_empty())
}

const NAME: &str = "[이름]";
const EMAIL: &str = "[이메일]";

/// 글에서 가릴 사람 이름. 첫 글자로 묶음
struct Names(HashMap<char, Vec<String>>);

impl Names {
    /// 영문 이름은 빈칸으로 나눈 세 글자 이상의 조각도 가림
    fn new(names: impl Iterator<Item = String>) -> Self {
        let mut all = BTreeSet::new();
        for name in names {
            let name = name.trim().to_ascii_lowercase();
            let parts = name
                .split_whitespace()
                .filter(|p| p.is_ascii() && p.len() >= 3);
            all.extend(parts.map(str::to_owned));
            if name.chars().nth(1).is_some() {
                all.insert(name);
            }
        }
        let mut by_first: HashMap<char, Vec<String>> = HashMap::new();
        for name in all {
            if let Some(first) = name.chars().next() {
                by_first.entry(first).or_default().push(name);
            }
        }
        for names in by_first.values_mut() {
            names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        }
        Self(by_first)
    }

    /// 이름, 전자우편, 홈 폴더의 이름을 가림. 영문 이름은 낱말로 떨어져 있을 때만
    fn hide(&self, text: &str) -> String {
        let lower = text.to_ascii_lowercase();
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut out = String::with_capacity(text.len());
        let mut before = ' ';
        let mut at = 0;
        while let Some(c) = lower[at..].chars().next() {
            let rest = &lower[at..];
            let ends = |length: usize| !rest[length..].starts_with(word);
            let named = self.0.get(&c).into_iter().flatten().find(|name| {
                rest.starts_with(name.as_str())
                    && (!name.is_ascii() || !word(before) && ends(name.len()))
            });
            let hidden = match named {
                Some(name) => Some((name.len(), NAME)),
                None if word(before) => None,
                None => email(rest).map(|length| (length, EMAIL)),
            };
            if let Some((length, shown)) = hidden {
                out.push_str(shown);
                at += length;
                before = ' ';
                continue;
            }
            let home = ["/users/", "/home/"].iter().find(|h| rest.starts_with(**h));
            if let Some(home) = home {
                out.push_str(&text[at..at + home.len()]);
                at += home.len();
                let stop = |c: char| c == '/' || c.is_whitespace() || "\"'`)]},:;".contains(c);
                let owner = lower[at..].find(stop).unwrap_or(lower.len() - at);
                if owner > 0 {
                    out.push_str(NAME);
                    at += owner;
                }
                before = '/';
                continue;
            }
            out.push_str(&text[at..at + c.len_utf8()]);
            at += c.len_utf8();
            before = c;
        }
        out
    }
}

/// 글의 처음이 전자우편이면 그 길이
fn email(text: &str) -> Option<usize> {
    let local = text.find(|c: char| !(c.is_ascii_alphanumeric() || "._%+-".contains(c)))?;
    let domain = text[local..].strip_prefix('@').filter(|_| local > 0)?;
    let end = domain
        .find(|c: char| !(c.is_ascii_alphanumeric() || ".-".contains(c)))
        .unwrap_or(domain.len());
    domain[..end]
        .trim_matches('.')
        .contains('.')
        .then_some(local + 1 + end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_emails_and_home_folders_are_hidden_but_code_names_are_not() {
        let names = ["Minji Kim", "김민지", "t", "max"].map(str::to_owned);
        let names = Names::new(names.into_iter());
        for (text, want) in [
            ("MINJI KIM이 정함", "[이름]이 정함"),
            ("minji와 김민지님", "[이름]와 [이름]님"),
            ("MAX_RETRY, maximum, t", "MAX_RETRY, maximum, t"),
            ("12+minji-k@users.noreply.github.com에게", "[이메일]에게"),
            ("cd /Users/junho/shop", "cd /Users/[이름]/shop"),
            ("`/home/junho`", "`/home/[이름]`"),
            ("@Retry(3) a@b", "@Retry(3) a@b"),
        ] {
            assert_eq!(names.hide(text), want);
        }
    }
}
