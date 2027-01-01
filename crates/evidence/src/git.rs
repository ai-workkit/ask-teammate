//! git을 믿지 못할 저장소에서 읽기 전용으로 부름.
//!
//! - 셸 없이 인자 배열로 부르고 환경을 비움
//! - 저장소 설정과 속성으로 다른 프로그램이 뜨는 길을 막음
//! - 원격에서 객체를 받지 않음
//! - 출력 크기와 실행 시간에 상한을 둠

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// 판정 한 번에 쓰는 상한. 값은 측정해 정한 것이 아닌 시작값
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// git 호출과 비교를 모두 합친 시간
    pub time: Duration,
    /// git에서 읽는 바이트의 합
    pub total_bytes: u64,
    /// 견주는 파일 하나의 크기
    pub file_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(30),
            total_bytes: 64 * 1024 * 1024,
            file_bytes: 4 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// 저장소의 맨 위 폴더가 아님
    NotARepository(PathBuf),
    /// `origin/HEAD`가 없어 기본 브랜치를 알 수 없음
    NoDefaultBranch,
    /// PATH의 절대 경로에서 저장소 밖의 git을 찾지 못함
    GitNotFound,
    /// git을 띄우지 못함
    Spawn(std::io::Error),
    /// git이 실패함. 표준 오류의 앞부분
    Git(String),
    Timeout,
    OutputTooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotARepository(p) => write!(f, "git 저장소의 맨 위 폴더가 아님: {}", p.display()),
            Self::NoDefaultBranch => write!(
                f,
                "origin의 기본 브랜치를 알 수 없음. `git remote set-head origin -a`로 정함"
            ),
            Self::GitNotFound => write!(f, "PATH의 절대 경로에서 git을 찾지 못함"),
            Self::Spawn(e) => write!(f, "git을 실행하지 못함: {e}"),
            Self::Git(s) => write!(f, "git 실패: {s}"),
            Self::Timeout => write!(f, "git이 시간 상한을 넘음"),
            Self::OutputTooLarge => write!(f, "git 출력이 크기 상한을 넘음"),
        }
    }
}

impl std::error::Error for Error {}

/// 저장소에서 확인한 커밋의 전체 해시. 이 크레이트만 만듦
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitId(pub(crate) String);

impl CommitId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 근거에 적힌 커밋으로 받아들이는 모양. 이름, `HEAD~1`, `-`로 시작하는 값은 거절
pub(crate) fn is_hash(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 저장소 안의 파일을 가리키는 상대 경로만 받아들임
pub(crate) fn is_repo_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.starts_with('-')
        && !path.contains(['\0', '\n', '\r'])
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// 연결된 작업 폴더가 함께 쓰는 git dir. `git_dir`은 링크를 푼 경로
fn common_dir(git_dir: &Path) -> PathBuf {
    std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .and_then(|c| git_dir.join(c.trim()).canonicalize().ok())
        .unwrap_or_else(|| git_dir.to_owned())
}

/// 작업 폴더가 어느 저장소의 것인지. 폴더가 가리키는 말만 믿지 않음. 제 `.git` 폴더를 가졌거나,
/// 저장소의 `worktrees/` 아래 항목이 그 폴더를 되돌려 가리킬 때만 그 저장소임. 그 밖(submodule,
/// 따로 둔 git 폴더, 꾸며 적은 `.git`)은 `.git`이 있는 그 자리가 곧 신원이라 남과 겹치지 않음.
/// `work_dir`은 링크를 푼 경로
fn identity(work_dir: &Path) -> PathBuf {
    let dot_git = work_dir.join(".git");
    let real_folder = dot_git.symlink_metadata().is_ok_and(|m| m.is_dir());
    let linked = linked_git_dir(work_dir).and_then(|git_dir| {
        let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
        let common = git_dir.join(common.trim()).canonicalize().ok()?;
        let back = std::fs::read_to_string(git_dir.join("gitdir")).ok()?;
        let back = git_dir.join(back.trim()).canonicalize().ok()?;
        let mutual =
            git_dir.parent() == Some(&common.join("worktrees")) && !real_folder && back == dot_git;
        mutual.then_some(common)
    });
    linked.unwrap_or(dot_git)
}

/// `.git` 폴더나 `gitdir:`을 적은 `.git` 파일이 가리키는 곳
fn linked_git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok();
    }
    if !dot_git.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = text.strip_prefix("gitdir:")?.trim();
    dir.join(target).canonicalize().ok()
}

