//! Claude Code의 세션 기록. 2.1.357과 2.1.358에서 본 모양을 읽음.
//!
//! 뽑는 내용과 무관한 종류가 새로 생기면 세고 지나감. 누가 한 말인지, 성공 여부,
//! 경로, 명령을 정하는 자리의 모르는 값과 글을 담은 모르는 줄에서는 멈춤

use crate::record::{Cursor, count_unknown, each_line, kind_name, may_carry_within, open};
use crate::{Error, Event, Limits, Outcome, Record, Tool, What};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::BufRead;
use std::path::Path;

/// 내용을 읽지 않는 줄. 사람과 AI의 말, 도구 호출은 여기에 없음
const IGNORED_ROWS: &[&str] = &[
    "agent-name",
    "ai-title",
    "api-request",
    "api-request-blob",
    "api-request-route",
    "api-request-shape",
    "artifact-autoreact-ledger",
    "atis-latch",
    "call-started",
    "cost-state",
    "curious-sprout",
    "data-flow-incomplete",
    "data-flow-records",
    "derived-from",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "mode",
    "permission-mode",
    "pr-link",
    "queue-operation",
    "session-owner",
    "system",
    "tools-used",
];

/// 내용을 읽지 않는 덧붙임. `queued_command`는 사람의 말을 담을 수 있어 따로 봄
const IGNORED_ATTACHMENTS: &[&str] = &[
    "account_memory_recall",
    "auto_mode",
    "auto_mode_rules",
    "bash_output_audience_note",
    "batching_reminder_sent",
    "command_permissions",
    "edited_text_file",
    "invoked_skills",
    "memory_location_notice",
    "silent_turn_reminder",
    "task_reminder",
    "task_status",
    "agent_listing_delta",
    "budget_usd",
    "compact_file_reference",
    "credential_org",
    "critical_system_reminder",
    "date",
    "deferred_tools_delta",
    "deferred_tools_record",
    "environment",
    "file",
    "hook_cancelled",
    "hook_additional_context",
    "hook_success",
    "hook_system_message",
    "instructions",
    "mcp_instructions_delta",
    "nested_memory",
    "model",
    "prompt_snapshot",
    "remote_session_change",
    "session_context",
    "session_cron_carry",
    "skill_listing",
    "thinking_drop",
    "total_tokens_reminder",
];

