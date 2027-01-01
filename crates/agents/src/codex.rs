//! Codex의 세션 기록. codex-cli 0.167~0.180에서 본 모양을 읽음.
//!
//! 뽑는 내용과 무관한 종류가 새로 생기면 세고 지나감. 말한 이, 성공 여부, 경로,
//! 명령, 커밋을 정하는 자리의 모르는 값과 글을 담은 모르는 줄에서는 멈춤
//!
//! 대화와 도구 결과는 `event_msg`의 `item_completed`에서 읽음. 같은 내용이 담긴
//! `response_item`에는 프로그램이 넣은 글이 섞여 있어 읽지 않음

use crate::record::{Cursor, count_key, count_unknown, each_line, kind_name, may_carry, open};
use crate::{Error, Event, HistoryBase, Limits, Outcome, Record, Tool, What};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::Path;

/// 내용을 읽지 않는 줄
const IGNORED_ROWS: &[&str] = &["compacted", "token_usage_record", "world_state"];

const IGNORED_EVENTS: &[&str] = &[
    "raw_response_completed",
    "task_complete",
    "thread_settings_applied",
    "token_count",
    "turn_aborted",
];

const IGNORED_RESPONSE_ITEMS: &[&str] = &[
    "additional_tools",
    "compaction",
    "configuration_update",
    "custom_tool_call",
    "custom_tool_call_output",
    "function_call",
    "function_call_output",
    "message",
    "reasoning",
];

/// 뽑지 않는 것으로 아는 항목. 수만 남김
const COUNTED_ITEMS: &[&str] = &[
    // AI가 다른 AI에게 시킨 일. 사람의 말도 이 AI의 답도 아님
    "CollabAgentToolCall",
    "ImageView",
    "McpToolCall",
    "Plan",
    "Reasoning",
    "WebSearch",
];

/// Codex가 IDE 문맥이나 참조한 대화를 사람의 글 앞에 붙일 때 그 사이에 두는 줄
const REQUEST_HEADING: &str = "## My request for Codex:";
const IDE_HEADING: &str = "# Context from my IDE setup:";

enum Request<'a> {
    /// 붙은 것이 없음
    Plain,
    /// 구분선 뒤의 사람이 쓴 글
    After(&'a str),
    /// 어디부터가 사람의 글인지 가릴 수 없음
    Unclear,
}

fn request(text: &str) -> Request<'_> {
    let mut parts = text.split(REQUEST_HEADING);
    let before = parts.next().unwrap_or_default();
    match (parts.next(), parts.next()) {
        (Some(after), None) => Request::After(after.trim()),
        (None, _) if !before.trim_start().starts_with(IDE_HEADING) => Request::Plain,
        _ => Request::Unclear,
    }
}

struct Session {
    id: String,
    cwd: String,
    branch: Option<String>,
    commit: Option<String>,
    forked_from: Option<String>,
    /// 사람이 시작한 세션. 아니면 `UserMessage`를 사람의 말로 적지 않음
    by_person: bool,
    /// 다른 AI가 시작한 세션
    agent: bool,
    history_base: Option<HistoryBase>,
    /// 지금 차례의 작업 폴더
    now: String,
    /// 시작 폴더를 벗어난 적이 있음
    moved: bool,
}

/// 다른 AI가 시작한 세션이라는 표시가 있음
fn started_by_agent(meta: &Value) -> bool {
    let thread = meta.get("thread_source").and_then(Value::as_str);
    meta.get("parent_thread_id").is_some_and(|p| !p.is_null())
        || matches!(
            thread,
            Some("subagent" | "guardian_review" | "memory_consolidation")
        )
        || meta.pointer("/source/subagent").is_some()
        || meta.pointer("/source/internal").is_some()
}

