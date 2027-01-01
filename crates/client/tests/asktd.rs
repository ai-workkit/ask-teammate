//! 사람 둘, 진짜 `askt-server`와 `asktd` 프로세스, 지어낸 AI로 받은 질문의 초안을 시험함.
//! 터미널이 필요한 확인은 새로 만든 터미널에서 함

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{INVALID, OK, Ran, Relay, UNDECIDED};

#[path = "support/ai.rs"]
mod made_up;
#[path = "support/relay.rs"]
mod support;

const QUESTION: &str = "MAX_RETRY 값은 몇이야?";
const SESSION: &str = "11111111-aaaa-4bbb-8ccc-000000000001";
const TERMINAL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/terminal.py");

/// 묻는 민지와 답하는 준호. 민지의 저장소는 준호의 것을 clone한 것
struct Two {
    relay: Relay,
}

/// 떠 있는 `asktd`와 그 기록
struct Running {
    child: Child,
    log: Arc<Mutex<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    fn until_logged(&self, text: &str) {
        until(|| self.log().contains(text), || self.log());
    }
}

#[track_caller]
fn until(done: impl Fn() -> bool, state: impl Fn() -> String) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(180), "{}", state());
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Two {
    /// 준호가 `ask`로 켠 저장소
    fn new() -> Self {
        let two = Self::off();
        two.owner(&["draft", "--repo", "repo", "--mode", "ask"])
            .is(OK);
        two
    }

    fn off() -> Self {
        let two = Self {
            relay: Relay::start(),
        };
        two.relay.person("민지");
        two.relay.person("준호");
        fs::create_dir(two.path("log")).unwrap();
        two.repository("repo", "재시도 추가");
        two.clone_of("repo", "asker");
        let work = two.work("repo");
        made_up::record(
            &two.path("user"),
            SESSION,
            &work,
            &made_up::talk(SESSION, &work, 1000),
        );
        two
    }

    fn path(&self, name: &str) -> PathBuf {
        self.relay.dir.path().join(name)
    }

    fn work(&self, name: &str) -> String {
        let real = self.path(name).canonicalize().unwrap();
        real.to_str().unwrap().to_owned()
    }

    fn repository(&self, name: &str, message: &str) {
        let dir = self.path(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        made_up::git(&dir, &["init", "-q", "-b", "main"]);
        let head = "refs/remotes/origin/HEAD";
        made_up::git(&dir, &["symbolic-ref", head, "refs/remotes/origin/main"]);
        fs::write(dir.join("src/retry.ts"), "export const MAX_RETRY = 3;\n").unwrap();
        made_up::git(&dir, &["add", "-A"]);
        made_up::git(&dir, &["commit", "-q", "-m", message]);
        made_up::git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    fn clone_of(&self, from: &str, to: &str) {
        made_up::git(self.relay.dir.path(), &["clone", "-q", from, to]);
    }

    /// 부를 때마다 차례로 `outputs`를 답하는 AI
    fn ai(&self, outputs: &[Value]) {
        for (n, output) in (1..).zip(outputs) {
            let init = made_up::init(&self.work("repo"));
            let result = made_up::result(output.clone());
            fs::write(
                self.path(&format!("log/reply-{n}")),
                format!("{init}\n{result}\n"),
            )
            .unwrap();
        }
        self.ai_script("cat \"$log/reply-$n\"");
    }

    fn ai_script(&self, body: &str) {
        let script = format!(
            "#!/bin/sh\nlog='{}'\nn=1\nwhile ! mkdir \"$log/call-$n\" 2>/dev/null; do n=$((n+1)); done\n\
             cat > \"$log/prompt-$n\"\n{body}\n",
            self.path("log").display()
        );
        made_up::script(&self.path("claude"), &script);
    }

    fn calls(&self) -> usize {
        (1..)
            .take_while(|n| self.path(&format!("log/call-{n}")).exists())
            .count()
    }

    /// 준호의 명령. 홈 폴더에 세션 기록과 켠 저장소의 설정이 있음
    fn owner_command(&self, args: &[&str]) -> Command {
        let mut command = self.relay.at("준호").command(args);
        command.env("HOME", self.path("user"));
        command
    }

    fn owner(&self, args: &[&str]) -> Ran {
        Ran::of(self.owner_command(args).output().unwrap())
    }

    /// 새 터미널에서 준호가 `answers`를 한 글자씩 침
    fn owner_at_terminal(&self, answers: &str, args: &[&str]) -> Ran {
        at_terminal(&self.owner_command(args), answers)
    }

    fn asker(&self, args: &[&str]) -> Ran {
        self.relay.at("민지").askt(args)
    }

    fn ask_from(&self, repo: &str, question: &str) -> String {
        let args = ["ask", "준호", "--direct", "--wait", "0", "--repo", repo];
        self.asker(&[&args[..], &[question]].concat())
            .is(UNDECIDED)
            .question()
    }

    fn ask(&self, question: &str) -> String {
        self.ask_from("asker", question)
    }

    fn daemon(&self) -> Command {
        let mut command = self.owner_command(&[]);
        let mut asktd = Command::new(env!("CARGO_BIN_EXE_asktd"));
        asktd
            .current_dir(self.relay.dir.path())
            .env_clear()
            .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
            .arg("--claude")
            .arg(self.path("claude"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command = asktd;
        command
    }

    fn asktd(&self) -> Running {
        let mut child = self.daemon().spawn().unwrap();
        let log = Arc::new(Mutex::new(String::new()));
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let kept = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let mut log = kept.lock().unwrap();
                log.push_str(&line);
                log.push('\n');
            }
        });
        Running { child, log }
    }

    fn inbox(&self) -> String {
        self.owner(&["inbox"]).is(OK).out
    }

    #[track_caller]
    fn inbox_until(&self, text: &str) -> String {
        until(|| self.inbox().contains(text), || self.inbox());
        self.inbox()
    }

    fn state(&self, who: &str) -> Value {
        let text = fs::read(self.path(who).join("state.json")).unwrap();
        serde_json::from_slice(&text).unwrap()
    }
}

/// `command`를 새 터미널에서 띄움. 화면에 나온 것이 `out`
fn at_terminal(command: &Command, answers: &str) -> Ran {
    let mut python = Command::new("python3");
    python
        .current_dir(command.get_current_dir().unwrap())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args([TERMINAL, answers])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::null());
    Ran::of(python.output().unwrap())
}

