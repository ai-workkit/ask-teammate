//! Claude Code의 세션 기록. 2.1.357과 2.1.358에서 본 모양을 읽음.
//!
//! 뽑는 내용과 무관한 종류가 새로 생기면 세고 지나감. 누가 한 말인지, 성공 여부,
//! 경로, 명령을 정하는 자리의 모르는 값과 글을 담은 모르는 줄에서는 멈춤

use crate::record::{Cursor, count_unknown, each_line};
use crate::{Error, Event, Limits, Record, Tool, What};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// 내용을 읽지 않는 줄. 사람과 AI의 말, 도구 호출은 여기에 없음
const IGNORED_ROWS: &[&str] = &[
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
    "command_permissions",
    "edited_text_file",
    "invoked_skills",
    "memory_location_notice",
    "silent_turn_reminder",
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
    "hook_additional_context",
    "hook_success",
    "hook_system_message",
    "instructions",
    "mcp_instructions_delta",
    "model",
    "prompt_snapshot",
    "remote_session_change",
    "session_context",
    "skill_listing",
    "thinking_drop",
    "total_tokens_reminder",
];

/// 결과를 기다리는 도구 호출. 값은 `events`의 자리
enum Pending {
    Path(usize),
    Command(usize),
}

struct Reader {
    at: Cursor,
    session_id: Option<String>,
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
        session_id: None,
        events: Vec::new(),
        pending: HashMap::new(),
        unknown: BTreeMap::new(),
        skipped: BTreeMap::new(),
    };
    let cut_tail = each_line(root, path, limits, |line, row| {
        reader.at.line = line;
        reader.row(&row)
    })?;
    // 결과가 없는 읽기와 고치기는 했다고 말하지 않음
    for pending in reader.pending.into_values() {
        if let Pending::Path(i) = pending {
            reader.events[i] = None;
        }
    }
    let Some(session_id) = reader.session_id else {
        return Err(reader.at.shape("sessionId", "없음"));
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
    })
}

impl Reader {
    fn row(&mut self, row: &Value) -> Result<(), Error> {
        let kind = self.at.str(row, "type")?;
        if IGNORED_ROWS.contains(&kind) {
            return Ok(());
        }
        if !matches!(kind, "user" | "assistant" | "attachment") {
            // 글을 담은 줄을 지나치면 말을 놓침
            if row.get("message").is_some() {
                return Err(self.at.unknown("type", kind));
            }
            count_unknown(&mut self.unknown, "type", kind);
            return Ok(());
        }
        self.at.version = self.at.str(row, "version")?.to_owned();
        let session = self.at.str(row, "sessionId")?;
        self.session_id.get_or_insert_with(|| session.to_owned());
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
        // `/compact` 같은 내장 명령과 그 출력, 중단 표시
        if text.starts_with("<command-name>") || text.starts_with("<local-command-") {
            return self.skip("command");
        }
        if text.starts_with("[Request interrupted") {
            return self.skip("interrupted");
        }
        let text = text.to_owned();
        let suggested = source == Some("suggestion_accepted");
        let what = match origin.filter(|o| !o.is_null()) {
            Some(origin) => match self.at.str(origin, "origin.kind")? {
                "human" if suggested => What::Suggested(text),
                "human" => What::Person(text),
                "peer" => return self.skip("peer"),
                "task-notification" => return self.skip("task-notification"),
                "auto-continuation" => return self.skip("auto-continuation"),
                other => return Err(self.at.unknown("origin.kind", other)),
            },
            None => match source {
                Some("typed" | "queued" | "sdk") => What::Person(text),
                Some("suggestion_accepted") => What::Suggested(text),
                Some("system") => return self.skip("system"),
                Some(other) => return Err(self.at.unknown("promptSource", other)),
                None => What::Unattributed(text),
            },
        };
        self.push(meta, what);
        Ok(())
    }

    fn push(&mut self, meta: &Event, what: What) -> usize {
        self.events.push(Some(Event {
            what,
            ..meta.clone()
        }));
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
                        exit_code: None,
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
        self.pending.insert(id, pending);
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
                let code = if failed {
                    // 거절된 호출에는 종료 코드가 없음
                    block
                        .get("content")
                        .and_then(Value::as_str)
                        .and_then(|c| c.strip_prefix("Exit code "))
                        .and_then(|c| c.lines().next())
                        .and_then(|c| c.parse().ok())
                } else {
                    let out = row.get("toolUseResult");
                    let unfinished = out.is_some_and(|o| {
                        o.get("backgroundTaskId").is_some()
                            || o.get("interrupted") == Some(&Value::Bool(true))
                    });
                    (!unfinished).then_some(0)
                };
                if let Some(Some(Event {
                    what: What::Command { exit_code, .. },
                    ..
                })) = self.events.get_mut(i)
                {
                    *exit_code = code;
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
            other => {
                if attachment.get("message").is_some() || attachment.get("prompt").is_some() {
                    return Err(self.at.unknown("attachment.type", other));
                }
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