/// 사람이 시작한 세션인지. 하위 에이전트의 표시가 있거나 모르는 출처면 아님
fn started_by_person(meta: &Value) -> bool {
    let thread = meta.get("thread_source").and_then(Value::as_str);
    if started_by_agent(meta) {
        return false;
    }
    match meta.get("source") {
        None => true,
        Some(Value::String(s)) => matches!(s.as_str(), "cli" | "exec" | "vscode"),
        Some(_) => thread == Some("user"),
    }
}

struct Reader {
    at: Cursor,
    session: Option<Session>,
    events: Vec<Event>,
    /// `response_item`에 AI의 답이 있었음
    answered: bool,
    unknown: BTreeMap<String, usize>,
    skipped: BTreeMap<&'static str, usize>,
    /// 차례마다 그때까지의 `events` 수
    turns: Vec<usize>,
    /// AI의 글을 읽은 적이 있음
    spoke: bool,
    /// `events`에 담은 크기의 합
    held: u64,
}

/// `root`(`~/.codex/sessions`) 안의 기록 파일 하나를 읽음
pub fn read(root: &Path, path: &Path, limits: Limits) -> Result<Record, Error> {
    read_from(open(root, path)?, limits)
}

/// 파일로 두지 않은 기록
pub fn read_from(rows: impl BufRead, limits: Limits) -> Result<Record, Error> {
    read_cut(rows, limits, None)
}

/// 뒤의 파일이 이어 받은 자리까지만 읽음. 그 뒤는 되감아 버린 말일 수 있음.
/// 자리를 알 수 없으면 아무것도 읽지 않고 오류를 냄
pub fn read_before(
    root: &Path,
    path: &Path,
    limits: Limits,
    base: &HistoryBase,
) -> Result<Record, Error> {
    read_cut(open(root, path)?, limits, Some(base))
}

/// 첫 줄에서 아는, 내용을 읽기 전의 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub session_id: String,
    /// 세션을 시작한 작업 폴더
    pub cwd: String,
    pub history_base: Option<HistoryBase>,
}

/// 파일의 첫 줄만 읽음
pub fn head(root: &Path, path: &Path, limits: Limits) -> Result<Head, Error> {
    let mut found = None;
    let first = each_line(open(root, path)?, limits, u64::MAX, |_, row| {
        let mut reader = Reader::new();
        reader.row(&row)?;
        found = reader.session.map(|s| Head {
            session_id: s.id,
            cwd: s.cwd,
            history_base: s.history_base,
        });
        // 첫 줄에서 그침
        Err(Error::TooLarge)
    });
    match (found, first) {
        (Some(head), _) => Ok(head),
        (None, Err(e)) if e != Error::TooLarge => Err(e),
        _ => Err(Cursor::new(Tool::Codex).shape("session_meta", "없음")),
    }
}

fn read_cut(
    rows: impl BufRead,
    limits: Limits,
    cut: Option<&HistoryBase>,
) -> Result<Record, Error> {
    let until_ordinal = cut.and_then(|c| c.end_ordinal_exclusive);
    let until_byte = match cut {
        Some(c) => c
            .end_byte_offset
            .unwrap_or(if until_ordinal.is_some() { u64::MAX } else { 0 }),
        None => u64::MAX,
    };
    let mut reader = Reader::new();
    let cut_tail = each_line(rows, limits, until_byte, |line, row| {
        reader.at.line = line;
        // 자리를 모르는 줄은 앞의 것인지 알 수 없어 뺌
        if until_ordinal
            .is_some_and(|end| line > 1 && row["ordinal"].as_u64().is_none_or(|n| n >= end))
        {
            return Ok(());
        }
        reader.row(&row)?;
        if reader.held > limits.result_bytes {
            return Err(Error::ResultTooLarge);
        }
        Ok(())
    })?;
    let Some(session) = reader.session else {
        return Err(reader.at.shape("session_meta", "없음"));
    };
    if reader.answered && !reader.spoke && !cut_tail && cut.is_none() {
        return Err(reader.at.shape("item_completed", "AI의 글 없음"));
    }
    Ok(Record {
        tool: Tool::Codex,
        tool_version: reader.at.version,
        session_id: Some(session.id),
        // 다른 저장소의 일이 섞였으면 시작 때의 커밋을 붙이지 않음
        commit: session.commit.filter(|_| !session.moved),
        forked_from: session.forked_from,
        context_tokens: None,
        events: reader.events,
        unknown: reader.unknown,
        skipped: reader.skipped,
        cut_tail,
        agent_session: session.agent,
        history_base: session.history_base,
    })
}

