//! AI가 남긴 질문은 사람이 터미널에서 확인해야 나가고, 답이 오면 물은 세션이 깨는지 시험함

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{
    Hook, INVALID, OK, Ran, Relay, Running, UNDECIDED, at_terminal, daemon, until, without_terminal,
};

#[path = "support/ai.rs"]
mod made_up;
#[path = "support/relay.rs"]
mod support;

const QUESTION: &str = "재시도를 왜 3번으로 뒀어?";
const ANSWER: &str = "결제사가 1분에 3번까지만 받아서야.";

/// AI와 일하는 민지와 답하는 준호
struct Two {
    relay: Relay,
}

impl Two {
    fn new() -> Self {
        let two = Self {
            relay: Relay::start(),
        };
        two.relay.person("민지");
        two.relay.person("준호");
        let repo = two.relay.dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        made_up::git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("a"), "1\n").unwrap();
        made_up::git(&repo, &["add", "-A"]);
        made_up::git(&repo, &["commit", "-q", "-m", "처음"]);
        made_up::git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let head = "refs/remotes/origin/HEAD";
        made_up::git(&repo, &["symbolic-ref", head, "refs/remotes/origin/main"]);
        // 이름을 알아야 물을 수 있음
        two.asker(&["people"]).is(OK);
        two
    }

    fn command(&self, args: &[&str]) -> Command {
        self.relay.at("민지").command(args)
    }

    fn asker(&self, args: &[&str]) -> Ran {
        self.relay.at("민지").askt(args)
    }

    fn owner(&self, args: &[&str]) -> Ran {
        self.relay.at("준호").askt(args)
    }

    /// 민지의 AI가 붙인 MCP 서버에 하는 말 하나
    fn mcp(&self, options: &[&str], method: &str, params: Value) -> Value {
        let mut args = vec!["mcp", "--repo", "repo"];
        args.extend(options);
        let mut child = self
            .command(&args)
            // Claude Code가 띄운 MCP 서버의 환경
            .env("CLAUDECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(child.stdin.take().unwrap(), "{message}").unwrap();
        serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap()
    }

    fn propose(&self, to: &str, question: &str) -> (String, bool) {
        let call = json!({"name": "ask_person", "arguments": {"to": to, "question": question}});
        let result = &self.mcp(&["--ask-person"], "tools/call", call)["result"];
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (text, result["isError"].as_bool().unwrap())
    }

    /// 남긴 질문의 번호
    fn proposed(&self) -> String {
        let (text, failed) = self.propose("준호", QUESTION);
        assert!(!failed, "{text}");
        let result: Value = serde_json::from_str(&text).unwrap();
        result["id"].as_str().unwrap().to_owned()
    }

    fn state(&self) -> Value {
        let text = fs::read(self.relay.dir.path().join("민지/state.json")).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    fn set_state(&self, state: &Value) {
        let file = self.relay.dir.path().join("민지/state.json");
        fs::write(file, state.to_string()).unwrap();
    }

    /// 도구의 결과에 `text`가 있는 훅
    fn hook(&self, text: &str) -> Hook {
        self.hook_given(
            &json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_response": {"stdout": text, "stderr": ""}}),
        )
    }

    fn hook_given(&self, input: &Value) -> Hook {
        support::hook(&self.command(&["hook"]), input)
    }

    fn asktd(&self) -> Running {
        let claude = self.relay.dir.path().join("claude");
        Running::start(daemon(&self.command(&[]), &claude))
    }
}

// --- ask_person

#[test]
fn ask_person_is_off_unless_it_is_turned_on() {
    let two = Two::new();
    let names = |options: &[&str]| {
        let tools = two.mcp(options, "tools/list", json!({}))["result"]["tools"].clone();
        let names = tools.as_array().unwrap().iter();
        names
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&[]), ["find_evidence", "verify_claims"]);
    let call = json!({"name": "ask_person", "arguments": {"to": "준호", "question": QUESTION}});
    let refused = two.mcp(&[], "tools/call", call);
    assert_eq!(refused["error"]["code"], -32602, "{refused}");
    assert!(!two.asker(&["inbox"]).out.contains(QUESTION));
    assert_eq!(
        names(&["--ask-person"]),
        ["find_evidence", "verify_claims", "ask_person"]
    );
}