enum Piece<'a> {
    Typed(&'a str),
    Pasted(&'a str),
    BashInput(&'a str),
    /// 어디까지가 누구의 글인지 가릴 수 없는 부분
    Ambiguous(&'a str),
    /// 도구가 붙였거나 명령이 낸 글. 사람의 말에서 뺌
    Dropped(&'static str),
}

const PASTED: &str = "pasted_content";
const BASH_INPUT: &str = "bash-input";

/// 아는 태그와, 그 조각을 사람의 말에서 빼고 셀 때의 이름
const TAGS: &[(&str, &str)] = &[
    (PASTED, ""),
    (BASH_INPUT, ""),
    ("ide_opened_file", "attached"),
    ("ide_selection", "attached"),
    ("terminal", "attached"),
    ("browser", "attached"),
    ("browser_instruction", "attached"),
    ("bash-stdout", "command-output"),
    ("bash-stderr", "command-output"),
    ("local-command-stdout", "command-output"),
    ("local-command-stderr", "command-output"),
    ("local-command-caveat", "command-output"),
];

/// 태그 속성 길이의 상한
const ATTRIBUTES: usize = 256;

struct Tag<'a> {
    closing: bool,
    name: &'static str,
    why: &'static str,
    /// 붙여 넣기의 `id`. 다른 태그는 늘 `None`
    id: Option<&'a str>,
    len: usize,
}

fn tag_id(attributes: &str) -> Option<&str> {
    let value = attributes.split_once("id=")?.1.strip_prefix('"')?;
    Some(value.split_once('"')?.0)
}

/// `<`로 시작하는 자리의 아는 태그. 상한 안에서 `>`를 못 찾으면 `Some(None)`
fn tag_at(text: &str) -> Option<Option<Tag<'_>>> {
    let rest = text.strip_prefix('<')?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let (name, why, rest) = TAGS.iter().find_map(|(name, why)| {
        let rest = rest.strip_prefix(name)?;
        rest.starts_with(|c: char| c == '>' || c.is_whitespace())
            .then_some((*name, *why, rest))
    })?;
    // `>`보다 `<`가 먼저면 다른 태그와 겹친 것
    let end = rest
        .bytes()
        .take(ATTRIBUTES)
        .position(|b| b == b'>' || b == b'<');
    let Some(end) = end.filter(|&end| rest.as_bytes()[end] == b'>') else {
        return Some(None);
    };
    let id = (name == PASTED).then(|| tag_id(&rest[..end])).flatten();
    let len = text.len() - rest.len() + end + 1;
    Some(Some(Tag {
        closing,
        name,
        why,
        id,
        len,
    }))
}

/// 한 덩어리를 직접 쓴 글, 붙여 넣은 글, 도구가 붙인 글로 나눔.
///
/// 애매하면 사람의 말로 적지 않음. 아는 태그가 여닫기 한 쌍씩 차례로 오지 않으면
/// 첫 태그부터 끝까지를 「누구인지 모름」으로 둠
fn pieces(text: &str) -> Vec<Piece<'_>> {
    fn typed<'a>(out: &mut Vec<Piece<'a>>, t: &'a str) -> bool {
        let t = t.trim();
        if !t.is_empty() {
            out.push(Piece::Typed(t));
        }
        !t.is_empty()
    }
    let text = text.trim();
    let mut out = Vec::new();
    // 열린 조각: 여는 태그, 그 자리
    let mut open: Option<(Tag<'_>, usize)> = None;
    // 아직 내보내지 않은 직접 쓴 글의 시작
    let mut start = 0;
    // 지금까지의 직접 쓴 글 수와, `id` 없는 태그가 마지막으로 닫힐 때의 수
    let mut words = 0;
    let mut closed: HashMap<&str, usize> = HashMap::new();
    // 첫 태그의 자리. 닫는 태그가 먼저 오면 그 앞도 믿지 않음
    let mut first = None;
    let ambiguous = |first: usize| {
        let mut out = Vec::new();
        typed(&mut out, text.get(..first).unwrap_or(""));
        out.push(Piece::Ambiguous(text.get(first..).unwrap_or(text)));
        out
    };
    // 지금까지 읽은 태그의 끝
    let mut read = 0;
    for (at, _) in text.match_indices('<') {
        let Some(found) = text.get(at..).and_then(tag_at) else {
            continue;
        };
        let closing = found.as_ref().is_some_and(|t| t.closing);
        let first = *first.get_or_insert(if closing { 0 } else { at });
        let Some(tag) = found else {
            return ambiguous(first);
        };
        if at < read {
            return ambiguous(first);
        }
        read = at + tag.len;
        match open.take() {
            None if !tag.closing => {
                let Some(between) = text.get(start..at) else {
                    return ambiguous(first);
                };
                words += usize::from(typed(&mut out, between));
                // 같은 태그 사이의 글은 앞 조각의 본문일 수 있음
                if tag.id.is_none() && closed.get(tag.name).is_some_and(|n| words > *n) {
                    return ambiguous(first);
                }
                open = Some((tag, at));
            }
            Some((from, begin)) if tag.closing && tag.name == from.name && tag.id == from.id => {
                let Some(inside) = text.get(begin + from.len..at).map(str::trim) else {
                    return ambiguous(first);
                };
                let end = at + tag.len;
                out.push(match from.name {
                    PASTED => Piece::Pasted(inside),
                    // 사람이 `!`로 돌린 명령은 덩어리 전체가 그 태그일 때만
                    BASH_INPUT if begin == 0 && end == text.len() => Piece::BashInput(inside),
                    BASH_INPUT => return ambiguous(first),
                    _ => Piece::Dropped(from.why),
                });
                // `id` 없는 것만, 가장 앞의 값을 둠
                if from.id.is_none() {
                    closed.entry(from.name).or_insert(words);
                }
                start = end;
            }
            _ => return ambiguous(first),
        }
    }
    if open.is_some() {
        return ambiguous(first.unwrap_or(0));
    }
    typed(&mut out, text.get(start..).unwrap_or(""));
    out
}

/// 결과의 글. 목록이면 첫 글 조각
fn result_text(block: &Value) -> &str {
    let content = block.get("content");
    content
        .and_then(Value::as_str)
        .or_else(|| content?.get(0)?.get("text")?.as_str())
        .unwrap_or_default()
}

/// 거절됐거나 도구가 없어 돌지 않았다는 표시
fn not_run(row: &Value, text: &str) -> bool {
    row.get("toolDenialKind").is_some_and(|k| !k.is_null())
        || row
            .pointer("/permissionDecision/decision")
            .is_some_and(|d| d != "accept")
        || row.get("toolUseResult").and_then(Value::as_str) == Some("User rejected tool use")
        || text.starts_with("<tool_use_error>")
        || text.starts_with("Permission to use ")
        || text.starts_with("The user doesn't want to proceed")
}

fn outcome_of(row: &Value, block: &Value, failed: bool) -> Outcome {
    if failed {
        let text = result_text(block);
        if not_run(row, text) {
            return Outcome::NotRun;
        }
        let code = text
            .strip_prefix("Exit code ")
            .and_then(|c| c.lines().next())
            .and_then(|c| c.parse().ok());
        return code.map_or(Outcome::Unknown, Outcome::Exited);
    }
    let out = row.get("toolUseResult");
    let unsure = out.is_some_and(|o| {
        o.get("backgroundTaskId").is_some()
            || o.get("interrupted") == Some(&Value::Bool(true))
            // 0이 아닌 코드를 오류로 치지 않은 명령(diff, grep, test)
            || o.get("returnCodeInterpretation").is_some()
    });
    if unsure {
        Outcome::Unknown
    } else {
        Outcome::Exited(0)
    }
}

/// 답 하나에 들어가고 나온 토큰. 캐시에서 읽은 것도 문맥에 듦. 하나라도 모르면 없음
fn context_tokens(usage: &Value) -> Option<u64> {
    [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .try_fold(0u64, |sum, name| sum.checked_add(usage[name].as_u64()?))
}

/// 줄 사이의 이음. 되감으면 같은 부모에서 새 갈래가 생김
#[derive(Default)]
struct Tree {
    /// `uuid`와 부모. 부모가 `None`이면 첫 줄
    parents: HashMap<String, Option<String>>,
    /// 사람이 새 차례를 연 줄
    prompts: Vec<String>,
    /// 마지막 말 줄
    leaf: Option<String>,
    /// 위에 담은 크기의 어림
    held: u64,
}

impl Tree {
    fn add(&mut self, row: &Value, kind: &str) {
        let text = |k: &str| row.get(k).and_then(Value::as_str).map(str::to_owned);
        let (Some(uuid), Some(parent)) = (text("uuid"), row.get("parentUuid")) else {
            return;
        };
        let parent = parent.as_str().map(str::to_owned);
        // 압축 경계는 `logicalParentUuid`로 이어짐. 못 이으면 따로 떨어진 것으로 둠
        let boundary = row.get("subtype").and_then(Value::as_str) == Some("compact_boundary");
        let parent = match parent {
            None if boundary => match text("logicalParentUuid") {
                Some(logical) => Some(logical),
                None => Some(String::new()),
            },
            other => other,
        };
        if matches!(kind, "user" | "assistant") {
            self.leaf = Some(uuid.clone());
        }
        let content = row.pointer("/message/content");
        let tool_result = content.and_then(Value::as_array).is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        });
        let inserted = ["isMeta", "isCompactSummary"]
            .iter()
            .any(|k| row.get(k) == Some(&Value::Bool(true)));
        if kind == "user" && !tool_result && !inserted {
            self.held += (size_of::<String>() + uuid.len()) as u64;
            self.prompts.push(uuid.clone());
        }
        // 표의 빈칸과, 갈래를 가릴 때 만드는 표까지 넉넉히 잡음
        let entry = 4 * size_of::<(String, Option<String>)>();
        let text = uuid.len() + parent.as_ref().map_or(0, String::len);
        self.held += (entry + text) as u64;
        self.parents.insert(uuid, parent);
    }

    /// 마지막 말에서 거슬러 오른 길에서 갈라졌고, 그 갈래에 사람의 차례가 있는 줄들
    fn abandoned(&self) -> HashSet<String> {
        let mut path: HashSet<Option<&str>> = HashSet::new();
        let mut at = self.leaf.as_deref();
        while let Some(uuid) = at {
            if !path.insert(Some(uuid)) {
                break;
            }
            match self.parents.get(uuid) {
                Some(Some(parent)) => at = Some(parent),
                Some(None) => {
                    path.insert(None);
                    at = None;
                }
                None => at = None,
            }
        }
        // 길 밖의 줄이 갈라져 나온 자리(길 바로 아래의 줄)
        let mut fork: HashMap<&str, Option<&str>> = HashMap::new();
        for uuid in self.parents.keys() {
            let mut walked = Vec::new();
            let mut at = uuid.as_str();
            let found = loop {
                if path.contains(&Some(at)) {
                    break None;
                }
                if let Some(known) = fork.get(at) {
                    break *known;
                }
                // 고리를 만나면 버린 갈래로 보지 않음
                fork.insert(at, None);
                walked.push(at);
                match self.parents.get(at) {
                    Some(parent) if path.contains(&parent.as_deref()) => break Some(at),
                    Some(Some(parent)) => at = parent,
                    _ => break None,
                }
            };
            for w in walked {
                fork.insert(w, found);
            }
        }
        let turned: HashSet<&str> = self
            .prompts
            .iter()
            .filter_map(|p| fork.get(p.as_str()).copied().flatten())
            .collect();
        fork.into_iter()
            .filter(|(_, root)| root.is_some_and(|r| turned.contains(r)))
            .map(|(uuid, _)| uuid.to_owned())
            .collect()
    }
}

