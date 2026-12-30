//! Codex의 세션 기록. codex-cli 0.179.0의 `exec` 시험 세션에서 본 모양만 읽음.
//!
//! 대화와 도구 결과는 `event_msg`의 `item_completed`에서 읽음. 같은 내용이 담긴
//! `response_item`에는 프로그램이 넣은 글이 섞여 있어 읽지 않음

use crate::record::{Cursor, each_line};
use crate::{Error, Event, Limits, Record, Tool, What};
use serde_json::Value;
use std::path::Path;

/// 내용을 읽지 않는 줄
const IGNORED_ROWS: &[&str] = &[
    "compacted",
    "response_item",
    "token_usage_record",
    "turn_context",
    "world_state",
];

const IGNORED_EVENTS: &[&str] = &[
    "task_complete",
    "task_started",
    "thread_settings_applied",
    "token_count",
    "turn_aborted",
];

struct Session {
    id: String,
    cwd: String,
    branch: Option<String>,
    commit: Option<String>,
    forked_from: Option<String>,
}

struct Reader {
    at: Cursor,
    session: Option<Session>,
    events: Vec<Event>,
    /// `response_item`에 AI의 답이 있었음
    answered: bool,
}

/// `root`(`~/.codex/sessions`) 안의 기록 파일 하나를 읽음
pub fn read(root: &Path, path: &Path, limits: Limits) -> Result<Record, Error> {
    let mut reader = Reader {
        at: Cursor::new(Tool::Codex),
        session: None,
        events: Vec::new(),
        answered: false,
    };
    let cut_tail = each_line(root, path, limits, |line, row| {
        reader.at.line = line;
        reader.row(&row)
    })?;
    let Some(session) = reader.session else {
        return Err(reader.at.shape("session_meta", "없음"));
    };
    let spoke = reader.events.iter().any(|e| matches!(e.what, What::Ai(_)));
    if reader.answered && !spoke && !cut_tail {
        return Err(reader.at.shape("item_completed", "AI의 글 없음"));
    }
    Ok(Record {
        tool: Tool::Codex,
        tool_version: reader.at.version,
        session_id: session.id,
        commit: session.commit,
        forked_from: session.forked_from,
        events: reader.events,
        cut_tail,
    })
}

impl Reader {
    fn row(&mut self, row: &Value) -> Result<(), Error> {
        let kind = self.at.str(row, "type")?;
        if self.session.is_none() {
            if kind != "session_meta" {
                return Err(self.at.shape("session_meta", "없음"));
            }
            return self.session_meta(row);
        }
        match kind {
            "event_msg" => {
                let payload = self.at.object(row, "payload")?;
                match self.at.str(payload, "payload.type")? {
                    "item_completed" => self.item(row, payload),
                    known if IGNORED_EVENTS.contains(&known) => Ok(()),
                    other => Err(self.at.unknown("payload.type", other)),
                }
            }
            "response_item" => {
                let role = row.pointer("/payload/role").and_then(Value::as_str);
                self.answered |= role == Some("assistant");
                Ok(())
            }
            known if IGNORED_ROWS.contains(&known) => Ok(()),
            other => Err(self.at.unknown("type", other)),
        }
    }

    fn session_meta(&mut self, row: &Value) -> Result<(), Error> {
        let payload = self.at.object(row, "payload")?;
        self.at.version = self.at.str(payload, "payload.cli_version")?.to_owned();
        let owned = |s: Option<&str>| s.map(str::to_owned);
        let (branch, commit) = match payload.get("git") {
            None | Some(Value::Null) => (None, None),
            Some(git) => (
                owned(self.at.opt_str(git, "git.branch")?),
                owned(self.at.opt_str(git, "git.commit_hash")?),
            ),
        };
        self.session = Some(Session {
            id: self.at.str(payload, "payload.id")?.to_owned(),
            cwd: self.at.str(payload, "payload.cwd")?.to_owned(),
            forked_from: owned(self.at.opt_str(payload, "payload.forked_from_id")?),
            branch,
            commit,
        });
        Ok(())
    }

    fn push(&mut self, at: &str, cwd: Option<&str>, what: What) {
        let session = self.session.as_ref();
        self.events.push(Event {
            at: at.to_owned(),
            cwd: cwd
                .map(str::to_owned)
                .or_else(|| session.map(|s| s.cwd.clone())),
            branch: session.and_then(|s| s.branch.clone()),
            what,
        });
    }

    fn item(&mut self, row: &Value, payload: &Value) -> Result<(), Error> {
        let at = self.at.str(row, "timestamp")?;
        let item = self.at.object(payload, "payload.item")?;
        match self.at.str(item, "item.type")? {
            kind @ ("UserMessage" | "AgentMessage") => {
                let person = kind == "UserMessage";
                let block_kind = if person { "text" } else { "Text" };
                for block in self.at.array(item, "item.content")? {
                    let found = self.at.str(block, "item.content.type")?;
                    if found != block_kind {
                        return Err(self.at.unknown("item.content.type", found));
                    }
                    let text = self.at.str(block, "item.content.text")?.to_owned();
                    let what = if person {
                        What::Person(text)
                    } else {
                        What::Ai(text)
                    };
                    self.push(at, None, what);
                }
                Ok(())
            }
            "CommandExecution" => self.command(at, item),
            "FileChange" => {
                let changes = self.at.object(item, "item.changes")?;
                if self.at.str(item, "item.status")? == "completed" {
                    for path in changes.as_object().into_iter().flat_map(|c| c.keys()) {
                        self.push(at, None, What::Edit(path.clone()));
                    }
                }
                Ok(())
            }
            "ContextCompaction" => Ok(()),
            other => Err(self.at.unknown("item.type", other)),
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
        let cwd = self.at.str(item, "item.cwd")?;
        let cwd = cwd.strip_prefix("file://").unwrap_or(cwd);
        self.push(at, Some(cwd), What::Command { command, exit_code });
        // 실패한 명령이 무엇을 읽었는지는 말할 수 없음
        if exit_code != Some(0) {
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
