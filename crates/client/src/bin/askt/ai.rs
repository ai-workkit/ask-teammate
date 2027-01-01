//! 답을 만드는 AI를 띄움. 지금은 Claude Code만 씀.
//!
//! 두 가지로 띄움. 새 대화(`ask`)는 빈 폴더에서 돌고 파일, 명령, 네트워크, MCP 도구를 받지
//! 않음. 복사한 세션(`copy`)은 그 세션의 저장소에서 돌고 읽기 도구만 받음. 옵션이 듣지 않는
//! 판일 수 있어, 시작할 때 AI가 알리는 도구 목록을 보고 다르면 답을 버림.
//!
//! Codex는 셸을 꺼도 도구가 남고 그것이 어디까지 닿는지 재지 않아 쓰지 않음

use askt_evidence::is_secret_path;
use serde_json::Value;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// AI가 낸 글의 상한
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
/// 옵션과 알리는 모양을 확인한 Claude Code의 판
const CHECKED_VERSION: &str = "2.1.358";
/// 실패한 까닭을 찾으려고 읽는 표준 오류의 상한
const MAX_ERROR: u64 = 8 * 1024;
/// 정한 모양의 답을 내는 도구. 아무것도 읽거나 바꾸지 않음
const ANSWER_TOOL: &str = "StructuredOutput";
/// 복사한 세션에 주는 도구
const READ_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];
/// 저장소에서 도는 Claude Code가 git을 부를 때, 저장소 설정으로 다른 프로그램이 뜨지 않게 함
const GIT_SETTINGS: [(&str, &str); 3] = [
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("log.showSignature", "false"),
];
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

/// 복사할 세션
pub struct Session {
    pub id: String,
    /// 세션을 시작한 작업 폴더. 링크를 푼 경로
    pub dir: PathBuf,
}

pub struct Reply {
    pub output: Value,
    /// 이번 호출에 쓴 돈. 복사한 세션이면 원래 세션의 몫을 뺀 것이고, 가를 수 없으면 없음
    pub cost: Option<f64>,
    /// AI가 알린 세션 번호. 복사한 세션이면 늘 있고 원래 번호와 다름
    pub session: Option<String>,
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

/// 지금 도는 AI의 프로세스 묶음과, 있으면 지울 빈 폴더. 신호를 받으면 이것을 치우고 끝냄
static RUNNING: Mutex<Option<(u32, Option<PathBuf>)>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<(u32, Option<PathBuf>)>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// AI와 AI가 띄운 것을 함께 끝냄. 스스로 묶음을 벗어난 것은 남음
fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-s", "KILL", "--", &format!("-{pid}")])
        .stderr(Stdio::null())
        .status();
}