#[test]
fn a_question_an_ai_wrote_leaves_only_after_a_person_agrees() {
    let two = Two::new();
    let (text, failed) = two.propose("준호", QUESTION);
    assert!(!failed && text.contains("보내지 않음"), "{text}");
    let id: Value = serde_json::from_str(&text).unwrap();
    let id = id["id"].as_str().unwrap();
    // 다른 명령이 남은 글을 보낼 때도 함께 나가지 않음
    let inbox = two.asker(&["inbox"]).is(OK).out;
    assert!(inbox.contains(QUESTION), "{inbox}");
    assert!(inbox.contains(&format!("askt confirm {id}")), "{inbox}");
    two.asker(&["people"]).is(OK);

    let args = ["confirm", id];
    let no = at_terminal(&two.command(&args), "n").is(UNDECIDED);
    assert!(no.out.contains(QUESTION) && no.out.contains("준호"));
    let refused = without_terminal(&two.command(&args), "y\ny\n").is(UNDECIDED);
    assert!(refused.err.contains("터미널"), "{}", refused.err);
    let mut by_ai = two.command(&args);
    by_ai.env("CLAUDE_CODE_CHILD_SESSION", "1");
    at_terminal(&by_ai, "y").is(UNDECIDED);
    assert_eq!(two.relay.letters(), 0);

    at_terminal(&two.command(&args), "y").is(OK);
    assert_eq!(two.relay.letters(), 1);
    let got = two.owner(&["inbox"]).out;
    assert!(got.contains(QUESTION), "{got}");
    assert!(got.contains("민지의 AI가 쓴 질문"), "{got}");
    at_terminal(&two.command(&args), "y").is(INVALID);
    assert_eq!(two.relay.letters(), 1);

    two.owner(&["answer", id, ANSWER]).is(OK);
    assert!(two.asker(&["inbox"]).out.contains(ANSWER));
}

#[test]
fn a_proposed_question_is_checked_like_one_a_person_types() {
    let two = Two::new();
    for (to, question, why) in [
        ("준후", QUESTION, "준호"),
        ("민지", QUESTION, "나에게는"),
        ("준호", " ", "질문이 필요함"),
        ("준호", &"가".repeat(1000), "2000바이트"),
    ] {
        let (text, failed) = two.propose(to, question);
        assert!(failed && text.contains(why), "{text}");
    }
    let key = format!("AKIA{}", "ABCDEFGH23456789");
    let (text, failed) = two.propose("준호", &format!("{key} 이 열쇠 맞아?"));
    assert!(!failed && !text.contains(&key), "{text}");
    assert!(!two.state().to_string().contains(&key));
}

#[test]
fn proposed_questions_are_few_short_lived_and_can_be_dropped() {
    let two = Two::new();
    let first = two.proposed();
    let mut state = two.state();
    let one = state["proposed"][0].clone();
    for _ in 1..20 {
        state["proposed"].as_array_mut().unwrap().push(one.clone());
    }
    two.set_state(&state);
    let (text, failed) = two.propose("준호", QUESTION);
    assert!(failed && text.contains("20"), "{text}");

    two.asker(&["cancel", &first]).is(OK);
    assert_eq!(two.state()["proposed"], json!([]));
    assert_eq!(two.relay.letters(), 0);

    let second = two.proposed();
    let mut state = two.state();
    let at = state["proposed"][0]["at"].as_u64().unwrap();
    state["proposed"][0]["at"] = (at - 8 * 24 * 60 * 60).into();
    two.set_state(&state);
    assert!(!two.asker(&["inbox"]).out.contains(QUESTION));
    at_terminal(&two.command(&["confirm", &second]), "y").is(INVALID);
    assert_eq!(two.relay.letters(), 0);
}

// --- 물은 세션에 알리기