/// 결과를 기다리는 도구 호출. 값은 `events`의 자리
enum Pending {
    Path(usize),
    Command(usize),
    /// 필요한 칸이 없는 호출. 결과가 성공이면 이 오류로 멈춤
    Incomplete(Error),
}

struct Reader {
    at: Cursor,
    /// 말과 일이 담긴 줄에 나온 세션 번호
    sessions: BTreeSet<String>,
    derived: bool,
    context_tokens: Option<u64>,
    /// `events`의 각 자리가 나온 줄의 `uuid`
    sources: Vec<Option<String>>,
    row_uuid: Option<String>,
    tree: Tree,
    /// `events`에 담은 크기의 합
    held: u64,
    /// 실패한 읽기와 고치기는 `None`으로 지움
    events: Vec<Option<Event>>,
    pending: HashMap<String, Pending>,
    unknown: BTreeMap<String, usize>,
    skipped: BTreeMap<&'static str, usize>,
}

/// `root`(`~/.claude/projects`) 안의 기록 파일 하나를 읽음
pub fn read(root: &Path, path: &Path, limits: Limits) -> Result<Record, Error> {
    let stem = path.file_stem().and_then(|s| s.to_str());
    read_from(open(root, path)?, stem.unwrap_or_default(), limits)
}

/// 파일로 두지 않은 기록. `name`은 그 기록의 세션 번호
pub fn read_from(rows: impl BufRead, name: &str, limits: Limits) -> Result<Record, Error> {
    let mut reader = Reader {
        at: Cursor::new(Tool::ClaudeCode),
        sessions: BTreeSet::new(),
        derived: false,
        context_tokens: None,
        sources: Vec::new(),
        row_uuid: None,
        tree: Tree::default(),
        held: 0,
        events: Vec::new(),
        pending: HashMap::new(),
        unknown: BTreeMap::new(),
        skipped: BTreeMap::new(),
    };
    let cut_tail = each_line(rows, limits, u64::MAX, |line, row| {
        reader.at.line = line;
        reader.row(&row)?;
        if reader.held + reader.tree.held > limits.result_bytes {
            return Err(Error::ResultTooLarge);
        }
        Ok(())
    })?;
    // 결과가 없는 읽기와 고치기는 했다고 말하지 않음
    for pending in reader.pending.into_values() {
        match pending {
            Pending::Path(i) => reader.events[i] = None,
            Pending::Incomplete(_) => *reader.skipped.entry("bad-call-unknown").or_default() += 1,
            Pending::Command(_) => {}
        }
    }
    // 되감아 버린 갈래의 말과 일은 지금 대화의 것이 아님
    let abandoned = reader.tree.abandoned();
    for (event, source) in reader.events.iter_mut().zip(&reader.sources) {
        if event.is_some() && source.as_ref().is_some_and(|u| abandoned.contains(u)) {
            *event = None;
            *reader.skipped.entry("rewound").or_default() += 1;
        }
    }
    if reader.sessions.is_empty() {
        return Err(reader.at.shape("sessionId", "없음"));
    }
    // 번호가 섞였거나 복사 표시가 있으면 기록의 이름과 맞는 것만 믿음
    let session_id = match reader.sessions.first() {
        Some(only) if reader.sessions.len() == 1 && (!reader.derived || only == name) => {
            Some(only.clone())
        }
        _ => reader.sessions.get(name).cloned(),
    };
    Ok(Record {
        tool: Tool::ClaudeCode,
        tool_version: reader.at.version,
        session_id,
        commit: None,
        forked_from: None,
        context_tokens: reader.context_tokens,
        events: reader.events.into_iter().flatten().collect(),
        unknown: reader.unknown,
        skipped: reader.skipped,
        cut_tail,
        agent_session: false,
        history_base: None,
    })
}

