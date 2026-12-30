//! Claude Code의 세션 기록. 2.1.357과 2.1.358에서 본 모양을 읽음.
//!
//! 뽑는 내용과 무관한 종류가 새로 생기면 세고 지나감. 누가 한 말인지, 성공 여부,
//! 경로, 명령을 정하는 자리의 모르는 값과 글을 담은 모르는 줄에서는 멈춤

use crate::record::{Cursor, count_unknown, each_line, kind_name, may_carry_within};
use crate::{Error, Event, Limits, Outcome, Record, Tool, What};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    /// 도구가 붙였거나 명령이 낸 글. 사람의 말에서 뺌
    Dropped(&'static str),
}

const PASTED: &str = "pasted_content";

/// 도구가 붙이는 태그. `id`가 없어 본문의 가짜 닫는 태그와 가릴 수 없음
const TOOL_TAGS: &[(&str, &str)] = &[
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

/// 태그 속성 길이의 상한. 넘으면 태그로 보지 않음
const ATTRIBUTES: usize = 256;

/// `<name …>`의 이름 뒤를 속성과 나머지로 나눔
fn end_tag(rest: &str) -> Option<(&str, &str)> {
    if !rest.starts_with(|c: char| c == '>' || c.is_whitespace()) {
        return None;
    }
    let at = rest.bytes().take(ATTRIBUTES).position(|b| b == b'>')?;
    Some((&rest[..at], &rest[at + 1..]))
}

fn open_tag<'a>(text: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    end_tag(text.strip_prefix('<')?.strip_prefix(name)?)
}

fn tag_id(attributes: &str) -> Option<&str> {
    let value = attributes.split_once("id=")?.1.strip_prefix('"')?;
    Some(value.split_once('"')?.0)
}

/// 닫는 태그의 자리(시작, 끝)
type Spans = Vec<(usize, usize)>;

/// 붙여 넣기의 닫는 태그는 `id`별로, 도구 태그의 것은 이름별로 한 번에 모음
fn closers(text: &str) -> (HashMap<Option<&str>, Spans>, Vec<Spans>) {
    let mut pasted: HashMap<Option<&str>, Spans> = HashMap::new();
    let mut tools: Vec<Spans> = vec![Vec::new(); TOOL_TAGS.len()];
    for (at, _) in text.match_indices("</") {
        let rest = &text[at + 2..];
        if let Some((attributes, after)) = rest.strip_prefix(PASTED).and_then(end_tag) {
            let span = (at, text.len() - after.len());
            pasted.entry(tag_id(attributes)).or_default().push(span);
            continue;
        }
        for (i, (name, _)) in TOOL_TAGS.iter().enumerate() {
            if let Some((_, after)) = rest.strip_prefix(name).and_then(end_tag) {
                tools[i].push((at, text.len() - after.len()));
                break;
            }
        }
    }
    (pasted, tools)
}

/// 붙여 넣기를 닫는 자리. `id`가 있으면 같은 `id`의 첫 태그, 없으면 마지막 태그
fn close_pasted(
    closers: &HashMap<Option<&str>, Spans>,
    id: Option<&str>,
    body: usize,
) -> Option<(usize, usize)> {
    let spans = closers.get(&id)?;
    let found = match id {
        Some(_) => spans.get(spans.partition_point(|(start, _)| *start < body)),
        None => spans.last(),
    };
    found.copied().filter(|(start, _)| *start >= body)
}

