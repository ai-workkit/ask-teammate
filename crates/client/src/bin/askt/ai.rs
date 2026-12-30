//! 답을 만드는 AI를 도구 없이 띄움. 지금은 Claude Code만 씀.
//!
//! AI는 빈 폴더에서 돌고 파일, 명령, 네트워크, MCP 도구를 받지 않음. 옵션이 듣지 않는
//! 판일 수 있어, 시작할 때 AI가 알리는 도구 목록을 보고 다르면 답을 버림.
//!
//! Codex는 셸을 꺼도 도구가 남고 그것이 어디까지 닿는지 재지 않아 쓰지 않음

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// AI가 낸 글의 상한
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
/// 정한 모양의 답을 내는 도구. 아무것도 읽거나 바꾸지 않음
const ANSWER_TOOL: &str = "StructuredOutput";
/// AI에게 넘기는 환경 변수. 로그인과 접속에 필요한 것만
const PASSED_ENV: [&str; 13] = [
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CONFIG_DIR",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
];

pub struct Claude {
    pub exe: PathBuf,
    pub model: String,
    /// PATH에서 저장소 안을 뺀 것
    pub path: std::ffi::OsString,
}

pub struct Reply {
    pub output: Value,
    pub cost: f64,
}

pub struct Failed {
    pub message: String,
    /// AI가 알려 준 비용. 알리기 전에 끝났으면 없음
    pub cost: Option<f64>,
}

fn failed(message: impl Into<String>) -> Failed {
    Failed {
        message: message.into(),
        cost: None,
    }
}

/// 빈 폴더. 버릴 때 지움
struct EmptyDir(PathBuf);

impl EmptyDir {
    fn new() -> std::io::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("askt-ai-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for EmptyDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Claude {
    fn command(&self, dir: &Path, system: &str, schema: &str, budget: f64) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.current_dir(dir).env_clear().env("PATH", &self.path);
        for name in PASSED_ENV {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .args(["-p", "--output-format", "stream-json", "--verbose"])
            .args(["--include-hook-events", "--model", &self.model])
            // 도구, MCP, 설정, 훅, 플러그인, 명령, 기록 남기기를 모두 끔
            .args(["--tools", ""])
            .args(["--strict-mcp-config", "--setting-sources", ""])
            .args(["--safe-mode", "--restricted", "--disable-slash-commands"])
            .args([
                "--permission-mode",
                "dontAsk",
                "--permission-prompts",
                "none",
            ])
            .args(["--no-session-persistence", "--no-chrome"])
            .args(["--max-budget-usd", &format!("{budget:.4}")])
            .args(["--system-prompt", system, "--json-schema", schema])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }

    /// 한 번 묻고 정한 모양의 답을 받음
    pub fn ask(
        &self,
        system: &str,
        prompt: String,
        schema: &str,
        budget: f64,
        deadline: Instant,
    ) -> Result<Reply, Failed> {
        let dir = EmptyDir::new().map_err(|e| failed(format!("빈 폴더를 만들지 못함: {e}")))?;
        let mut child = self
            .command(&dir.0, system, schema, budget)
            .spawn()
            .map_err(|e| failed(format!("AI를 띄우지 못함: {e}")))?;
        let mut stdin = child.stdin.take().expect("piped");
        thread::spawn(move || stdin.write_all(prompt.as_bytes()));
        let stdout = child.stdout.take().expect("piped");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout.take(MAX_OUTPUT)).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let reply = read_stream(&rx, deadline);
        let _ = child.kill();
        let _ = child.wait();
        reply
    }
}

fn read_stream(lines: &mpsc::Receiver<String>, deadline: Instant) -> Result<Reply, Failed> {
    let mut started = false;
    loop {
        let line = match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed("시간 상한에 닿음")),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(failed("AI가 답 없이 끝남"));
            }
        };
        let event: Value =
            serde_json::from_str(&line).map_err(|_| failed("AI의 출력이 정한 모양이 아님"))?;
        let kind = event["type"].as_str().unwrap_or_default();
        let subtype = event["subtype"].as_str().unwrap_or_default();
        if kind == "system" && subtype.starts_with("hook") {
            return Err(failed("AI에서 훅이 돌아 답을 버림"));
        }
        match kind {
            "system" if subtype == "init" => {
                check_init(&event)?;
                started = true;
            }
            "assistant" => {
                if !started {
                    return Err(failed("AI가 도구 목록을 알리지 않아 답을 버림"));
                }
                let content = event["message"]["content"].as_array();
                if content.into_iter().flatten().any(|c| {
                    c["type"] != "text"
                        && c["type"] != "thinking"
                        && c["type"] != "redacted_thinking"
                        && !(c["type"] == "tool_use" && c["name"] == ANSWER_TOOL)
                }) {
                    return Err(failed("AI가 다른 도구를 써서 답을 버림"));
                }
            }
            "result" => {
                let cost = event["total_cost_usd"].as_f64();
                let output = &event["structured_output"];
                if !started
                    || subtype != "success"
                    || event["is_error"] == true
                    || !output.is_object()
                {
                    let message = if subtype == "error_max_budget_usd" {
                        "비용 상한에 닿음"
                    } else {
                        "AI가 답을 내지 못함"
                    };
                    return Err(Failed {
                        message: message.to_owned(),
                        cost,
                    });
                }
                return Ok(Reply {
                    output: output.clone(),
                    cost: cost.unwrap_or(0.0),
                });
            }
            _ => {}
        }
    }
}

/// 켜져 있는 것이 답을 내는 도구뿐인지. 항목이 없으면 확인하지 못한 것
fn check_init(event: &Value) -> Result<(), Failed> {
    let list = |name: &str| {
        event[name]
            .as_array()
            .ok_or_else(|| failed(format!("AI가 {name} 목록을 알리지 않아 답을 버림")))
    };
    let off = list("tools")?.iter().all(|t| t == ANSWER_TOOL)
        && list("mcp_servers")?.is_empty()
        && list("slash_commands")?.is_empty()
        && list("skills")?.is_empty()
        && list("plugins")?.iter().all(|p| {
            p["source"]
                .as_str()
                .is_some_and(|s| s.ends_with("@builtin"))
        })
        && event["permissionMode"] == "dontAsk";
    if off {
        Ok(())
    } else {
        Err(failed(
            "AI의 도구, MCP, 플러그인이 다 꺼지지 않아 답을 버림",
        ))
    }
}