/// 터미널이 없는 곳에서 띄우고 표준 입력으로 `input`을 줌
fn without_terminal(command: &Command, input: &str) -> Ran {
    let mut child = Command::new("python3")
        .current_dir(command.get_current_dir().unwrap())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args([
            "-c",
            "import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])",
        ])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    Ran::of(child.wait_with_output().unwrap())
}

/// 근거가 있는 문장과 대화에만 있는 문장
fn half_known() -> Value {
    let mut output = made_up::right();
    output["claims"]
        .as_array_mut()
        .unwrap()
        .push(json!({"text": "간격은 아직 이야기만 했어요.", "evidence": []}));
    output
}

// --- 초안

#[test]
fn a_question_is_drafted_and_leaves_only_after_its_owner_says_so() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let asktd = two.asktd();
    let id = two.ask(QUESTION);
    let inbox = two.inbox_until("AI 초안");
    assert!(inbox.contains("보내지 않음"), "{inbox}");
    assert!(inbox.contains("MAX_RETRY 값은 3이에요."), "{inbox}");
    assert!(inbox.contains("src/retry.ts:1-1"), "{inbox}");
    assert!(
        inbox.contains(&format!("askt answer {id} --draft")),
        "{inbox}"
    );
    assert_eq!(two.relay.letters(), 1);

    // 아니라고 하면 나가지 않고 초안은 남음
    let args = ["answer", &id, "--draft"];
    let no = two.owner_at_terminal("n", &args).is(UNDECIDED);
    assert!(no.out.contains("MAX_RETRY 값은 3이에요."), "{}", no.out);
    assert!(no.out.contains(QUESTION), "{}", no.out);
    assert_eq!(two.relay.letters(), 1);
    assert!(two.inbox().contains("AI 초안"));

    let yes = two.owner_at_terminal("y", &args).is(OK);
    assert!(yes.out.contains("민지에게 보냄"), "{}", yes.out);
    assert_eq!(two.relay.letters(), 2);
    assert_eq!(
        two.relay
            .count("SELECT count(*) FROM letter WHERE json_extract(json_extract(CAST(envelope AS TEXT), '$.head'), '$.by') = 'ai'"),
        1
    );
    assert!(!two.inbox().contains(QUESTION));

    let got = two.asker(&["inbox"]).is(OK).out;
    assert!(got.contains("준호의 AI가 쓴 답"), "{got}");
    assert!(got.contains("| MAX_RETRY 값은 3이에요."), "{got}");
    assert!(got.contains("src/retry.ts:1-1"), "{got}");
    assert!(got.contains("맞다고 확인한 것은 아님"), "{got}");
    assert_eq!(two.calls(), 1);
    // 같은 답을 두 번 보내지 않음
    two.owner_at_terminal("y", &args).is(INVALID);
    assert_eq!(two.relay.letters(), 2);
    drop(asktd);
}