/// 한 덩어리를 직접 쓴 글, 붙여 넣은 글, 도구가 붙인 글로 나눔.
///
/// 본문이 가짜 닫는 태그로 그 뒤를 사람의 말로 만들 수 없게, 붙여 넣기는 `id`가 같은
/// 태그로만 닫고 도구 태그는 그 이름의 마지막 태그까지로 봄
fn pieces(text: &str) -> Vec<Piece<'_>> {
    // 사람이 `!`로 돌린 명령은 덩어리 전체가 그 태그일 때만
    let whole = text.trim();
    if let Some((_, body)) = open_tag(whole, "bash-input")
        && let Some(command) = body.strip_suffix("</bash-input>")
    {
        return vec![Piece::BashInput(command.trim())];
    }

    fn typed<'a>(out: &mut Vec<Piece<'a>>, t: &'a str) {
        if !t.trim().is_empty() {
            out.push(Piece::Typed(t.trim()));
        }
    }
    let (pasted, mut tools) = closers(text);
    // 닫힌 붙여 넣기 안의 닫는 태그는 남의 글이므로 도구 태그를 닫지 못함
    let mut regions: Spans = Vec::new();
    let mut covered = 0;
    for (at, _) in text.match_indices('<') {
        if at >= covered
            && let Some((attributes, rest)) = open_tag(&text[at..], PASTED)
            && let Some((_, end)) =
                close_pasted(&pasted, tag_id(attributes), text.len() - rest.len())
        {
            regions.push((at, end));
            covered = end;
        }
    }
    for spans in &mut tools {
        spans.retain(|(start, _)| {
            let i = regions.partition_point(|(from, _)| from <= start);
            i == 0 || regions[i - 1].1 <= *start
        });
    }

    let first = text.len() - text.trim_start().len();
    let mut out = Vec::new();
    // `start`부터가 아직 내보내지 않은 직접 쓴 글
    let (mut start, mut from) = (0, 0);
    while let Some(at) = text[from..].find('<').map(|i| from + i) {
        from = at + 1;
        let (piece, end) = if let Some((attributes, rest)) = open_tag(&text[at..], PASTED) {
            let body = text.len() - rest.len();
            // 닫히지 않은 붙여 넣기는 끝까지 붙여 넣은 글로 봄
            let (inside, end) =
                close_pasted(&pasted, tag_id(attributes), body).unwrap_or((text.len(), text.len()));
            (Piece::Pasted(text[body..inside].trim()), end)
        } else {
            let Some((i, why, rest)) = TOOL_TAGS
                .iter()
                .enumerate()
                .find_map(|(i, (name, why))| Some((i, *why, open_tag(&text[at..], name)?.1)))
            else {
                continue;
            };
            let body = text.len() - rest.len();
            match tools[i].last().filter(|(close, _)| *close >= body) {
                Some((_, end)) => (Piece::Dropped(why), *end),
                // 닫히지 않으면 덩어리를 여는 것만 태그로 봄. 글 가운데의 낱말일 수 있음
                None if at == first => (Piece::Dropped(why), text.len()),
                None => continue,
            }
        };
        typed(&mut out, &text[start..at]);
        out.push(piece);
        start = end;
        from = end;
    }
    typed(&mut out, &text[start..]);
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
}

struct Reader {
    at: Cursor,
    /// 말과 일이 담긴 줄에 나온 세션 번호
    sessions: BTreeSet<String>,
    derived: bool,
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
    let mut reader = Reader {
        at: Cursor::new(Tool::ClaudeCode),
        sessions: BTreeSet::new(),
        derived: false,
        sources: Vec::new(),
        row_uuid: None,
        tree: Tree::default(),
        held: 0,
        events: Vec::new(),
        pending: HashMap::new(),
        unknown: BTreeMap::new(),
        skipped: BTreeMap::new(),
    };
    let cut_tail = each_line(root, path, limits, |line, row| {
        reader.at.line = line;
        reader.row(&row)?;
        if reader.held + reader.tree.held > limits.result_bytes {
            return Err(Error::ResultTooLarge);
        }
        Ok(())
    })?;
    // 결과가 없는 읽기와 고치기는 했다고 말하지 않음
    for pending in reader.pending.into_values() {
        if let Pending::Path(i) = pending {
            reader.events[i] = None;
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
    // 번호가 섞였거나 복사 표시가 있으면 파일 이름과 맞는 것만 믿음
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let session_id = match reader.sessions.first() {
        Some(only) if reader.sessions.len() == 1 && (!reader.derived || only == stem) => {
            Some(only.clone())
        }
        _ => reader.sessions.get(stem).cloned(),
    };
    Ok(Record {
        tool: Tool::ClaudeCode,
        tool_version: reader.at.version,
        session_id,
        commit: None,
        forked_from: None,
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
        let pending = match self.at.str(block, "message.content.name")? {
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
        // 같은 번호가 다시 오면 앞 호출의 결과는 알 수 없음
        if let Some(Pending::Path(i)) = self.pending.insert(id, pending) {
            self.events[i] = None;
        }
        Ok(())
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
