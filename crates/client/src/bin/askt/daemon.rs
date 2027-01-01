//! `asktd`의 본체. 서버에서 글을 받아 적고, `ask`로 켠 저장소의 질문마다 초안을 만들어
//! `askt inbox`에 둠. 아무 글도 스스로 보내지 않음. 표준 오류에는 번호만 적고 글은 적지 않음

use crate::ai::watch_signals;
use crate::ask::asked;
use crate::draft::{self, Request};
use crate::keys::{Drafted, Home, Written};
use crate::limits::turned_on;
use crate::remote::{Session, finish, note};
use crate::verify::{Failure, UNDECIDED, invalid};
use askt_evidence::{Error, Repo};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// 서버에 묻는 간격(시작값)
const POLL: Duration = Duration::from_secs(5);

const USAGE: &str = "사용법: asktd [--claude <파일>]

  --claude <파일>  Claude Code 실행 파일. 기본은 PATH의 claude

끝낼 때까지 서버에서 글을 받아 둠. 받은 질문이 `askt draft --mode ask`로 켠 저장소의 것이면 답의
초안을 만들어 `askt inbox`에 둠. 보내는 것은 사람이 `askt answer`로 함
스스로 켜지지 않음. 켜고 끄는 것은 사람이 함(끄기는 Ctrl-C)

종료 코드: 2 계속하지 못함, 3 명령이 잘못됐거나 이미 떠 있음
";

pub fn run(args: &[OsString]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    let claude = match args {
        [] => None,
        [name, file] if name == "--claude" => Some(file.into()),
        _ => return finish(Err(invalid("`asktd [--claude <파일>]`만 받음"))),
    };
    finish(serve(claude).map(|()| 0))
}

/// 신호를 받을 때까지 끝나지 않음
fn serve(claude: Option<PathBuf>) -> Result<(), Failure> {
    drop(Session::open()?);
    let only = Home::open()?.only_daemon()?;
    let Some(_only) = only else {
        return Err(invalid("이 설정 폴더의 asktd가 이미 떠 있음"));
    };
    watch_signals().map_err(|e| Failure {
        code: UNDECIDED,
        message: format!("신호를 받지 못해 띄우지 않음: {e}"),
    })?;
    note("asktd가 떠 있음. 초안은 `askt inbox`. 끄기는 Ctrl-C");
    let mut on = None;
    let mut trouble = None;
    loop {
        // 되풀이되는 까닭은 한 번만 적음
        match turn(&mut on, claude.as_deref()) {
            Ok(true) => continue,
            Ok(false) => {
                if trouble.take().is_some() {
                    note("다시 됨");
                }
            }
            Err(f) => {
                if trouble.as_ref() != Some(&f.message) {
                    note(&f.message);
                }
                trouble = Some(f.message);
            }
        }
        std::thread::sleep(POLL);
    }
}

/// 글을 주고받고 초안을 하나까지 만듦. 만들었으면 참. `on`은 앞에서 본 켠 저장소들
fn turn(on: &mut Option<Vec<PathBuf>>, claude: Option<&Path>) -> Result<bool, Failure> {
    let now_on = turned_on()?;
    let mut s = Session::open()?;
    let reached = s.sync();
    if on.as_ref() != Some(&now_on) {
        s.forget_unplaced();
    }
    let next = s.undrafted();
    if next.is_some() {
        // 초안을 적지 못할 상태면 여기서 멈춰 AI를 되풀이해 부르지 않음
        s.save()?;
    }
    // AI가 도는 동안 다른 `askt`가 쓸 수 있게 잠금을 놓음
    drop(s);
    let on = on.insert(now_on);
    let Some((id, question, first)) = next else {
        reached?;
        return Ok(false);
    };
    let drafted = make(question, first.as_deref(), on, claude);
    let result = match &drafted {
        Drafted::Written(_) => "초안을 둠",
        _ => "초안을 만들지 않음",
    };
    let kept = Session::open()?.set_draft(&id, drafted)?;
    note(&format!(
        "{id} {}",
        if kept {
            result
        } else {
            "그사이에 취소됐거나 답해 초안을 버림"
        }
    ));
    Ok(true)
}

/// `first`는 물은 쪽이 적은, 그 저장소의 첫 커밋
fn make(question: String, first: Option<&str>, on: &[PathBuf], claude: Option<&Path>) -> Drafted {
    let question = match asked(Some(question)) {
        Ok(question) => question,
        Err(f) => return Drafted::Failed(f.message),
    };
    let Some(first) = first else {
        return Drafted::Failed("질문에 어느 저장소의 것인지 적혀 있지 않음".to_owned());
    };
    let mut same = Vec::new();
    for identity in on {
        match is_from(identity, first) {
            Ok(true) => same.push(work_dir(identity)),
            // 옮겼거나 지운 저장소
            Ok(false) | Err(Error::NotARepository(_) | Error::NoDefaultBranch) => {}
            // 같은 것이 더 있는지 모르므로 고르지 않음
            Err(e) => return Drafted::Unplaced(format!("켠 저장소 하나를 읽지 못함: {e}")),
        }
    }
    let folder = match same[..] {
        [folder] => folder.to_owned(),
        [] => {
            return Drafted::Unplaced(
                "이 질문의 저장소를 켜지 않음. 그 저장소에서 `askt draft --mode ask`".to_owned(),
            );
        }
        _ => {
            return Drafted::Unplaced(
                "켠 저장소 가운데 이 질문의 것이 여러 개라 고르지 못함".to_owned(),
            );
        }
    };
    let request = Request::received(folder, question, claude.map(Path::to_owned));
    let draft = match draft::write(&request) {
        Ok(draft) => draft,
        Err(f) => return Drafted::Failed(f.message),
    };
    match draft.letter() {
        Some(text) => Drafted::Written(Written {
            text,
            screen: draft.screen(&request.options),
            doubts: draft.doubts(),
        }),
        None => Drafted::Failed(format!("모름: {}", draft.unknown.unwrap_or_default())),
    }
}

/// 신원이 가리키는 작업 폴더. bare 저장소는 그 폴더
fn work_dir(identity: &Path) -> &Path {
    match (identity.file_name(), identity.parent()) {
        (Some(name), Some(folder)) if name == ".git" => folder,
        _ => identity,
    }
}

/// 첫 커밋이 `first`인지. 그 자리에 다른 저장소가 생겼으면 아님
fn is_from(identity: &Path, first: &str) -> Result<bool, Error> {
    let repo = Repo::open(work_dir(identity))?;
    if repo.identity().as_deref() != Some(identity) {
        return Ok(false);
    }
    Ok(repo.first_commit()?.is_some_and(|c| c.as_str() == first))
}