#[test]
fn the_session_that_asked_wakes_when_the_answer_comes() {
    let two = Two::new();
    let _asktd = two.asktd();
    let id = two.proposed();
    let (text, _) = two.propose("준호", "다른 질문");
    // 사람이 확인하기 전부터 기다림
    let mut hook = two.hook_given(&json!({"tool_name": "mcp__shop__ask_person",
        "tool_response": [{"type": "text", "text": json!({"id": id}).to_string()}]}));
    at_terminal(&two.command(&["confirm", &id]), "y").is(OK);
    let mut other = two.hook(&text);
    std::thread::sleep(Duration::from_secs(3));
    assert!(hook.is_waiting() && other.is_waiting());

    two.owner(&["inbox"]).is(OK);
    two.owner(&["answer", &id, ANSWER]).is(OK);
    let woken = hook.finish().is(UNDECIDED);
    assert!(woken.err.contains(&id), "{}", woken.err);
    assert!(woken.err.contains("askt inbox"), "{}", woken.err);
    assert!(!woken.err.contains(ANSWER), "{}", woken.err);
    assert_eq!(woken.out, "");
    // 한 번만 깨우고, 답은 읽을 때까지 남음
    two.hook(&id).finish().is(OK);
    assert!(two.asker(&["inbox"]).out.contains(ANSWER));

    // 거두면 기다림도 끝남
    let dropped = two.state()["proposed"][0]["id"].clone();
    two.asker(&["cancel", dropped.as_str().unwrap()]).is(OK);
    other.finish().is(OK);
}

/// 답이 아직 없으면 `askt ask`는 2로 끝나 Claude Code가 실패로 알림
#[test]
fn a_question_sent_from_the_shell_is_found_in_the_failed_result() {
    let two = Two::new();
    let asked = two.relay.at("민지").ask("준호", QUESTION).is(UNDECIDED);
    let id = asked.question();
    let failed = json!({"hook_event_name": "PostToolUseFailure", "tool_name": "Bash",
        "error": format!("Exit code 2\n{}", asked.out)});
    let hook = two.hook_given(&failed);
    two.owner(&["inbox"]).is(OK);
    two.owner(&["answer", &id, ANSWER]).is(OK);
    let _asktd = two.asktd();
    assert!(hook.finish().is(UNDECIDED).err.contains(&id));
}

#[test]
fn a_hook_with_nothing_to_wait_for_ends_without_waking() {
    let two = Two::new();
    let received = two.relay.at("준호").ask("민지", QUESTION).question();
    let read = two.relay.at("민지").ask("준호", QUESTION).question();
    two.owner(&["inbox"]).is(OK);
    two.owner(&["answer", &read, ANSWER]).is(OK);
    two.asker(&["inbox"]).is(OK);
    let closed = two.relay.at("민지").ask("준호", QUESTION).question();
    two.asker(&["cancel", &closed]).is(OK);
    let start = Instant::now();
    for text in ["번호 없음", "q-0123456789", &received, &read, &closed] {
        two.hook(text).finish().is(OK);
    }
    two.hook_given(&json!("JSON이지만 결과가 아님"))
        .finish()
        .is(OK);
    // 팀에 들어가지 않았거나 설정이 깨져도 세션을 깨우는 2로 끝나지 않음
    let lost = two.relay.at("없음");
    let input = json!({"tool_response": read});
    let failed = support::hook(&lost.command(&["hook"]), &input).finish();
    assert!(!matches!(failed.code, OK | UNDECIDED), "{}", failed.code);
    assert!(start.elapsed() < Duration::from_secs(60));
}

#[test]
fn a_hook_ends_with_the_session_that_started_it() {
    let two = Two::new();
    let id = two.relay.at("민지").ask("준호", QUESTION).question();
    let dir = two.relay.dir.path();
    fs::write(dir.join("input"), json!({"tool_response": id}).to_string()).unwrap();
    let like = two.command(&["hook"]);
    let script =
        "\"$0\" hook < input 2> /dev/null & echo $! > pid; sleep 3; kill -0 $! && : > alive";
    let session = Command::new("sh")
        .current_dir(dir)
        .env_clear()
        .envs(like.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args(["-c", script])
        .arg(like.get_program())
        .status()
        .unwrap();
    assert!(session.success() && dir.join("alive").exists());
    let pid = fs::read_to_string(dir.join("pid")).unwrap();
    let runs = || {
        let mut kill = Command::new("kill");
        let done = kill.args(["-0", pid.trim()]).stderr(Stdio::null()).status();
        done.unwrap().success()
    };
    until(|| !runs(), || pid.clone());
}