impl Reader {
    fn row(&mut self, row: &Value) -> Result<(), Error> {
        let kind = self.at.str(row, "type")?;
        self.tree.add(row, kind);
        self.derived |= kind == "derived-from";
        self.row_uuid = row.get("uuid").and_then(Value::as_str).map(str::to_owned);
        if IGNORED_ROWS.contains(&kind) {
            return Ok(());
        }
        if !matches!(kind, "user" | "assistant" | "attachment") {
            // 글을 담은 줄을 지나치면 말을 놓침
            if may_carry_within(row, 2) {
                return Err(self.at.unknown("type", kind));
            }
            count_unknown(&mut self.unknown, "type", kind);
            return Ok(());
        }
        self.at.version = kind_name(self.at.str(row, "version")?).to_owned();
        let session = self.at.str(row, "sessionId")?;
        if !self.sessions.contains(session) {
            self.sessions.insert(session.to_owned());
        }
        if self.at.flag(row, "isSidechain")? {
            return Err(self.at.shape("isSidechain", "true"));
        }
        let meta = Event {
            at: self.at.str(row, "timestamp")?.to_owned(),
            cwd: Some(self.at.str(row, "cwd")?.to_owned()),
            branch: self.at.opt_str(row, "gitBranch")?.map(str::to_owned),
            what: What::Ai(String::new()),
        };
        match kind {
            "user" => self.user(row, meta),
            // 모델 호출이 실패했다는 안내는 AI의 말이 아님
            "assistant" if self.at.flag(row, "isApiErrorMessage")? => self.skip("api-error"),
            "assistant" => self.assistant(row, meta),
            _ => self.attachment(row, meta),
        }
    }