/// 저장소에 딸린 폴더. 여기 있거나 여기를 거쳐 가는 `git`은 실행하지 않음
fn repo_roots(dir: &Path, git_dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![dir.to_owned()];
    let Ok(git_dir) = git_dir.canonicalize() else {
        return roots;
    };
    // 연결된 작업 폴더의 git dir에는 공용 git dir을 가리키는 `commondir`이 있음
    let common = common_dir(&git_dir);
    // `.git` 위의 폴더는 원래 작업 폴더(submodule이면 바깥 저장소)
    roots.extend(
        common
            .ancestors()
            .filter(|a| a.file_name() == Some(OsStr::new(".git")))
            .filter_map(Path::parent)
            .map(Path::to_owned),
    );
    roots.push(common);
    roots.push(git_dir);
    roots
}

/// 그 경로가 저장소 안이거나 저장소를 거치지 않으면 링크를 푼 경로. 링크는 한 단계씩 봄
fn outside(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let inside = |p: &Path| roots.iter().any(|root| p.starts_with(root));
    let real = path.canonicalize().ok()?;
    if inside(&real) {
        return None;
    }
    let mut hop = path.to_owned();
    for _ in 0..40 {
        // 적힌 경로를 한 단계씩 풀어 봄. 저장소 안의 링크는 나중에 바뀔 수 있음
        if hop
            .ancestors()
            .skip(1)
            .any(|a| a.canonicalize().is_ok_and(|a| inside(&a)))
        {
            return None;
        }
        match std::fs::read_link(&hop) {
            Ok(next) => hop = hop.parent()?.join(next),
            Err(_) => return Some(real),
        }
    }
    None
}

/// PATH의 절대 경로 항목에서 실행 파일을 찾아 링크를 푼 경로를 돌려줌.
/// 그 경로와 PATH의 폴더, 그 윗 폴더 가운데 하나라도 저장소 안이면 버림
fn find_program(name: &str, path: &OsStr, roots: &[PathBuf]) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| executable(&dir.join(name), roots))
}

fn executable(file: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real = outside(file, roots)?;
    let meta = real.metadata().ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(real)
}

#[derive(Debug)]
pub struct Repo {
    git_dir: PathBuf,
    git: PathBuf,
    /// 저장소에 딸린 폴더
    roots: Vec<PathBuf>,
    limits: Limits,
    /// git을 띄운 횟수
    #[cfg(test)]
    pub(crate) calls: Cell<usize>,
}