impl Reader {
    fn new() -> Self {
        Reader {
            at: Cursor::new(Tool::Codex),
            session: None,
            events: Vec::new(),
            answered: false,
            unknown: BTreeMap::new(),
            skipped: BTreeMap::new(),
            turns: Vec::new(),
            spoke: false,
            held: 0,
        }
    }

    fn row(&mut self, row: &Value) -> Result<(), Error> {
        let kind = self.at.str(row, "type")?;
        if self.session.is_none() {
            if kind != "session_meta" {
                return Err(self.at.shape("session_meta", "없음"));
            }
            return self.session_meta(row);
        }
        if kind == "session_meta" {
            return Err(self.at.shape("session_meta", "두 번"));
        }
        match kind {
            "event_msg" => {
                let payload = self.at.object(row, "payload")?;
                match self.at.str(payload, "payload.type")? {
                    "item_completed" => self.item(row, payload),
                    "task_started" => {
                        self.turns.push(self.events.len());
                        Ok(())
                    }
                    "thread_rolled_back" => self.roll_back(payload),
                    known if IGNORED_EVENTS.contains(&known) => Ok(()),
                    other => self.pass("event_msg", "payload.type", other, payload),
                }
            }
            "response_item" => {
                let payload = self.at.object(row, "payload")?;
                let role = payload.get("role").and_then(Value::as_str);
                self.answered |= role == Some("assistant");
                match self.at.str(payload, "payload.type")? {
                    known if IGNORED_RESPONSE_ITEMS.contains(&known) => Ok(()),
                    other => self.pass("response_item", "payload.type", other, payload),
                }
            }
            "turn_context" => {
                let payload = self.at.object(row, "payload")?;
                let cwd = self.at.opt_str(payload, "payload.cwd")?;
                if let (Some(cwd), Some(session)) = (cwd, self.session.as_mut()) {
                    session.moved |= !Path::new(cwd).starts_with(&session.cwd);
                    session.now = cwd.to_owned();
                }
                Ok(())
            }
            known if IGNORED_ROWS.contains(&known) => Ok(()),
            other => {
                let payload = row.get("payload").unwrap_or(&Value::Null);
                self.pass("type", "type", other, payload)
            }
        }
    }

    /// 처음 보는 종류. 글이 들어 있으면 멈추고, 아니면 세고 지나감
    fn pass(
        &mut self,
        group: &str,
        at: &'static str,
        name: &str,
        body: &Value,
    ) -> Result<(), Error> {
        if may_carry(body) {
            return Err(self.at.unknown(at, name));
        }
        count_unknown(&mut self.unknown, group, name);
        Ok(())
    }

    fn roll_back(&mut self, payload: &Value) -> Result<(), Error> {
        let turns = payload.get("num_turns").and_then(Value::as_u64);
        let keep = turns
            .and_then(|n| self.turns.len().checked_sub(usize::try_from(n).ok()?))
            .ok_or_else(|| self.at.shape("payload.num_turns", "차례 수와 맞지 않음"))?;
        if let Some(&start) = self.turns.get(keep) {
            *self.skipped.entry("rewound").or_default() += self.events.len() - start;
            self.events.truncate(start);
            self.turns.truncate(keep);
        }
        Ok(())
    }

