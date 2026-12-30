//! 이 저장소에서 한 내 Claude Code와 Codex 대화에서 낱말이 든 말을 찾음.
//!
//! 사람과 AI의 글만 씀. 압축 요약, 붙여 넣은 자료, 누구의 것인지 모르는 글, 도구가 읽고
//! 부른 것은 보지 않음. 내는 글은 말 전체를 가린 뒤에 자른 것

use askt_agents::{Error, Event, HistoryBase, Limits, Record, Tool, What, claude, codex};
use askt_evidence::{Mask, Repo, has_private_key};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// 한 번에 여는 파일, 그 바이트의 합, 파일 하나의 상한(시작값)
const MAX_FILES: usize = 200;
const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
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
}

#[derive(Debug, Default)]
pub struct Search {
    pub said: Vec<Said>,
    /// 읽은 파일 수
    pub read: usize,
    /// 모르는 모양, 상한, 마감으로 읽지 못한 파일 수
    pub unread: usize,
    /// 개인 키 머리말이 있어 뺀 말의 수
    pub keyed: usize,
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

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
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
fn claude_files(root: &Path, repo: &Repo) -> Vec<File> {
    let names: Vec<String> = repo.work_dirs().iter().map(|d| project_name(d)).collect();
    entries(root)
        .filter(|dir| {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            names.iter().any(|mine| {
                name.strip_prefix(mine.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
        })
        .flat_map(|dir| entries(&dir))
        .filter_map(|path| file(Tool::ClaudeCode, path))
        .collect()
}

/// 첫 줄만 보고 이 저장소에서 시작한 세션을 고름. 되감아 버린 자리는 모든 파일의 첫 줄에서 모음
fn codex_files(root: &Path, repo: &Repo, deadline: Instant, unread: &mut usize) -> Vec<File> {
    let mut paths = vec![root.to_owned()];
    // 연, 월, 일 아래의 파일
    for _ in 0..4 {
        paths = paths.iter().flat_map(|d| entries(d)).collect();
    }
    let mut heads = Vec::new();
    for path in paths {
        if Instant::now() >= deadline {
            // 되감은 자리를 다 모으지 못하면 어느 것도 믿지 않음
            *unread += 1;
            return Vec::new();
        }
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        match codex::head(root, &path, Limits::default()) {
            Ok(head) => heads.push((path, head)),
            Err(_) => *unread += 1,
        }
    }
    let cuts = cuts(&heads);
    heads
        .into_iter()
        .filter(|(_, head)| repo.owns(Path::new(&head.cwd)))
        .filter_map(|(path, head)| {
            let cut = cut_of(&cuts, &path, &head.session_id);
            let mut file = file(Tool::Codex, path)?;
            file.cut = cut;
            Some(file)
        })
        .collect()
}

/// 이어 받힌 파일의 번호와 그 자리. 여럿이면 가장 앞의 것
fn cuts(heads: &[(PathBuf, codex::Head)]) -> HashMap<String, HistoryBase> {
    let mut cuts: HashMap<String, HistoryBase> = HashMap::new();
    let base_of = |id: &str| {
        heads
            .iter()
            .find(|(path, head)| is_rollout(path, &head.session_id, id))
            .and_then(|(_, head)| head.history_base.as_ref())
    };
    let earliest = |a: Option<u64>, b: Option<u64>| a.into_iter().chain(b).min();
    for (_, head) in heads {
        let mut base = head.history_base.as_ref();
        let mut ordinal = None;
        let mut seen = HashSet::new();
        while let Some(b) = base.filter(|b| seen.insert(b.rollout_id.clone())) {
            // 더 앞으로 되감았으면 그 앞의 파일도 거기까지임
            ordinal = earliest(ordinal, b.end_ordinal_exclusive);
            let cut = cuts
                .entry(b.rollout_id.clone())
                .or_insert_with(|| b.clone());
            cut.end_ordinal_exclusive = earliest(cut.end_ordinal_exclusive, ordinal);
            cut.end_byte_offset = earliest(cut.end_byte_offset, b.end_byte_offset);
            base = base_of(&b.rollout_id);
        }
    }
    cuts
}

/// `rollout-<때>-<번호>.jsonl`이거나 세션 번호가 그것인 파일
fn is_rollout(path: &Path, session: &str, id: &str) -> bool {
    session == id
        || path
            .file_stem()
            .is_some_and(|s| s.to_string_lossy().ends_with(id))
}

fn cut_of(cuts: &HashMap<String, HistoryBase>, path: &Path, session: &str) -> Option<HistoryBase> {
    cuts.iter()
        .find(|(id, _)| is_rollout(path, session, id))
        .map(|(_, cut)| cut.clone())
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

/// 낱말이 든 말을 많이 든 것, 새 것의 차례로 `limit`개
pub fn search(
    repo: &Repo,
    folders: &Folders,
    terms: &[String],
    limit: usize,
    mask: Mask,
    deadline: Instant,
) -> Search {
    let mut search = Search::default();
    let mut files = match &folders.claude {
        Some(root) => claude_files(root, repo),
        None => Vec::new(),
    };
    if let Some(root) = &folders.codex {
        files.extend(codex_files(root, repo, deadline, &mut search.unread));
    }
    files.sort_by(|a, b| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    let terms: Vec<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    let score = |text: &str| {
        let lower = text.to_lowercase();
        terms.iter().filter(|t| lower.contains(t.as_str())).count()
    };
    let mut owned: HashMap<String, bool> = HashMap::new();
    let mut seen = HashSet::new();
    let mut found: Vec<(usize, Said)> = Vec::new();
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
        for event in record.events {
            if Instant::now() >= deadline {
                break;
            }
            let Some((who, text)) = words_of(&event) else {
                continue;
            };
            let Some(cwd) = &event.cwd else { continue };
            if !*owned
                .entry(cwd.clone())
                .or_insert_with(|| repo.owns(Path::new(cwd)))
                || score(text) == 0
            {
                continue;
            }
            // 복사한 세션은 같은 말을 다시 담음
            if !seen.insert((event.at.clone(), text.to_owned())) {
                continue;
            }
            if has_private_key(text.as_bytes()) {
                search.keyed += 1;
                continue;
            }
            let shown = mask(text);
            let hits = score(&shown);
            if hits == 0 {
                continue;
            }
            found.push((
                hits,
                Said {
                    at: event.at,
                    who,
                    tool: match record.tool {
                        Tool::ClaudeCode => "Claude Code",
                        Tool::Codex => "Codex",
                    },
                    text: excerpt(&shown, &terms),
                },
            ));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.at.cmp(&a.1.at)));
    search.said = found
        .into_iter()
        .take(limit)
        .map(|(_, said)| said)
        .collect();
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

/// 낱말이 처음 나온 줄의 둘레
fn excerpt(text: &str, terms: &[String]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let (at, column) = lines
        .iter()
        .enumerate()
        .find_map(|(i, line)| {
            let lower = line.to_lowercase();
            let column = terms.iter().filter_map(|t| lower.find(t.as_str())).min()?;
            Some((i, column))
        })
        .unwrap_or_default();
    // 긴 줄은 낱말 둘레만 남김
    let near = |line: &str, column: usize| {
        let mut start = column.saturating_sub(EXCERPT_BYTES / 3).min(line.len());
        while !line.is_char_boundary(start) {
            start -= 1;
        }
        line[start..].to_owned()
    };
    let mut out = match lines.get(at) {
        Some(line) if line.len() > EXCERPT_BYTES => near(line, column),
        _ => lines[at.saturating_sub(2)..lines.len().min(at + EXCERPT_LINES - 2)].join("\n"),
    };
    if out.len() > EXCERPT_BYTES {
        // 앞줄이 길어 낱말이 잘려 나가지 않게 낱말이 든 줄부터
        out = lines[at..lines.len().min(at + EXCERPT_LINES)].join("\n");
    }
    let mut end = out.len().min(EXCERPT_BYTES);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}