impl Repo {
    /// 작업 폴더의 맨 위나 bare 저장소를 엶. 위 폴더를 찾아 올라가지 않음
    pub fn open(dir: &Path) -> Result<Self, Error> {
        let fail = || Error::NotARepository(dir.to_owned());
        let dir = dir.canonicalize().map_err(|_| fail())?;
        let dot_git = dir.join(".git");
        let git_dir = if dot_git.is_dir() {
            dot_git
        } else if dot_git.is_file() {
            // 연결된 작업 폴더와 submodule
            let text = std::fs::read_to_string(&dot_git).map_err(|_| fail())?;
            let target = text.strip_prefix("gitdir:").ok_or_else(fail)?.trim();
            dir.join(target)
        } else {
            dir.clone()
        };
        if !git_dir.join("HEAD").is_file() {
            return Err(fail());
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let roots = repo_roots(&dir, &git_dir);
        let git = find_program("git", &path, &roots).ok_or(Error::GitNotFound)?;
        Ok(Self {
            git_dir,
            git,
            roots,
            limits: Limits::default(),
            #[cfg(test)]
            calls: Cell::new(0),
        })
    }

    /// 연 저장소의 신원. 연결된 작업 폴더에서 열어도 같음. 작업 폴더가 없는 bare 저장소는 그 폴더
    pub fn identity(&self) -> Option<PathBuf> {
        let dir = self.roots.first()?;
        if dir.join(".git").symlink_metadata().is_ok() {
            return Some(identity(dir));
        }
        self.git_dir.canonicalize().ok()
    }

    /// 그 폴더가 이 저장소의 작업 폴더 안인지. 연결된 작업 폴더도 같은 저장소임. 위로 올라가다
    /// 처음 만나는 `.git`으로 정해 안에 든 다른 저장소와 submodule은 아님. 상대 경로와 없어진
    /// 폴더는 아님
    pub fn owns(&self, dir: &Path) -> bool {
        // 상대 경로는 지금 폴더에 따라 뜻이 달라짐
        if !dir.is_absolute() {
            return false;
        }
        let (Ok(dir), Some(mine)) = (dir.canonicalize(), self.identity()) else {
            return false;
        };
        dir.is_dir()
            && dir
                .ancestors()
                .find(|a| a.join(".git").symlink_metadata().is_ok())
                .is_some_and(|work_dir| identity(work_dir) == mine)
    }

    /// 이 저장소의 작업 폴더들. 원래 작업 폴더와, 서로 가리키는 연결된 작업 폴더
    pub fn work_dirs(&self) -> Vec<PathBuf> {
        let Some(mine) = self.identity() else {
            return Vec::new();
        };
        let linked = std::fs::read_dir(mine.join("worktrees"))
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?.path();
                let back = std::fs::read_to_string(entry.join("gitdir")).ok()?;
                entry.join(back.trim()).parent().map(Path::to_owned)
            });
        let mut dirs: Vec<PathBuf> = mine
            .parent()
            .filter(|_| mine.file_name() == Some(OsStr::new(".git")))
            .map(Path::to_owned)
            .into_iter()
            .chain(linked)
            .chain(self.roots.first().cloned())
            .filter_map(|d| d.canonicalize().ok())
            .filter(|d| self.owns(d))
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// 그 경로가 이 저장소의 어느 작업 폴더 아래도 아니고 저장소를 거치지도 않는지. 안의 다른
    /// 저장소, submodule, 연결된 작업 폴더의 아래도 안쪽임. 알 수 없으면 안쪽으로 봄
    pub fn is_apart(&self, path: &Path) -> bool {
        let mut roots = self.roots.clone();
        roots.extend(self.work_dirs());
        path.is_absolute() && outside(path, &roots).is_some()
    }

    /// `path`에서 실행 파일을 찾음. 저장소 안의 것은 git을 찾을 때와 같은 규칙으로 버림
    pub fn find_program(&self, name: &str, path: &OsStr) -> Option<PathBuf> {
        find_program(name, path, &self.roots)
    }

    /// 적어 준 실행 파일. 저장소 안이거나 저장소를 거치면 없음
    pub fn program(&self, file: &Path) -> Option<PathBuf> {
        executable(&std::path::absolute(file).ok()?, &self.roots)
    }

    /// 다른 프로그램에 넘길 PATH. 상대 경로와 저장소에 딸린 폴더를 뺌
    pub fn outside_path(&self, path: &OsStr) -> std::ffi::OsString {
        let outside = std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            // 폴더 자체가 저장소인 것도 버리도록 그 안의 이름으로 물음
            .filter_map(|dir| {
                outside(&dir.join("."), &self.roots)?;
                outside(&dir, &self.roots)
            });
        std::env::join_paths(outside).unwrap_or_default()
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// 마감 시각과 읽을 바이트를 함께 쓰는 호출 묶음을 시작함
    pub(crate) fn session(&self) -> Session<'_> {
        Session {
            repo: self,
            deadline: Instant::now() + self.limits.time,
            left: Cell::new(self.limits.total_bytes),
        }
    }

