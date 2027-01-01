//! 글이 나가기 전에 사람에게 묻는 터미널. 표준 입력은 다른 프로그램이 채울 수 있어 쓰지 않음

use crate::verify::{Failure, UNDECIDED};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Claude Code가 제 도구와 훅으로 띄운 프로세스에 적는 환경 변수
const BY_AI: &str = "CLAUDE_CODE_CHILD_SESSION";

fn is_by_ai() -> bool {
    std::env::var_os(BY_AI).is_some_and(|v| !v.is_empty())
}

/// 사람의 글로 보내거나 사람의 확인을 남기는 명령이 맨 먼저 부름. `instead`는 사람이 하는 길
pub(super) fn only_by_person(instead: &str) -> Result<(), Failure> {
    if is_by_ai() {
        return Err(Failure {
            code: UNDECIDED,
            message: format!("AI가 띄운 명령이라 하지 않음. {instead}"),
        });
    }
    Ok(())
}

pub(super) struct Terminal {
    read: BufReader<File>,
    write: File,
}

fn refused(why: impl std::fmt::Display) -> Failure {
    Failure {
        code: UNDECIDED,
        message: format!("{why}. 사람이 터미널에서 직접 쳐야 함"),
    }
}

impl Terminal {
    pub(super) fn open() -> Result<Self, Failure> {
        if is_by_ai() {
            return Err(refused("AI가 띄운 명령에서는 확인받지 않음"));
        }
        let tty = File::options().read(true).write(true).open("/dev/tty");
        let write = tty.map_err(|e| refused(format!("확인받을 터미널이 없음({e})")))?;
        let read = write.try_clone().map_err(refused)?;
        Ok(Self {
            read: BufReader::new(read),
            write,
        })
    }

    /// `shown`을 보이고 물음. y라고 한 때만 참
    pub(super) fn agrees(&mut self, shown: &str, question: &str) -> Result<bool, Failure> {
        write!(self.write, "{shown}{question} [y/N] ").map_err(refused)?;
        let mut line = String::new();
        self.read.read_line(&mut line).map_err(refused)?;
        Ok(matches!(line.trim(), "y" | "Y" | "yes"))
    }

    /// 이 터미널에서 편집기로 파일을 고침. 셸을 거치지 않고, 빈칸으로 나눈 첫 낱말이 프로그램임
    pub(super) fn edit(&self, file: &Path) -> Result<(), Failure> {
        let editor = ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|e| !e.trim().is_empty())
            .unwrap_or_else(|| "vi".to_owned());
        let mut words = editor.split_whitespace();
        let program = words.next().unwrap_or("vi");
        let stream = || self.write.try_clone().map(Stdio::from).map_err(refused);
        let done = Command::new(program)
            .args(words)
            .arg(file)
            .stdin(stream()?)
            .stdout(stream()?)
            .stderr(stream()?)
            .status()
            .map_err(|e| refused(format!("편집기 {program}을 띄우지 못함({e})")))?;
        if !done.success() {
            return Err(refused(format!("편집기 {program}이 실패함")));
        }
        Ok(())
    }
}