/// 그 신호를 무시하도록 된 채 시작했는지. 자식은 무시를 물려받으므로 혼자 든 묶음에 신호를 보낸
/// `kill`이 살아서 끝나면 무시하는 것임
fn ignored(name: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-s", name, "0"])
        .process_group(0)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// 끝내라는 신호에 AI와 빈 폴더를 치운 뒤 그 신호의 원래 동작을 함. AI는 따로 묶여 있어
/// 터미널의 Ctrl-C가 닿지 않으므로 여기서 끝내야 함
pub fn watch_signals() -> std::io::Result<()> {
    // 처음부터 무시하도록 된 신호는 그대로 둠(`nohup`). 받기 시작한 뒤에는 알 수 없어 먼저 봄
    let watched = [
        (SIGHUP, "HUP"),
        (SIGINT, "INT"),
        (SIGQUIT, "QUIT"),
        (SIGTERM, "TERM"),
    ]
    .into_iter()
    .filter(|(_, name)| !ignored(name))
    .map(|(signal, _)| signal);
    let mut signals = Signals::new(watched)?;
    thread::spawn(move || {
        // 첫 신호에 끝냄
        if let Some(signal) = signals.forever().next() {
            // 쥔 채로 끝내 그 사이에 새 AI를 띄우지 못하게 함
            let running = running();
            if let Some((pid, dir)) = running.as_ref() {
                kill_group(*pid);
                if let Some(dir) = dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
            let _ = signal_hook::low_level::emulate_default_handler(signal);
            std::process::exit(128 + signal);
        }
    });
    Ok(())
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

/// 무엇으로 시작하는지
#[derive(Clone, Copy)]
enum Start<'a> {
    /// 이 시스템 프롬프트로 시작하는 새 대화. 도구 없이 빈 폴더에서 돎
    Fresh(&'a str),
    Copy(&'a Session),
}

impl Claude {
    fn command(&self, start: Start, dir: &Path, schema: &str, budget: f64) -> Command {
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
            // MCP, 설정, 훅, 플러그인, 명령, 기록 남기기를 모두 끔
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
            .args(["--json-schema", schema])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        match start {
            Start::Fresh(system) => cmd.args(["--tools", "", "--system-prompt", system]),
            // 복사본은 원래 세션의 시스템 프롬프트를 다시 써서 새로 주어도 듣지 않음
            Start::Copy(session) => {
                for (i, (key, value)) in GIT_SETTINGS.iter().enumerate() {
                    cmd.env(format!("GIT_CONFIG_KEY_{i}"), key)
                        .env(format!("GIT_CONFIG_VALUE_{i}"), value);
                }
                cmd.env("GIT_CONFIG_COUNT", GIT_SETTINGS.len().to_string())
                    // 상태만 보는 git이 색인을 다시 쓰지 않게 함
                    .env("GIT_OPTIONAL_LOCKS", "0")
                    .args(["--tools", &READ_TOOLS.join(",")])
                    .args(["--resume", &session.id, "--fork-session"])
            }
        };
        cmd
    }

    /// 도구 없이 한 번 묻고 정한 모양의 답을 받음
    pub fn ask(
        &self,
        system: &str,
        prompt: String,
        schema: &str,
        budget: f64,
        deadline: Instant,
    ) -> Result<Reply, Failed> {
        self.run(Start::Fresh(system), prompt, schema, budget, deadline)
    }

    /// 세션을 복사해 읽기 도구만 주고 한 번 물음. 원래 세션과 저장소에 쓰지 않음
    pub fn copy(
        &self,
        session: &Session,
        prompt: String,
        schema: &str,
        budget: f64,
        deadline: Instant,
    ) -> Result<Reply, Failed> {
        self.run(Start::Copy(session), prompt, schema, budget, deadline)
    }

    fn run(
        &self,
        start: Start,
        prompt: String,
        schema: &str,
        budget: f64,
        deadline: Instant,
    ) -> Result<Reply, Failed> {
        // 만들고 띄워 적을 때까지 쥐어 신호가 그 사이를 지나지 않게 함
        let mut current = running();
        let (dir, empty) = match start {
            Start::Fresh(_) => {
                let empty =
                    EmptyDir::new().map_err(|e| failed(format!("빈 폴더를 만들지 못함: {e}")))?;
                (empty.0.clone(), Some(empty))
            }
            Start::Copy(session) => (session.dir.clone(), None),
        };
        let mut child = self
            .command(start, &dir, schema, budget)
            .spawn()
            .map_err(|e| failed(format!("AI를 띄우지 못함: {e}")))?;
        // 지울 폴더로는 여기서 만든 것만 적음. 복사본은 저장소에서 돎
        *current = Some((child.id(), empty.as_ref().map(|d| d.0.clone())));
        drop(current);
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

        let stderr = child.stderr.take().expect("piped");
        let (error_tx, error_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut stderr = stderr;
            let mut head = Vec::new();
            let _ = (&mut stderr).take(MAX_ERROR).read_to_end(&mut head);
            let _ = error_tx.send(head);
            // 나머지는 버림. 읽지 않으면 AI가 멈춤
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        });

        let reply = read_stream(&rx, start, deadline);
        // 거두는 것부터 폴더를 지우는 것까지 쥐어 그 사이에 온 신호가 거둔 번호를 다시 죽이거나
        // 폴더를 남긴 채 끝내지 않게 함
        let mut current = running();
        // 거두기 전에 끝내야 묶음의 번호가 다른 것에 쓰이지 않음
        kill_group(child.id());
        let _ = child.kill();
        let _ = child.wait();
        drop(empty);
        *current = None;
        drop(current);
        reply.map_err(|mut failure| {
            let error = error_rx
                .recv_timeout(Duration::from_millis(500))
                .unwrap_or_default();
            if String::from_utf8_lossy(&error).contains("unknown option") {
                failure.message = format!(
                    "Claude Code가 옛 판임. `claude update` 뒤 다시 부름(확인한 판 {CHECKED_VERSION})"
                );
            }
            failure
        })
    }
}

fn read_stream(
    lines: &mpsc::Receiver<String>,
    start: Start,
    deadline: Instant,
) -> Result<Reply, Failed> {
    let mut started = false;
    let mut session = None;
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
                check_init(&event, start)?;
                session = event["session_id"].as_str().map(str::to_owned);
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
                        && !(c["type"] == "tool_use" && is_allowed(c, start))
                }) {
                    return Err(failed(match start {
                        Start::Fresh(_) => "AI가 다른 도구를 써서 답을 버림",
                        Start::Copy(_) => {
                            "AI가 다른 도구를 쓰거나 저장소 밖이나 키 파일을 읽으려 해서 답을 버림"
                        }
                    }));
                }
            }
            "result" => {
                let total = event["total_cost_usd"].as_f64();
                let cost = match start {
                    Start::Fresh(_) => total,
                    Start::Copy(_) => own_cost(&event, total),
                };
                let text = event["result"].as_str().unwrap_or_default();
                if event["is_error"] == true && text.contains("/login") {
                    return Err(Failed {
                        message: "Claude Code에 로그인하지 않음. `claude`를 띄워 `/login`"
                            .to_owned(),
                        cost,
                    });
                }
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
                    cost,
                    session,
                });
            }
            _ => {}
        }
    }
}