    /// 해시 모양의 값을 커밋으로 바꿈. 모양이 다르거나 없으면 `None`
    pub fn resolve_commit(&self, hash: &str) -> Result<Option<CommitId>, Error> {
        self.session().resolve_commit(hash)
    }

    /// 연 작업 폴더가 지금 선 커밋. 아직 커밋이 없으면 `None`
    pub fn head(&self) -> Result<Option<CommitId>, Error> {
        self.session().verify_commit("HEAD")
    }

    /// 마지막으로 받은 원격 기본 브랜치의 이름과 커밋. 받는 일은 부르는 쪽이 함
    pub fn default_branch(&self) -> Result<(String, CommitId), Error> {
        let session = self.session();
        let out = session.output(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])?;
        let full = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let name = full
            .strip_prefix("refs/remotes/")
            .filter(|n| out.status.success() && n.starts_with("origin/"))
            .ok_or(Error::NoDefaultBranch)?;
        let commit = session
            .verify_commit(&full)?
            .ok_or(Error::NoDefaultBranch)?;
        Ok((name.to_owned(), commit))
    }

    /// 원격 기본 브랜치의 첫 커밋. clone끼리 같아 어느 저장소인지 견주는 데 씀. 앞부분만 받은
    /// 저장소(shallow)에서는 알 수 없어 `None`
    pub fn first_commit(&self) -> Result<Option<CommitId>, Error> {
        let (_, tip) = self.default_branch()?;
        let session = self.session();
        let shallow = session.run(&["rev-parse", "--is-shallow-repository"])?;
        if shallow.trim_ascii() != b"false" {
            return Ok(None);
        }
        let first = [
            "rev-list",
            "--first-parent",
            "--max-parents=0",
            tip.as_str(),
        ];
        let first = session.run(&first)?;
        session.resolve_commit(String::from_utf8_lossy(&first).trim())
    }
}

pub(crate) struct Session<'a> {
    repo: &'a Repo,
    deadline: Instant,
    left: Cell<u64>,
}