    fn skip(&mut self, why: &'static str) -> Result<(), Error> {
        *self.skipped.entry(why).or_default() += 1;
        Ok(())
    }

    /// 누가 한 말인지 정해 적음. `origin`이 있으면 그것만 보고, 없으면 `source`로 정함
    fn speak(
        &mut self,
        meta: &Event,
        origin: Option<&Value>,
        source: Option<&str>,
        text: &str,
    ) -> Result<(), Error> {
        // `/compact` 같은 내장 명령, 중단 표시
        if text.starts_with("<command-name>") {
            return self.skip("command");
        }
        if text.starts_with("[Request interrupted") {
            return self.skip("interrupted");
        }
        let suggested = source == Some("suggestion_accepted");
        let who: fn(String) -> What = match origin.filter(|o| !o.is_null()) {
            Some(origin) => match self.at.str(origin, "origin.kind")? {
                "human" if suggested => What::Suggested,
                "human" => What::Person,
                "peer" => return self.skip("peer"),
                "task-notification" => return self.skip("task-notification"),
                "auto-continuation" => return self.skip("auto-continuation"),
                other => return Err(self.at.unknown("origin.kind", other)),
            },
            None => match source {
                Some("typed" | "queued" | "sdk") => What::Person,
                Some("suggestion_accepted") => What::Suggested,
                Some("system") => return self.skip("system"),
                Some(other) => return Err(self.at.unknown("promptSource", other)),
                None => What::Unattributed,
            },
        };
        for piece in pieces(text) {
            match piece {
                Piece::Typed(t) => {
                    self.push(meta, who(t.to_owned()));
                }
                Piece::Pasted(t) => {
                    self.push(meta, What::Pasted(t.to_owned()));
                }
                // 사람이 `!`로 직접 돌린 명령. 결과는 따로 확인하지 않음
                Piece::BashInput(t) => {
                    let command = t.to_owned();
                    let outcome = Outcome::Unknown;
                    self.push(meta, What::Command { command, outcome });
                }
                Piece::Ambiguous(t) => {
                    self.skip("ambiguous-tags")?;
                    self.push(meta, What::Unattributed(t.to_owned()));
                }
                Piece::Dropped(why) => self.skip(why)?,
            }
        }
        Ok(())
    }