#[test]
fn a_draft_cannot_be_sent_without_a_person_at_a_terminal() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let _asktd = two.asktd();
    let id = two.ask(QUESTION);
    two.inbox_until("AI 초안");
    for way in ["--draft", "--edit"] {
        let args = ["answer", &id, way];
        let refused = without_terminal(&two.owner_command(&args), "y\ny\ny\n").is(UNDECIDED);
        assert!(refused.err.contains("터미널"), "{}", refused.err);
        // 일하는 AI가 띄운 것이면 터미널이 있어도 받지 않음
        let mut by_ai = two.owner_command(&args);
        by_ai.env("CLAUDE_CODE_CHILD_SESSION", "1");
        let refused = at_terminal(&by_ai, "yyy").is(UNDECIDED);
        assert!(refused.out.contains("AI"), "{}", refused.out);
    }
    assert_eq!(two.relay.letters(), 1);
}

#[test]
fn a_draft_with_a_mark_is_confirmed_once_more() {
    let two = Two::new();
    two.ai(&[half_known(), made_up::right()]);
    let _asktd = two.asktd();
    for (question, mark) in [
        (QUESTION, "세션의 대화에만 있"),
        ("MAX_RETRY를 5로 올려도 돼?", "사람이 정할 질문"),
    ] {
        let id = two.ask(question);
        let inbox = two.inbox_until("AI 초안");
        assert!(inbox.contains(mark), "{inbox}");
        let letters = two.relay.letters();
        let args = ["answer", &id, "--draft"];
        let once = two.owner_at_terminal("yn", &args).is(UNDECIDED);
        assert_eq!(once.out.matches("[y/N]").count(), 2, "{}", once.out);
        assert!(once.out.contains(mark), "{}", once.out);
        assert_eq!(two.relay.letters(), letters);
        two.owner_at_terminal("yy", &args).is(OK);
        assert_eq!(two.relay.letters(), letters + 1);
    }
    let got = two.asker(&["inbox"]).out;
    assert!(got.contains("확인 못 함: 쓴 쪽의 대화에만 있음"), "{got}");
    // 쓴 사람의 대화 기록은 나가지 않음
    assert!(!got.contains("BACKOFF"), "{got}");
}

#[test]
fn an_edited_draft_is_the_owners_own_answer() {
    let two = Two::new();
    two.ai(&[made_up::right(), made_up::right()]);
    let _asktd = two.asktd();
    let edit = |id: &str, editor: &str, answers: &str| {
        let mut command = two.owner_command(&["answer", id, "--edit"]);
        // 인자가 있는 편집기도 셸 없이 띄움
        command.env("EDITOR", format!("sh {}", two.path(editor).display()));
        at_terminal(&command, answers)
    };
    fs::write(
        two.path("change"),
        "printf '3번이야. 내가 확인했어.\\n' > \"$1\"",
    )
    .unwrap();
    fs::write(two.path("same"), ":").unwrap();
    fs::write(two.path("empty"), ": > \"$1\"").unwrap();

    let id = two.ask(QUESTION);
    two.inbox_until("AI 초안");
    assert_ne!(edit(&id, "empty", "yy").code, OK);
    assert_eq!(two.relay.letters(), 1);
    let sent = edit(&id, "change", "y").is(OK);
    assert!(sent.out.contains("내가 확인했어"), "{}", sent.out);
    let got = two.asker(&["inbox"]).out;
    assert!(got.contains("준호의 답"), "{got}");
    assert!(got.contains("| 3번이야. 내가 확인했어."), "{got}");
    assert!(!got.contains("MAX_RETRY 값은 3이에요."), "{got}");

    let id = two.ask(QUESTION);
    two.inbox_until("AI 초안");
    edit(&id, "same", "y").is(OK);
    let got = two.asker(&["inbox"]).out;
    assert!(got.contains("준호의 AI가 쓴 답"), "{got}");
    // 고치던 파일을 남기지 않음
    let left = fs::read_dir(two.path("준호")).unwrap().count();
    assert_eq!(
        left, 5,
        "device.key, team.json, state.json, lock, asktd.lock"
    );
}