impl Session<'_> {
    /// 마감 시각은 같고 읽을 바이트는 새로 센 묶음
    pub(crate) fn with_fresh_bytes(&self) -> Self {
        Session {
            repo: self.repo,
            deadline: self.deadline,
            left: Cell::new(self.repo.limits.total_bytes),
        }
    }

    pub(crate) fn limits(&self) -> Limits {
        self.repo.limits
    }

    pub(crate) fn git_dir(&self) -> &Path {
        &self.repo.git_dir
    }

    /// 마감을 `time` 안으로 좁힌 묶음. 읽을 수 있는 바이트는 지금 남은 만큼
    pub(crate) fn within(&self, time: Duration) -> Session<'_> {
        Session {
            repo: self.repo,
            deadline: self.deadline.min(Instant::now() + time),
            left: Cell::new(self.left.get()),
        }
    }

    /// 전에 읽어 둔 git 출력을 쓸 때도 읽은 것으로 셈
    pub(crate) fn charge(&self, bytes: u64) -> Result<(), Error> {
        self.check_time()?;
        let left = self.left.get().checked_sub(bytes);
        self.left.set(left.ok_or(Error::OutputTooLarge)?);
        Ok(())
    }

    /// 마감이 지났으면 실패. 프로세스 안의 긴 비교에서도 부름
    pub(crate) fn check_time(&self) -> Result<(), Error> {
        if Instant::now() < self.deadline {
            Ok(())
        } else {
            Err(Error::Timeout)
        }
    }

    /// 종료 코드를 보지 않고 결과를 돌려줌
    pub(crate) fn output(&self, args: &[&str]) -> Result<Output, Error> {
        self.output_with(args, None)
    }

    /// `input`이 있으면 표준 입력으로 줌
    fn output_with(&self, args: &[&str], input: Option<String>) -> Result<Output, Error> {
        self.check_time()?;
        // git이 다시 부르는 프로그램이 찾는 곳. 비우면 현재 폴더를 뒤지므로 정해 둠
        let own = self.repo.git.parent().ok_or(Error::GitNotFound)?;
        let path = std::env::join_paths([own, Path::new("/usr/bin"), Path::new("/bin")])
            .map_err(|_| Error::GitNotFound)?;

        let mut git_dir = std::ffi::OsString::from("--git-dir=");
        git_dir.push(&self.repo.git_dir);

        let mut cmd = Command::new(&self.repo.git);
        // 현재 폴더는 저장소가 아닌 곳
        cmd.current_dir("/")
            .env_clear()
            .env("PATH", path)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_GRAFT_FILE", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            // 빈 목록이면 어떤 전송 방식도 쓰지 못함. 저장소의 `protocol.*.allow`보다 셈
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "--no-pager",
                "--no-replace-objects",
                "--no-lazy-fetch",
                "--no-optional-locks",
                "--literal-pathspecs",
            ]);
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "core.pager=cat",
            "core.attributesFile=/dev/null",
            "log.showSignature=false",
            "gpg.program=false",
            "diff.renames=true",
            "diff.renameLimit=0",
        ] {
            cmd.args(["-c", setting]);
        }
        cmd.arg(git_dir)
            .args(args)
            .stdin(match input {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(test)]
        self.repo.calls.set(self.repo.calls.get() + 1);
        let mut child = cmd.spawn().map_err(Error::Spawn)?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // 다 받기 전에 끝난 git은 종료 코드와 출력으로 드러남
            thread::spawn(move || stdin.write_all(input.as_bytes()));
        }
        let stdout = drain(child.stdout.take().expect("piped"), self.left.get() + 1);
        let stderr = drain(child.stderr.take().expect("piped"), 4096);

        let mut kill = |error: Error| {
            let _ = child.kill();
            let _ = child.wait();
            error
        };
        let out = match stdout.recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
        {
            Ok(out) => out,
            Err(_) => return Err(kill(Error::Timeout)),
        };
        let Some(left) = self.left.get().checked_sub(out.len() as u64) else {
            return Err(kill(Error::OutputTooLarge));
        };
        self.left.set(left);
        let status = loop {
            match child.try_wait().map_err(Error::Spawn)? {
                Some(status) => break status,
                None if Instant::now() < self.deadline => thread::sleep(Duration::from_millis(2)),
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Timeout);
                }
            }
        };
        Ok(Output {
            status,
            stdout: out,
            stderr: stderr
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or_default(),
        })
    }

    /// 성공해야 하는 호출
    pub(crate) fn run(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        self.run_with(args, None)
    }

    pub(crate) fn run_with(&self, args: &[&str], input: Option<String>) -> Result<Vec<u8>, Error> {
        let out = self.output_with(args, input)?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(Error::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ))
        }
    }

    fn verify_commit(&self, rev: &str) -> Result<Option<CommitId>, Error> {
        let spec = format!("{rev}^{{commit}}");
        let out = self.output(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ])?;
        Ok(out
            .status
            .success()
            .then(|| CommitId(String::from_utf8_lossy(&out.stdout).trim().to_owned())))
    }

    /// 해시 모양의 값을 커밋으로 바꿈. 모양이 다르거나 없으면 `None`
    pub(crate) fn resolve_commit(&self, hash: &str) -> Result<Option<CommitId>, Error> {
        if !is_hash(hash) {
            return Ok(None);
        }
        let hash = hash.to_ascii_lowercase();
        // 해시처럼 생긴 브랜치 이름이 먼저 잡힐 수 있어 앞부분을 다시 견줌
        Ok(self
            .verify_commit(&hash)?
            .filter(|c| c.0.starts_with(&hash)))
    }

    /// 이미 확인한 커밋의 전체 해시면 git에 묻지 않음
    pub(crate) fn resolve_near(
        &self,
        hash: &str,
        known: &CommitId,
    ) -> Result<Option<CommitId>, Error> {
        if hash != known.as_str() {
            return self.resolve_commit(hash);
        }
        self.check_time()?;
        Ok(Some(known.clone()))
    }

    pub(crate) fn is_ancestor(&self, a: &CommitId, b: &CommitId) -> Result<bool, Error> {
        if a == b {
            self.check_time()?;
            return Ok(true);
        }
        let out = self.output(&["merge-base", "--is-ancestor", a.as_str(), b.as_str()])?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(Error::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            )),
        }
    }

    /// 두 커밋이 갈라진 자리가 하나뿐이면 그 커밋
    pub(crate) fn merge_base(&self, a: &CommitId, b: &CommitId) -> Result<Option<CommitId>, Error> {
        let out = self.output(&["merge-base", "--all", a.as_str(), b.as_str()])?;
        match out.status.code() {
            // 이어진 이력이 없음
            Some(1) => Ok(None),
            Some(0) => {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut bases = text.split_whitespace();
                Ok(match (bases.next(), bases.next()) {
                    (Some(base), None) => Some(CommitId(base.to_owned())),
                    _ => None,
                })
            }
            _ => Err(Error::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            )),
        }
    }

    /// 이력이 잘린 저장소(`--depth` 복제)
    pub(crate) fn is_shallow(&self) -> Result<bool, Error> {
        let out = self.run(&["rev-parse", "--is-shallow-repository"])?;
        Ok(out.trim_ascii() != b"false")
    }

    /// blob마다의 내용. git을 한 번만 띄움. 하나라도 없거나 크면 실패
    pub(crate) fn blobs(&self, ids: &[&str]) -> Result<HashMap<String, Vec<u8>>, Error> {
        let mut blobs = HashMap::new();
        if ids.is_empty() {
            return Ok(blobs);
        }
        let input = ids.iter().map(|id| format!("{id}\n")).collect();
        let out = self.run_with(&["cat-file", "--batch"], Some(input))?;
        // `해시 종류 크기` 줄, 내용, 줄바꿈이 되풀이됨. 없는 것은 `해시 missing`
        let mut rest = &out[..];
        for id in ids {
            let broken = || Error::Git(format!("blob을 읽지 못함: {id}"));
            let end = rest.iter().position(|b| *b == b'\n').ok_or_else(broken)?;
            let head = String::from_utf8_lossy(&rest[..end]);
            let size = head
                .strip_prefix(id)
                .and_then(|h| h.strip_prefix(" blob "))
                .and_then(|size| size.parse::<usize>().ok())
                .ok_or_else(broken)?;
            if size as u64 > self.limits().file_bytes {
                return Err(Error::OutputTooLarge);
            }
            let body = &rest[end + 1..];
            let content = body.get(..size).ok_or_else(broken)?;
            blobs.insert((*id).to_owned(), content.to_vec());
            rest = body.get(size + 1..).ok_or_else(broken)?;
        }
        Ok(blobs)
    }

    /// 커밋의 일반 파일. 링크, 폴더, submodule은 `None`
    pub(crate) fn file(&self, commit: &str, path: &str) -> Result<Option<Blob>, Error> {
        let out = self.run(&["ls-tree", "-z", "-l", "--full-tree", commit, "--", path])?;
        for entry in out.split(|b| *b == 0) {
            let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let meta = String::from_utf8_lossy(&entry[..tab]);
            let mut meta = meta.split_ascii_whitespace();
            let (mode, kind, id, size) = (meta.next(), meta.next(), meta.next(), meta.next());
            if &entry[tab + 1..] != path.as_bytes()
                || !matches!(mode, Some("100644" | "100755"))
                || kind != Some("blob")
            {
                continue;
            }
            // 읽기 전에 크기를 봄
            if size.and_then(|s| s.parse().ok()).unwrap_or(u64::MAX) > self.limits().file_bytes {
                return Err(Error::OutputTooLarge);
            }
            let id = id.unwrap_or_default().to_owned();
            let content = self.run(&["cat-file", "blob", &id])?;
            return Ok(Some(Blob { id, content }));
        }
        Ok(None)
    }
}

