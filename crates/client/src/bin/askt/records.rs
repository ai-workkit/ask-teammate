//! 이 저장소에서 한 내 Claude Code와 Codex 대화에서 낱말이 든 말을 찾음.
//!
//! 사람과 AI의 글만 씀. 압축 요약, 붙여 넣은 자료, 누구의 것인지 모르는 글, 도구가 읽고
//! 부른 것은 보지 않음. 내는 글은 말 전체를 가린 뒤에 자른 것

use crate::team::Shared;
use askt_agents::{Error, Event, HistoryBase, Limits, Record, Tool, What, claude, codex};
use askt_evidence::{Mask, Repo, has_private_key};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// 한 번에 여는 파일, 그 바이트의 합, 파일 하나의 상한(시작값)
pub(super) const MAX_FILES: usize = 200;
pub(super) const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// 조각 하나의 줄과 바이트의 상한
const EXCERPT_LINES: usize = 8;
const EXCERPT_BYTES: usize = 600;

/// 기록에서 찾은 말 한 조각
#[derive(Debug, Clone)]
pub struct Said {
    /// 말한 때. 기록에 적힌 글 그대로
    pub at: String,
    pub who: &'static str,
    pub tool: &'static str,
    /// 가린 글에서 자른 것
    pub text: String,
    /// 팀이 git에 올린 기록이면 그 자리. 내 컴퓨터의 기록이면 없음
    pub shared: Option<Shared>,
}

/// 낱말이 든 말을 모음. 내 기록과 팀 기록이 함께 씀
pub struct Words {
    terms: Vec<String>,
    seen: HashSet<(String, String)>,
    found: Vec<(usize, Said)>,
    /// 개인 키 머리말이 있어 뺀 말의 수
    pub keyed: usize,
}

impl Words {
    pub fn new(terms: &[String]) -> Self {
        Self {
            terms: terms.iter().map(|t| t.to_lowercase()).collect(),
            seen: HashSet::new(),
            found: Vec::new(),
            keyed: 0,
        }
    }

    fn score(&self, text: &str) -> usize {
        let lower = text.to_lowercase();
        let hit = |t: &&String| lower.contains(t.as_str());
        self.terms.iter().filter(hit).count()
    }

    /// 사람이나 AI의 말이고 낱말이 들었으면 가려서 담음
    pub fn add(
        &mut self,
        event: &Event,
        tool: Tool,
        mask: Mask,
        shared: impl FnOnce() -> Option<Shared>,
    ) {
        let Some((who, text)) = words_of(event) else {
            return;
        };
        // 복사한 세션은 같은 말을 다시 담음
        if self.score(text) == 0 || !self.seen.insert((event.at.clone(), text.to_owned())) {
            return;
        }
        if has_private_key(text.as_bytes()) {
            self.keyed += 1;
            return;
        }
        let shown = mask(text);
        let hits = self.score(&shown);
        if hits == 0 {
            return;
        }
        let said = Said {
            at: event.at.clone(),
            who,
            tool: tool.name(),
            text: excerpt(&shown, &self.terms),
            shared: shared(),
        };
        self.found.push((hits, said));
    }

    /// 낱말을 많이 든 것, 새 것의 차례로 `limit`개
    pub fn best(mut self, limit: usize) -> Vec<Said> {
        self.found
            .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.at.cmp(&a.1.at)));
        let found = self.found.into_iter().take(limit);
        found.map(|(_, said)| said).collect()
    }
}

#[derive(Debug, Default)]
pub struct Search {
    /// 읽은 파일 수
    pub read: usize,
    /// 모르는 모양, 상한, 마감으로 읽지 못한 파일 수
    pub unread: usize,
    /// 되감은 자리를 알 수 없어 뺀 Codex 파일 수
    pub unplaced: usize,
    /// 압축돼 읽지 않은 Codex 파일 수. 첫 줄도 읽지 못해 어느 저장소의 것인지 모름
    pub packed: usize,
    /// 있는데 열지 못한 폴더 수
    pub shut: usize,
}

/// 기록을 두는 폴더
pub struct Folders {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
}