#[test]
fn an_answer_written_by_hand_still_works() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let _asktd = two.asktd();
    let id = two.ask(QUESTION);
    two.inbox_until("AI 초안");
    two.owner(&["answer", &id, "세 번이야"]).is(OK);
    let got = two.asker(&["inbox"]).out;
    assert!(got.contains("준호의 답"), "{got}");
    assert!(got.contains("| 세 번이야"), "{got}");
}

// --- 어느 저장소의 질문인지

#[test]
fn nothing_is_drafted_until_the_owner_turns_that_repository_on() {
    let two = Two::off();
    two.ai(&[made_up::right()]);
    two.repository("other", "다른 저장소");
    two.owner(&["draft", "--repo", "other", "--mode", "ask"])
        .is(OK);
    let _asktd = two.asktd();
    two.ask(QUESTION);
    let inbox = two.inbox_until("초안 없음");
    assert!(inbox.contains("--mode ask"), "{inbox}");
    assert_eq!(two.calls(), 0);

    // 켜면 기다리던 질문의 초안을 씀
    two.owner(&["draft", "--repo", "repo", "--mode", "ask"])
        .is(OK);
    two.inbox_until("AI 초안");
    assert_eq!(two.calls(), 1);
}

#[test]
fn a_question_that_fits_no_or_many_repositories_is_not_drafted() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let _asktd = two.asktd();
    // 저장소를 적지 않음
    let args = ["ask", "준호", "--direct", "--wait", "0", QUESTION];
    let id = two.asker(&args).is(UNDECIDED).question();
    let inbox = two.inbox_until("초안 없음");
    assert!(inbox.contains("적혀 있지 않"), "{inbox}");
    two.owner(&["answer", &id, "응"]).is(OK);

    // 같은 저장소를 둘 받아 둘 다 켬
    two.clone_of("repo", "twin");
    two.owner(&["draft", "--repo", "twin", "--mode", "ask"])
        .is(OK);
    two.ask(QUESTION);
    let inbox = two.inbox_until("초안 없음");
    assert!(inbox.contains("여러 개"), "{inbox}");
    assert_eq!(two.calls(), 0);

    two.owner(&["draft", "--repo", "twin", "--mode", "off"])
        .is(OK);
    two.inbox_until("AI 초안");
}

#[test]
fn a_question_carries_only_the_first_commit_of_its_repository() {
    let two = Two::new();
    let first = made_up::git(&two.path("repo"), &["rev-parse", "HEAD"]);
    two.ask(QUESTION);
    two.inbox();
    let state = two.state("준호");
    assert_eq!(state["questions"][0]["repo"], first.as_str());
    assert!(!state.to_string().contains("asker"), "{state}");

    // 앞부분만 받은 저장소에서는 첫 커밋을 모름
    let from = format!("file://{}", two.path("repo").display());
    made_up::git(
        two.relay.dir.path(),
        &["clone", "-q", "--depth", "1", &from, "shallow"],
    );
    fs::write(two.path("repo/more"), "1").unwrap();
    made_up::git(&two.path("repo"), &["add", "-A"]);
    made_up::git(&two.path("repo"), &["commit", "-q", "-m", "더함"]);
    made_up::git(
        two.relay.dir.path(),
        &["clone", "-q", "--depth", "1", &from, "shallower"],
    );
    two.ask_from("shallower", QUESTION);
    two.ask_from("log", QUESTION);
    two.inbox();
    let state = two.state("준호");
    assert!(state["questions"][1]["repo"].is_null(), "{state}");
    assert!(state["questions"][2]["repo"].is_null(), "{state}");
}

// --- 도는 동안

#[test]
fn a_question_cancelled_while_its_draft_is_written_gets_none() {
    let two = Two::new();
    let reply = format!(
        "{}\n{}\n",
        made_up::init(&two.work("repo")),
        made_up::result(made_up::right())
    );
    fs::write(two.path("log/reply-1"), reply).unwrap();
    two.ai_script(
        "i=0; while [ ! -e \"$log/go\" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done\n\
         cat \"$log/reply-1\"",
    );
    let asktd = two.asktd();
    let id = two.ask(QUESTION);
    until(|| two.calls() == 1, || asktd.log());
    two.asker(&["cancel", &id]).is(OK);
    // AI가 도는 동안에도 다른 명령을 쓸 수 있음
    two.inbox();
    fs::write(two.path("log/go"), "").unwrap();
    asktd.until_logged("초안을 버림");
    let state = two.state("준호");
    assert!(state["questions"][0]["draft"].is_null(), "{state}");
}