    fn session_meta(&mut self, row: &Value) -> Result<(), Error> {
        let payload = self.at.object(row, "payload")?;
        let version = self.at.str(payload, "payload.cli_version")?;
        self.at.version = kind_name(version).to_owned();
        let owned = |s: Option<&str>| s.map(str::to_owned);
        let (branch, commit) = match payload.get("git") {
            None | Some(Value::Null) => (None, None),
            Some(git) => (
                owned(self.at.opt_str(git, "git.branch")?),
                owned(self.at.opt_str(git, "git.commit_hash")?),
            ),
        };
        let history_base = match payload.get("history_base") {
            None | Some(Value::Null) => None,
            Some(base) => Some(HistoryBase {
                rollout_id: self
                    .at
                    .str(base, "payload.history_base.thread_id")?
                    .to_owned(),
                end_ordinal_exclusive: base.get("end_ordinal_exclusive").and_then(Value::as_u64),
                end_byte_offset: base.get("end_byte_offset").and_then(Value::as_u64),
            }),
        };
        let cwd = self.at.str(payload, "payload.cwd")?.to_owned();
        self.session = Some(Session {
            id: self.at.str(payload, "payload.id")?.to_owned(),
            now: cwd.clone(),
            moved: false,
            cwd,
            forked_from: owned(self.at.opt_str(payload, "payload.forked_from_id")?),
            branch,
            commit,
            by_person: started_by_person(payload),
            agent: started_by_agent(payload),
            history_base,
        });
        Ok(())
    }

    fn push(&mut self, at: &str, cwd: Option<&str>, what: What) {
        self.spoke |= matches!(what, What::Ai(_));
        let session = self.session.as_ref();
        let cwd = cwd.or_else(|| session.map(|s| s.now.as_str()));
        // 시작 폴더 밖이면 시작 때의 브랜치를 붙이지 않음
        let branch = session
            .filter(|s| cwd.is_some_and(|c| Path::new(c).starts_with(&s.cwd)))
            .and_then(|s| s.branch.clone());
        let event = Event {
            at: at.to_owned(),
            cwd: cwd.map(str::to_owned),
            branch,
            what,
        };
        self.held += event.size();
        self.events.push(event);
    }

    fn item(&mut self, row: &Value, payload: &Value) -> Result<(), Error> {
        let at = self.at.str(row, "timestamp")?;
        let item = self.at.object(payload, "payload.item")?;
        match self.at.str(item, "item.type")? {
            kind @ ("UserMessage" | "AgentMessage") => {
                let person = kind == "UserMessage";
                let block_kind = if person { "text" } else { "Text" };
                let by_person = self.session.as_ref().is_some_and(|s| s.by_person);
                for block in self.at.array(item, "item.content")? {
                    let found = self.at.str(block, "item.content.type")?;
                    if person && matches!(found, "image" | "local_image" | "skill" | "mention") {
                        count_unknown(&mut self.unknown, "content.type", found);
                        continue;
                    }
                    if found != block_kind {
                        return Err(self.at.unknown("item.content.type", found));
                    }
                    let mut text = self.at.str(block, "item.content.text")?;
                    let mut unclear = false;
                    if person {
                        match request(text) {
                            Request::Plain => {}
                            Request::After(typed) => {
                                *self.skipped.entry("attached").or_default() += 1;
                                text = typed;
                            }
                            Request::Unclear => {
                                *self.skipped.entry("ambiguous-context").or_default() += 1;
                                unclear = true;
                            }
                        }
                    }
                    if text.is_empty() {
                        continue;
                    }
                    let text = text.to_owned();
                    let what = match (person, by_person && !unclear) {
                        (true, true) => What::Person(text),
                        (true, false) => What::Unattributed(text),
                        (false, _) => What::Ai(text),
                    };
                    self.push(at, None, what);
                }
                Ok(())
            }
            "CommandExecution" => self.command(at, item),
            "FileChange" => {
                let changes = self.at.object(item, "item.changes")?;
                match self.at.str(item, "item.status")? {
                    "completed" => {
                        for (path, change) in changes.as_object().into_iter().flatten() {
                            self.push(at, None, What::Edit(path.clone()));
                            // 이름을 바꾼 고치기의 새 경로
                            let to = self.at.opt_str(change, "item.changes.move_path")?;
                            if let Some(to) = to {
                                self.push(at, None, What::Edit(to.to_owned()));
                            }
                        }
                    }
                    "failed" | "declined" | "in_progress" => {}
                    other => return Err(self.at.unknown("item.status", other)),
                }
                Ok(())
            }
            "ContextCompaction" => Ok(()),
            // 무슨 확장인지까지 셈
            "Extension" => {
                let inner = item.get("kind").and_then(Value::as_str);
                let inner = inner.map_or(String::new(), |k| format!(":{}", kind_name(k)));
                count_key(&mut self.unknown, format!("item.type=Extension{inner}"));
                Ok(())
            }
            known if COUNTED_ITEMS.contains(&known) => {
                count_unknown(&mut self.unknown, "item.type", known);
                Ok(())
            }
            other => self.pass("item.type", "item.type", other, item),
        }
    }