impl Folders {
    /// 두 도구가 쓰는 자리. 저장소 안을 가리키면 쓰지 않음. 저장소가 지어 둔 것일 수 있음
    pub fn from_env(repo: &Repo) -> Self {
        // 상대 경로는 부른 자리에 따라 뜻이 달라져 받지 않음
        let absolute = |variable: &str| {
            std::env::var_os(variable)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = absolute("HOME").filter(|h| h.is_absolute());
        let folder = |variable: &str, default: &str, inside: &str| {
            absolute(variable)
                .or_else(|| Some(home.as_ref()?.join(default)))
                .map(|dir| dir.join(inside))
                .filter(|dir| repo.is_apart(dir))
                .and_then(|dir| dir.canonicalize().ok())
        };
        Self {
            claude: folder("CLAUDE_CONFIG_DIR", ".claude", "projects"),
            codex: folder("CODEX_HOME", ".codex", "sessions"),
        }
    }
}

struct File {
    tool: Tool,
    path: PathBuf,
    changed: SystemTime,
    bytes: u64,
    /// 뒤의 파일이 이어 받은 자리
    cut: Option<HistoryBase>,
}

fn file(tool: Tool, path: PathBuf) -> Option<File> {
    let meta = path.metadata().ok()?;
    (meta.is_file() && path.extension().is_some_and(|e| e == "jsonl")).then(|| File {
        tool,
        changed: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        bytes: meta.len(),
        path,
        cut: None,
    })
}

/// 폴더 안의 것. 폴더가 아니면 비어 있고, 열지 못하면 `shut`에 셈
fn entries(dir: &Path, shut: &mut usize) -> Vec<PathBuf> {
    let read = std::fs::read_dir(dir).and_then(|all| all.map(|e| Ok(e?.path())).collect());
    read.unwrap_or_else(|e| {
        *shut += usize::from(!matches!(
            e.kind(),
            ErrorKind::NotADirectory | ErrorKind::NotFound
        ));
        Vec::new()
    })
}

/// Claude Code가 작업 폴더의 경로로 짓는 폴더 이름. 영문과 숫자가 아닌 글자는 `-`
fn project_name(dir: &Path) -> String {
    dir.to_string_lossy()
        .chars()
        .flat_map(|c| {
            let keep = c.is_ascii_alphanumeric();
            std::iter::repeat_n(if keep { c } else { '-' }, c.len_utf16())
        })
        .collect()
}

/// 이름이 이 저장소의 작업 폴더나 그 안에서 시작한 것처럼 보이는 폴더의 파일만 고름.
/// 다른 프로젝트의 기록은 열지 않음
fn claude_files(root: &Path, repo: &Repo, shut: &mut usize) -> Vec<File> {
    let names: Vec<String> = repo.work_dirs().iter().map(|d| project_name(d)).collect();
    entries(root, shut)
        .into_iter()
        .filter(|dir| {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            names.iter().any(|mine| {
                name.strip_prefix(mine.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
        })
        .flat_map(|dir| entries(&dir, shut))
        .filter_map(|path| file(Tool::ClaudeCode, path))
        .collect()
}

/// 이 저장소에서 시작한 Claude Code 세션의 파일과, 그 세션을 시작한 작업 폴더의 맨 위. 새로 고친
/// 것부터. 아래 폴더에서 시작한 것은 맨 위에서 이을 수 없어 뺌
pub fn sessions(root: &Path, repo: &Repo) -> Vec<(PathBuf, PathBuf)> {
    let mut found: Vec<(File, PathBuf)> = repo
        .work_dirs()
        .into_iter()
        .flat_map(|work| {
            let folder = root.join(project_name(&work));
            let files = entries(&folder, &mut 0).into_iter();
            files.filter_map(move |path| Some((file(Tool::ClaudeCode, path)?, work.clone())))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    found.into_iter().map(|(f, work)| (f.path, work)).collect()
}

/// Codex의 파일 이름 `rollout-<때>-<세션>[_<새 번호>].jsonl[.zst]`. 되감으면(`thread/revert`)
/// 세션 번호는 그대로 두고 새 번호를 붙인 파일을 만듦. 되감지 않은 파일의 번호는 세션 번호
struct Name {
    at: String,
    session: String,
    rollout: String,
}

fn rollout_name(path: &Path) -> Option<Name> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let core = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let at = core.get(..19)?;
    let ids = core.get(19..)?.strip_prefix('-')?;
    let (session, rollout) = ids.split_once('_').unwrap_or((ids, ids));
    Some(Name {
        at: at.to_owned(),
        session: session.to_owned(),
        rollout: rollout.to_owned(),
    })
}

struct Rollout {
    name: Name,
    path: PathBuf,
    /// 압축돼 있거나 첫 줄을 모르면 없음
    head: Option<codex::Head>,
}

/// 첫 줄만 보고 이 저장소에서 시작한 세션을 고름. 세션마다 마지막 파일에서 이어지는 사슬만 씀.
/// 사슬 밖의 파일은 되감아 버린 것
fn codex_files(root: &Path, repo: &Repo, deadline: Instant, search: &mut Search) -> Vec<File> {
    let mut paths = vec![root.to_owned()];
    // 연, 월, 일 아래의 파일
    for _ in 0..4 {
        paths = paths
            .iter()
            .flat_map(|d| entries(d, &mut search.shut))
            .collect();
    }
    let mine = |head: &codex::Head| repo.owns(Path::new(&head.cwd));
    let mut rollouts = Vec::new();
    for path in paths {
        if Instant::now() >= deadline {
            // 되감은 자리를 다 모으지 못하면 어느 것도 믿지 않음
            search.unread += 1;
            return Vec::new();
        }
        let plain = path.extension().is_some_and(|e| e == "jsonl");
        let head = if plain {
            let head = codex::head(root, &path, Limits::default()).ok();
            search.unread += usize::from(head.is_none());
            head
        } else {
            search.packed += usize::from(path.extension().is_some_and(|e| e == "zst"));
            None
        };
        match rollout_name(&path) {
            Some(name) => rollouts.push(Rollout { name, path, head }),
            // 이름의 모양을 모르면 어느 세션의 어느 자리인지 알 수 없음
            None => search.unplaced += usize::from(head.as_ref().is_some_and(mine)),
        }
    }
    let by_id: HashMap<&str, usize> = rollouts
        .iter()
        .enumerate()
        .map(|(i, r)| (r.name.rollout.as_str(), i))
        .collect();
    let mut sessions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, r) in rollouts.iter().enumerate() {
        sessions.entry(&r.name.session).or_default().push(i);
    }
    let mut files = Vec::new();
    for (session, members) in sessions {
        let owned: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| rollouts[i].head.as_ref().is_some_and(mine))
            .collect();
        // 때가 같으면 새 번호(UUIDv7)가 뒤인 것. Codex가 마지막 파일을 고르는 방법
        let Some(last) = members
            .iter()
            .copied()
            .max_by_key(|&i| (&rollouts[i].name.at, &rollouts[i].name.rollout))
        else {
            continue;
        };
        if owned.is_empty() {
            continue;
        }
        let (chain, whole) = chain(&rollouts, &by_id, session, last);
        if !whole {
            search.unplaced += owned
                .iter()
                .filter(|&&i| chain.iter().all(|(used, _)| *used != i))
                .count();
        }
        for (i, cut) in chain {
            if !owned.contains(&i) {
                continue;
            }
            if let Some(mut file) = file(Tool::Codex, rollouts[i].path.clone()) {
                file.cut = cut;
                files.push(file);
            }
        }
    }
    files
}

/// 마지막 파일에서 `history_base`를 따라간 파일과 각자 읽을 끝. 사슬을 끝까지 알면 `true`
fn chain(
    rollouts: &[Rollout],
    by_id: &HashMap<&str, usize>,
    session: &str,
    last: usize,
) -> (Vec<(usize, Option<HistoryBase>)>, bool) {
    let mut chain: Vec<(usize, Option<HistoryBase>)> = Vec::new();
    let mut next = (last, None);
    let mut until = None;
    loop {
        let (i, cut) = next;
        let Some(head) = rollouts[i]
            .head
            .as_ref()
            .filter(|h| h.session_id == session)
        else {
            return (chain, false);
        };
        chain.push((i, cut));
        let Some(base) = &head.history_base else {
            return (chain, true);
        };
        let Some(&before) = by_id.get(base.rollout_id.as_str()) else {
            return (chain, false);
        };
        // 복사해 온 세션의 파일은 그 세션의 사슬로 읽음
        if rollouts[before].name.session != session {
            return (chain, true);
        }
        let Some(end) = base.end_ordinal_exclusive else {
            return (chain, false);
        };
        if chain.iter().any(|(used, _)| *used == before) {
            return (chain, false);
        }
        // 더 앞으로 되감았으면 그 앞의 파일도 거기까지임
        let end = until.map_or(end, |u: u64| u.min(end));
        until = Some(end);
        let mut cut = base.clone();
        cut.end_ordinal_exclusive = Some(end);
        next = (before, Some(cut));
    }
}

fn read(folders: &Folders, file: &File) -> Option<Result<Record, Error>> {
    let limits = Limits {
        total_bytes: MAX_FILE_BYTES,
        result_bytes: MAX_FILE_BYTES,
        ..Limits::default()
    };
    Some(match (file.tool, &file.cut) {
        (Tool::ClaudeCode, _) => claude::read(folders.claude.as_ref()?, &file.path, limits),
        (Tool::Codex, None) => codex::read(folders.codex.as_ref()?, &file.path, limits),
        (Tool::Codex, Some(cut)) => {
            codex::read_before(folders.codex.as_ref()?, &file.path, limits, cut)
        }
    })
}

/// 낱말이 든 말을 `words`에 더함
pub fn search(
    repo: &Repo,
    folders: &Folders,
    words: &mut Words,
    mask: Mask,
    deadline: Instant,
) -> Search {
    let mut search = Search::default();
    let mut files = match &folders.claude {
        Some(root) => claude_files(root, repo, &mut search.shut),
        None => Vec::new(),
    };
    if let Some(root) = &folders.codex {
        files.extend(codex_files(root, repo, deadline, &mut search));
    }
    files.sort_by(|a, b| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    let mut owned: HashMap<String, bool> = HashMap::new();
    let mut bytes = 0;
    for (i, f) in files.iter().enumerate() {
        bytes += f.bytes;
        if i >= MAX_FILES || bytes > MAX_TOTAL_BYTES || Instant::now() >= deadline {
            search.unread += files.len() - i;
            break;
        }
        let record = match read(folders, f) {
            Some(Ok(record)) => record,
            _ => {
                search.unread += 1;
                continue;
            }
        };
        search.read += 1;
        // 다른 AI가 시킨 세션의 말은 내 말이 아님
        if record.agent_session {
            continue;
        }
        for event in &record.events {
            if Instant::now() >= deadline {
                break;
            }
            let Some(cwd) = &event.cwd else { continue };
            let mine = *owned
                .entry(cwd.clone())
                .or_insert_with(|| repo.owns(Path::new(cwd)));
            if mine {
                words.add(event, record.tool, mask, || None);
            }
        }
    }
    search
}

fn words_of(event: &Event) -> Option<(&'static str, &str)> {
    match &event.what {
        What::Person(text) => Some(("사람이 한 말", text)),
        What::Suggested(text) => Some(("도구의 제안을 사람이 받아들인 말", text)),
        What::Ai(text) => Some(("AI가 한 말", text)),
        _ => None,
    }
}

/// 낱말이 처음 나온 줄의 둘레. 상한을 넘으면 낱말이 남도록 자름
fn excerpt(text: &str, terms: &[String]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let (at, column) = lines
        .iter()
        .enumerate()
        .find_map(|(i, line)| Some((i, column_of(line, terms)?)))
        .unwrap_or_default();
    let first = at.saturating_sub(2);
    let window = lines[first..lines.len().min(at + EXCERPT_LINES - 2)].join("\n");
    let mut start = 0;
    if window.len() > EXCERPT_BYTES {
        let line_start: usize = lines[first..at].iter().map(|l| l.len() + 1).sum();
        // 앞줄이 길면 낱말이 든 줄부터, 그 줄도 길면 낱말의 조금 앞부터
        start = line_start + column.saturating_sub(EXCERPT_BYTES / 3);
        while !window.is_char_boundary(start) {
            start -= 1;
        }
    }
    let mut end = window.len().min(start + EXCERPT_BYTES);
    while !window.is_char_boundary(end) {
        end -= 1;
    }
    window[start..end].to_owned()
}

/// 줄에서 낱말이 처음 나오는 바이트 자리. 소문자로 바꾸면 길이가 달라지는 글자가 있어 원문의 자리로 셈
fn column_of(line: &str, terms: &[String]) -> Option<usize> {
    let mut lower = String::new();
    let mut origin = Vec::new();
    for (i, c) in line.char_indices() {
        lower.extend(c.to_lowercase());
        origin.resize(lower.len(), i);
    }
    let at = terms.iter().filter_map(|t| lower.find(t.as_str())).min()?;
    origin.get(at).copied()
}