    fn push(&mut self, meta: &Event, what: What) -> usize {
        self.sources.push(self.row_uuid.clone());
        let event = Event {
            what,
            ..meta.clone()
        };
        self.held += event.size();
        self.events.push(Some(event));
        self.events.len() - 1
    }

    fn assistant(&mut self, row: &Value, meta: Event) -> Result<(), Error> {
        let message = self.at.object(row, "message")?;
        // 도구가 스스로 적은 안내(0)는 모델의 답이 아님
        if let Some(tokens) = context_tokens(&message["usage"]).filter(|n| *n > 0) {
            self.context_tokens = Some(tokens);
        }
        for block in self.at.array(message, "message.content")? {
            match self.at.str(block, "message.content.type")? {
                "thinking" | "redacted_thinking" => {}
                "text" => {
                    let text = self.at.str(block, "message.content.text")?.to_owned();
                    self.push(&meta, What::Ai(text));
                }
                "tool_use" => self.tool_use(block, &meta)?,
                other => return Err(self.at.unknown("message.content.type", other)),
            }
        }
        Ok(())
    }

    fn tool_use(&mut self, block: &Value, meta: &Event) -> Result<(), Error> {
        let id = self.at.str(block, "message.content.id")?.to_owned();
        let input = self.at.object(block, "message.content.input")?;
        // 도구 목록은 열려 있음(MCP 등). 경로나 명령을 아는 도구만 읽음
        let name = self.at.str(block, "message.content.name")?;
        let needed = match name {
            "Bash" => Some(("command", "input.command")),
            "Read" | "Edit" | "Write" => Some(("file_path", "input.file_path")),
            "NotebookEdit" => Some(("notebook_path", "input.notebook_path")),
            _ => None,
        };
        // 잘못 부른 호출일 수 있으므로 결과를 보고 정함
        if let Some((key, at)) = needed
            && input.get(key).is_none()
            && let Err(missing) = self.at.str(input, at)
        {
            self.wait(id, Pending::Incomplete(missing));
            return Ok(());
        }
        let pending = match name {
            "Bash" => {
                let command = self.at.str(input, "input.command")?.to_owned();
                Pending::Command(self.push(
                    meta,
                    What::Command {
                        command,
                        outcome: Outcome::Unknown,
                    },
                ))
            }
            "Read" => {
                let path = self.at.str(input, "input.file_path")?.to_owned();
                Pending::Path(self.push(meta, What::Read(path)))
            }
            "Edit" | "Write" => {
                let path = self.at.str(input, "input.file_path")?.to_owned();
                Pending::Path(self.push(meta, What::Edit(path)))
            }
            "NotebookEdit" => {
                let path = self.at.str(input, "input.notebook_path")?.to_owned();
                Pending::Path(self.push(meta, What::Edit(path)))
            }
            "Grep" | "Glob" => match self.at.opt_str(input, "input.path")? {
                Some(path) => {
                    let path = path.to_owned();
                    Pending::Path(self.push(meta, What::Read(path)))
                }
                None => return Ok(()),
            },
            _ => return Ok(()),
        };
        self.wait(id, pending);
        Ok(())
    }