#[derive(Clone)]
pub(crate) struct Blob {
    pub id: String,
    pub content: Vec<u8>,
}

fn drain(pipe: impl Read + Send + 'static, limit: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.take(limit).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{CodeRef, Unverifiable, check_code};
    use crate::support::Fixture;

    /// `git`을 부르기 전에 `pause`만큼 자는 프로그램
    fn slow(git: &Path, pause: Duration, dir: &Path) -> PathBuf {
        let file = dir.join("git");
        // 이 프로세스가 쓰려고 연 채로 다른 테스트가 프로세스를 띄우면 Linux가 실행을 거절함
        let made = Command::new("/bin/sh")
            .args(["-c", "printf '%s' \"$2\" > \"$1\" && chmod +x \"$1\"", "sh"])
            .arg(&file)
            .arg(format!(
                "#!/bin/sh\nsleep {}\nexec '{}' \"$@\"\n",
                pause.as_secs_f64(),
                git.display()
            ))
            .status()
            .unwrap();
        assert!(made.success());
        file
    }

    /// 마감은 호출마다가 아니라 판정 하나에 하나. 컴퓨터가 빨라도 닿도록 호출마다 걸리는 시간의
    /// 아래쪽을 정해 둠. 바빠서 더 걸려도 결과는 같음
    #[test]
    fn one_deadline_covers_every_git_call() {
        let f = Fixture::new();
        let contents: Vec<_> = (0..4).map(|i| format!("keep\nvalue = {i}\n")).collect();
        let r = CodeRef {
            commit: f.versions("a", &contents),
            path: "a".into(),
            lines: [2, 2],
            text: None,
        };
        let mut repo = Repo::open(&f.path()).unwrap();
        let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
        repo.calls.set(0);
        assert_eq!(check_code(&repo, &target, &r).unwrap().reason, None);
        let all = repo.calls.replace(0);
        assert!(all >= 4, "{all}");

        let pause = Duration::from_millis(200);
        let dir = tempfile::tempdir().unwrap();
        repo.git = slow(&repo.git, pause, dir.path());
        // 호출 하나보다는 훨씬 길고, 모두 합친 것보다는 짧음
        let repo = repo.with_limits(Limits {
            time: pause * (all as u32 - 1),
            ..Limits::default()
        });
        let got = check_code(&repo, &target, &r).unwrap();
        assert_eq!(got.reason, Some(Unverifiable::Limit), "{got:?}");
        // 마감 뒤에는 git을 더 띄우지 않음
        assert!(repo.calls.get() < all, "{} / {all}", repo.calls.get());
    }

    #[test]
    fn blobs_are_read_together_and_none_is_left_out() {
        let f = Fixture::new();
        // 머리 줄처럼 보이는 내용과 빈 파일
        let texts = ["a\n0123 blob 3\nb", "", "끝\n"];
        for (i, text) in texts.iter().enumerate() {
            f.write(&i.to_string(), text);
        }
        f.commit("처음");
        let ids: Vec<_> = (0..3)
            .map(|i| f.git(&["rev-parse", &format!("HEAD:{i}")]))
            .collect();
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        let repo = Repo::open(&f.path()).unwrap();
        let blobs = repo.session().blobs(&ids).unwrap();
        for (id, text) in ids.iter().zip(texts) {
            assert_eq!(blobs[*id], text.as_bytes());
        }
        assert_eq!(repo.calls.get(), 1);

        let missing = "0123456789012345678901234567890123456789";
        for ids in [[ids[0], missing], [missing, ids[0]]] {
            let got = repo.session().blobs(&ids);
            assert!(matches!(got, Err(Error::Git(_))), "{got:?}");
        }
        let small = repo.with_limits(Limits {
            file_bytes: 4,
            ..Limits::default()
        });
        assert!(small.session().blobs(&ids[2..]).is_ok());
        let got = small.session().blobs(&ids);
        assert!(matches!(got, Err(Error::OutputTooLarge)), "{got:?}");
    }
}