/// 복사본이 이번에 쓴 돈. `total_cost_usd`에는 원래 세션의 몫이 더해져 있어 쓰지 못함. 이
/// 프로세스가 부른 것만 모델마다 적은 항목을 더하고, 없거나 합친 값보다 크면 모르는 것으로 둠
fn own_cost(event: &Value, total: Option<f64>) -> Option<f64> {
    let models = event["model_usage_since_last_result"].as_object()?;
    let own = models.values().try_fold(0.0, |sum, model| {
        let cost = model["costUSD"].as_f64().filter(|c| *c >= 0.0)?;
        Some(sum + cost)
    })?;
    (own <= total? + 1e-6).then_some(own)
}

/// AI가 써도 되는 도구를 저장소 안에 쓰는지. CLI가 막는 것이지만 시도만 해도 답을 믿지 않음
fn is_allowed(call: &Value, start: Start) -> bool {
    if call["name"] == ANSWER_TOOL {
        return true;
    }
    let Start::Copy(session) = start else {
        return false;
    };
    let input = &call["input"];
    // 적지 않으면 작업 폴더
    let inside = |name: &str| {
        input
            .get(name)
            .is_none_or(|v| v.as_str().is_some_and(|p| is_inside(p, &session.dir)))
    };
    match call["name"].as_str() {
        Some("Read") => input.get("file_path").is_some() && inside("file_path"),
        Some("Grep") => inside("path"),
        Some("Glob") => inside("path") && inside("pattern"),
        _ => false,
    }
}

/// 적힌 경로가 `dir` 안이고 키 파일이 아닌지. 없는 파일은 적힌 글로 봄
fn is_inside(path: &str, dir: &Path) -> bool {
    let whole = dir.join(path);
    let whole = whole.canonicalize().unwrap_or(whole);
    let climbs = whole.components().any(|c| c == Component::ParentDir);
    !path.starts_with('~')
        && !climbs
        && whole
            .strip_prefix(dir)
            .is_ok_and(|inside| !is_secret_path(&inside.to_string_lossy()))
}

/// 켜져 있는 것이 주기로 한 도구뿐인지. 항목이 없으면 확인하지 못한 것
fn check_init(event: &Value, start: Start) -> Result<(), Failed> {
    let list = |name: &str| {
        event[name]
            .as_array()
            .ok_or_else(|| failed(format!("AI가 {name} 목록을 알리지 않아 답을 버림")))
    };
    let tools = list("tools")?;
    let off = tools.iter().all(|t| {
        t == ANSWER_TOOL || matches!(start, Start::Copy(_)) && READ_TOOLS.iter().any(|r| t == r)
    }) && list("mcp_servers")?.is_empty()
        && list("slash_commands")?.is_empty()
        && list("skills")?.is_empty()
        && list("plugins")?.iter().all(|p| {
            p["source"]
                .as_str()
                .is_some_and(|s| s.ends_with("@builtin"))
        })
        && event["permissionMode"] == "dontAsk";
    if !off {
        return Err(failed(format!(
            "AI의 도구, MCP, 플러그인이 다 꺼지지 않아 답을 버림(확인한 Claude Code 판 {CHECKED_VERSION})"
        )));
    }
    let Start::Copy(session) = start else {
        return Ok(());
    };
    let copied = event["session_id"].as_str().is_some_and(|id| {
        // 이 이름으로 파일을 찾으므로 번호 모양만 받음
        is_session_id(id) && id != session.id
    });
    let there = event["cwd"]
        .as_str()
        .and_then(|cwd| Path::new(cwd).canonicalize().ok())
        .is_some_and(|cwd| cwd == session.dir);
    let reads = READ_TOOLS.iter().all(|r| tools.iter().any(|t| t == r));
    if copied && there && reads {
        Ok(())
    } else {
        Err(failed(format!(
            "세션이 저장소에서 읽기 도구를 가지고 복사됐는지 확인하지 못해 답을 버림(확인한 Claude Code 판 {CHECKED_VERSION})"
        )))
    }
}

/// 세션 번호로 받는 모양. 옵션이나 경로로 읽히지 않음
pub fn is_session_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