#[test]
fn the_log_has_numbers_and_no_text() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let asktd = two.asktd();
    let id = two.ask(QUESTION);
    asktd.until_logged(&id);
    two.inbox_until("AI 초안");
    two.asker(&[
        "ask",
        "준호",
        "--direct",
        "--wait",
        "0",
        "비밀 계획이 뭐야?",
    ]);
    two.inbox_until("초안 없음");
    asktd.until_logged("만들지 않음");
    let log = asktd.log();
    for text in ["MAX_RETRY", "3이에요", "비밀 계획", "retry.ts", "BACKOFF"] {
        assert!(!log.contains(text), "{text}\n{log}");
    }
}

#[test]
fn only_one_asktd_runs_for_one_person() {
    let two = Two::new();
    let asktd = two.asktd();
    asktd.until_logged("떠 있음");
    let second = Ran::of(two.daemon().output().unwrap()).is(INVALID);
    assert!(second.err.contains("이미"), "{}", second.err);
    drop(asktd);
    let again = two.asktd();
    again.until_logged("떠 있음");
}

#[test]
fn asktd_needs_a_team() {
    let two = Two::new();
    let mut lost = two.daemon();
    lost.env("ASKT_HOME", two.path("nobody"));
    let out = Ran::of(lost.output().unwrap()).is(INVALID);
    assert!(out.err.contains("askt join"), "{}", out.err);
}

#[test]
fn a_lost_server_is_said_once_and_work_goes_on_when_it_returns() {
    let mut two = Two::new();
    two.ai(&[made_up::right()]);
    let asktd = two.asktd();
    asktd.until_logged("떠 있음");
    two.relay.kill();
    asktd.until_logged("서버에 닿지 못함");
    // 끊긴 순간의 까닭과 그 뒤의 까닭은 다를 수 있음
    std::thread::sleep(Duration::from_secs(8));
    let before = asktd.log();
    std::thread::sleep(Duration::from_secs(12));
    assert_eq!(asktd.log(), before);
    two.relay.restart();
    asktd.until_logged("다시");
    two.ask(QUESTION);
    two.inbox_until("AI 초안");
}

#[test]
fn past_the_daily_limit_no_draft_is_made() {
    let two = Two::new();
    two.ai(&[made_up::right()]);
    let day = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 86400;
    let spent = two.path("user/.config/askt/spent.json");
    made_up::script(
        &spent,
        &json!({"v": 1, "day": day + 1, "count": 30, "dollars": 0.1}).to_string(),
    );
    set_private(&spent);
    let _asktd = two.asktd();
    two.ask(QUESTION);
    let inbox = two.inbox_until("초안 없음");
    assert!(inbox.contains("하루 상한"), "{inbox}");
    assert_eq!(two.calls(), 0);
}

fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn stopping_asktd_stops_the_ai_it_started() {
    let two = Two::new();
    two.ai_script("echo $$ > \"$log/pid\"; exec sleep 60");
    let asktd = two.asktd();
    two.ask(QUESTION);
    let pid = || fs::read_to_string(two.path("log/pid")).unwrap_or_default();
    until(|| !pid().is_empty(), || asktd.log());
    let kill = |args: &[&str]| {
        let out = Command::new("kill").args(args).output().unwrap();
        out.status.success()
    };
    assert!(kill(&["-TERM", &asktd.child.id().to_string()]));
    until(|| !kill(&["-0", pid().trim()]), pid);
}

/// 이 판 앞의 `askt`가 남긴 파일도 읽음
#[test]
fn a_state_from_before_drafts_is_read() {
    let two = Two::new();
    let id = two.ask(QUESTION);
    two.inbox();
    let mut state = two.state("준호");
    for q in state["questions"].as_array_mut().unwrap() {
        let q = q.as_object_mut().unwrap();
        for added in ["repo", "draft", "by"] {
            q.remove(added);
        }
    }
    state.as_object_mut().unwrap().remove("proposed");
    fs::write(two.path("준호/state.json"), state.to_string()).unwrap();
    assert!(two.inbox().contains(&id));
}