    fn wait(&mut self, id: String, pending: Pending) {
        // 같은 번호가 다시 오면 앞 호출의 결과는 알 수 없음
        if let Some(Pending::Path(i)) = self.pending.insert(id, pending) {
            self.events[i] = None;
        }
    }

    fn user(&mut self, row: &Value, meta: Event) -> Result<(), Error> {
        let message = self.at.object(row, "message")?;
        let content = message.get("content");
        if self.at.flag(row, "isCompactSummary")? {
            let text = self.at.str(message, "message.content")?.to_owned();
            self.push(&meta, What::Summary(text));
            return Ok(());
        }
        if self.at.flag(row, "isMeta")? {
            return Ok(());
        }
        let source = self.at.opt_str(row, "promptSource")?;
        let origin = row.get("origin");
        if let Some(text) = content.and_then(Value::as_str) {
            return self.speak(&meta, origin, source, text);
        }
        for block in self.at.array(message, "message.content")? {
            match self.at.str(block, "message.content.type")? {
                "tool_result" => self.tool_result(row, block)?,
                "text" => {
                    let text = self.at.str(block, "message.content.text")?;
                    self.speak(&meta, origin, source, text)?;
                }
                kind @ ("image" | "document") => {
                    count_unknown(&mut self.unknown, "content.type", kind);
                }
                other => return Err(self.at.unknown("message.content.type", other)),
            }
        }
        Ok(())
    }