    fn command(&mut self, at: &str, item: &Value) -> Result<(), Error> {
        let parts = self
            .at
            .array(item, "item.command")?
            .iter()
            .map(|p| {
                p.as_str()
                    .ok_or_else(|| self.at.shape("item.command", "글이 아닌 조각"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        // 셸로 감싼 명령은 안의 것만
        let command = match parts.as_slice() {
            [_, "-lc", script] => (*script).to_owned(),
            _ => parts.join(" "),
        };
        let exit_code = match item.get("exit_code") {
            None | Some(Value::Null) => None,
            Some(code) => Some(
                code.as_i64()
                    .and_then(|c| i32::try_from(c).ok())
                    .ok_or_else(|| {
                        let found = if code.is_string() {
                            "글"
                        } else {
                            "범위 밖"
                        };
                        self.at.shape("item.exit_code", found)
                    })?,
            ),
        };
        let status = self.at.str(item, "item.status")?;
        let outcome = match (status, exit_code) {
            ("declined", _) => Outcome::NotRun,
            // `failed`의 음수 코드는 돌다가 중단되거나 실패한 때에도 적힘
            ("completed" | "failed", Some(code @ 0..)) => Outcome::Exited(code),
            ("completed" | "failed" | "in_progress", _) => Outcome::Unknown,
            (other, _) => return Err(self.at.unknown("item.status", other)),
        };
        let cwd = self.at.str(item, "item.cwd")?;
        let cwd = folder(cwd).ok_or_else(|| self.at.shape("item.cwd", "풀 수 없는 주소"))?;
        let cwd = cwd.as_str();
        self.push(at, Some(cwd), What::Command { command, outcome });
        // 실패한 명령이 무엇을 읽었는지는 말할 수 없음
        if outcome != Outcome::Exited(0) {
            return Ok(());
        }
        for parsed in self.at.array(item, "item.parsed_cmd")? {
            if self.at.str(parsed, "item.parsed_cmd.type")? == "read" {
                let path = self.at.str(parsed, "item.parsed_cmd.path")?;
                let path = Path::new(cwd).join(path).to_string_lossy().into_owned();
                self.push(at, Some(cwd), What::Read(path));
            }
        }
        Ok(())
    }
}

/// `file://` 주소면 `%XX`를 풂. 아니면 그대로
fn folder(cwd: &str) -> Option<String> {
    let Some(encoded) = cwd.strip_prefix("file://") else {
        return Some(cwd.to_owned());
    };
    let mut parts = encoded.split('%');
    let mut out = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let hex = part.get(..2)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        out.push(u8::from_str_radix(hex, 16).ok()?);
        out.extend_from_slice(&part.as_bytes()[2..]);
    }
    String::from_utf8(out).ok()
}