    fn tool_result(&mut self, row: &Value, block: &Value) -> Result<(), Error> {
        let id = self.at.str(block, "message.content.tool_use_id")?;
        let failed = self.at.flag(block, "message.content.is_error")?;
        match self.pending.remove(id) {
            Some(Pending::Path(i)) if failed => self.events[i] = None,
            Some(Pending::Incomplete(_)) if failed => self.skip("bad-call")?,
            Some(Pending::Incomplete(missing)) => return Err(missing),
            Some(Pending::Command(i)) => {
                let got = outcome_of(row, block, failed);
                if let Some(Some(Event {
                    what: What::Command { outcome, .. },
                    ..
                })) = self.events.get_mut(i)
                {
                    *outcome = got;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn attachment(&mut self, row: &Value, meta: Event) -> Result<(), Error> {
        let attachment = self.at.object(row, "attachment")?;
        match self.at.str(attachment, "attachment.type")? {
            // 도구가 도는 중에 끼어든 말
            "queued_command" => self.queued(attachment, &meta),
            kind if IGNORED_ATTACHMENTS.contains(&kind) => Ok(()),
            // 붙임에서 사람의 말을 담는 것은 `queued_command`뿐
            other => {
                count_unknown(&mut self.unknown, "attachment.type", other);
                Ok(())
            }
        }
    }

    fn queued(&mut self, attachment: &Value, meta: &Event) -> Result<(), Error> {
        match self.at.str(attachment, "attachment.commandMode")? {
            "prompt" => {}
            "task-notification" => {
                return self.skip("task-notification");
            }
            other => return Err(self.at.unknown("attachment.commandMode", other)),
        }
        let origin = attachment.get("origin");
        // 그림을 붙여 넣으면 글이 블록 목록으로 옴
        if let Some(text) = attachment.get("prompt").and_then(Value::as_str) {
            return self.speak(meta, origin, None, text);
        }
        for block in self.at.array(attachment, "attachment.prompt")? {
            match self.at.str(block, "attachment.prompt.type")? {
                "text" => {
                    let text = self.at.str(block, "attachment.prompt.text")?;
                    self.speak(meta, origin, None, text)?;
                }
                "image" | "document" => {}
                other => return Err(self.at.unknown("attachment.prompt.type", other)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Piece, pieces};

    const MARK: char = '※';
    const NAMES: &[&str] = &[
        "terminal",
        "browser",
        "pasted_content",
        "bash-input",
        "bash-stdout",
    ];

    /// 씨앗을 고정한 xorshift
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }

        /// 태그 조각을 이어 붙인 글. 감싸는 쪽의 `id="real"`은 만들지 않음
        fn junk(&mut self, wrapper: &str, mark: bool) -> String {
            // 절반은 낱글자 잡음 없이 태그 단위로만 이어 짝이 맞는 글을 만듦
            let whole = self.below(2) == 0;
            let mut out = String::new();
            for _ in 0..self.below(9) {
                // 감싸는 것과 같은 이름이 자주 나와야 짝이 헷갈림
                let name = match self.below(3) {
                    0 if !whole => NAMES[self.below(NAMES.len())],
                    _ => wrapper,
                };
                let kind = match whole {
                    true => [6, 7, 12, 13, 14][self.below(5)],
                    false => self.below(15),
                };
                match kind {
                    0 => out.push('<'),
                    1 => out.push('>'),
                    2 => out.push('/'),
                    3 => out.push(' '),
                    4 => out.push_str(" id=\"k\""),
                    5 => out.push_str(name),
                    6 => out += &format!("<{name}>"),
                    7 => out += &format!("</{name}>"),
                    8 => out += &format!("<{name} "),
                    9 => out += &format!("</{name} "),
                    10 => out += &format!("<{name} id=\"k\">"),
                    11 => out += &format!("</{name} id=\"k\">"),
                    12 => out += &format!("<{name}>말</{name}>"),
                    13 => out += &format!("<{name} id=\"k\">말</{name} id=\"k\">"),
                    _ if mark => out.push(MARK),
                    _ => out.push('말'),
                }
            }
            out
        }
    }

    /// 어떤 글에도 패닉하지 않고, 조각 안에 넣은 글자는 사람의 말이 되지 않음
    #[test]
    fn random_tag_soup_never_panics_or_leaks_into_a_persons_word() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for _ in 0..200_000 {
            let name = NAMES[random.below(NAMES.len())];
            pieces(&random.junk(name, false));

            let id = if name == "pasted_content" && random.below(2) == 0 {
                " id=\"real\""
            } else {
                ""
            };
            // 앞 글이 깨져 있으면 늘 애매해지므로 절반은 비움
            let (before, inside, after) = (
                match random.below(2) {
                    0 => String::new(),
                    _ => random.junk(name, false),
                },
                random.junk(name, true),
                random.junk(name, false),
            );
            let text = format!("{before}<{name}{id}>{inside}{MARK}</{name}{id}>{after}");
            for piece in pieces(&text) {
                match piece {
                    Piece::Typed(t) => assert!(!t.contains(MARK), "{text:?}: {t:?}"),
                    Piece::BashInput(t) => {
                        assert!(!t.contains(MARK) || name == "bash-input", "{text:?}: {t:?}")
                    }
                    _ => {}
                }
            }
        }
    }
}
