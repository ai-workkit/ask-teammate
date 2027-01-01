//! 동료에게 묻는 명령의 설정 폴더. 기기의 비밀 열쇠, 들어간 팀, 기억한 동료의 열쇠, 오간 글을
//! 나만 읽는 파일로 둠. 질문과 답은 암호화하지 않고 둠

use crate::verify::{Failure, UNDECIDED, invalid};
use askt_proto::WrittenBy;
use askt_proto::relay::{Device, Kind, Letter};
use askt_seal::Keys;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{DirBuilder, File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const KEY: &str = "device.key";
const TEAM: &str = "team.json";
const STATE: &str = "state.json";
const LOCK: &str = "lock";
const DAEMON_LOCK: &str = "asktd.lock";
const STATE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub(super) struct Team {
    pub(super) server: String,
    /// 이 서버에서 내 이름
    pub(super) name: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct State {
    v: u32,
    /// 사람마다 믿기로 한 기기. 처음 본 것이거나 지문을 견준 것
    pub(super) known: BTreeMap<String, Vec<Device>>,
    pub(super) questions: Vec<Question>,
    /// 서버가 받았다고 하지 않은 글. 다시 보내도 같은 글이게 봉한 그대로 둠
    pub(super) outbox: Vec<Waiting>,
    /// 받아 적은 글의 번호와 쓴 때
    pub(super) seen: BTreeMap<String, u64>,
    /// 내 AI가 물으려는 것. 사람이 확인하기 전이라 나가지 않음
    #[serde(default)]
    pub(super) proposed: Vec<Proposed>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            v: STATE_VERSION,
            known: BTreeMap::new(),
            questions: Vec::new(),
            outbox: Vec::new(),
            seen: BTreeMap::new(),
            proposed: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Question {
    pub(super) id: String,
    /// 내가 물었으면 받은 사람, 아니면 물은 사람
    pub(super) with: String,
    pub(super) mine: bool,
    pub(super) text: String,
    #[serde(default = "person")]
    pub(super) by: WrittenBy,
    /// 물은 쪽이 적은, 질문한 저장소의 첫 커밋
    #[serde(default)]
    pub(super) repo: Option<String>,
    pub(super) at: u64,
    /// 취소했거나 취소된 것
    pub(super) closed: bool,
    /// 내가 받은 질문에 답을 쓴 것
    pub(super) answered: bool,
    /// 내 질문에 온 답
    pub(super) answers: Vec<Answer>,
    /// 내가 받은 질문에 내 AI가 쓴 초안. 아직 만들지 않았으면 없음
    #[serde(default)]
    pub(super) draft: Option<Drafted>,
}

fn person() -> WrittenBy {
    WrittenBy::Person
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub(super) enum Drafted {
    Written(Written),
    /// 켠 저장소 가운데 이 질문의 것을 하나로 정하지 못함. 켠 저장소가 바뀌면 다시 봄
    Unplaced(String),
    /// 만들지 못한 까닭. 다시 하지 않음
    Failed(String),
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Written {
    /// 그대로 보낼 때 나가는 글
    pub(super) text: String,
    /// 주인에게 보이는 글. 근거 줄의 내용이 있음
    pub(super) screen: String,
    /// 그대로 보내기 전에 한 번 더 물을 까닭
    pub(super) doubts: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Proposed {
    /// 나갈 때도 이 번호를 씀
    pub(super) id: String,
    pub(super) to: String,
    /// 가린 글
    pub(super) text: String,
    pub(super) repo: Option<String>,
    pub(super) at: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Answer {
    pub(super) text: String,
    pub(super) by: WrittenBy,
    pub(super) at: u64,
    pub(super) shown: bool,
    /// 물은 세션에 왔다고 알렸음
    #[serde(default)]
    pub(super) told: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Waiting {
    pub(super) question: String,
    pub(super) kind: Kind,
    pub(super) letters: Vec<Letter>,
}

/// 잠근 설정 폴더. 잡고 있는 동안 다른 `askt`는 기다림
pub(super) struct Home {
    dir: PathBuf,
    _lock: File,
}

fn failed(path: &Path, why: impl std::fmt::Display) -> Failure {
    Failure {
        code: UNDECIDED,
        message: format!("{}: {why}", path.display()),
    }
}

fn place() -> Result<PathBuf, Failure> {
    if let Some(dir) = std::env::var_os("ASKT_HOME").filter(|d| !d.is_empty()) {
        return Ok(dir.into());
    }
    std::env::var_os("HOME")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join(".askt"))
        .ok_or_else(|| invalid("HOME이나 ASKT_HOME이 필요함"))
}

/// 링크가 아니고 나만 여는 것인지. 남이 바꿔 둔 열쇠나 글을 쓰지 않게 함
fn private(path: &Path, dir: bool) -> Result<(), Failure> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| failed(path, e))?;
    let right = if dir { meta.is_dir() } else { meta.is_file() };
    if !right || meta.permissions().mode() & 0o077 != 0 {
        let why = if dir {
            "링크가 아닌, 나만 여는 폴더(0700)여야 함"
        } else {
            "링크가 아닌, 나만 읽는 파일(0600)이어야 함"
        };
        return Err(failed(path, why));
    }
    Ok(())
}

fn lock_file(dir: &Path, name: &str) -> Result<(PathBuf, File), Failure> {
    let path = dir.join(name);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| failed(&path, e))?;
    Ok((path, file))
}

impl Home {
    pub(super) fn open() -> Result<Self, Failure> {
        let dir = place()?;
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(&dir, e)),
        }
        private(&dir, true)?;
        let (path, lock) = lock_file(&dir, LOCK)?;
        lock.lock().map_err(|e| failed(&path, e))?;
        Ok(Self { dir, _lock: lock })
    }

    /// 이 폴더의 `asktd`를 하나로 지키는 잠금. 이미 떠 있으면 없음. 돌려준 것을 버리면 풀림
    pub(super) fn only_daemon(&self) -> Result<Option<File>, Failure> {
        let (path, lock) = lock_file(&self.dir, DAEMON_LOCK)?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(failed(&path, e)),
        }
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, Failure> {
        let path = self.dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            _ => private(&path, false)?,
        }
        let mut out = Vec::new();
        File::open(&path)
            .and_then(|mut f| f.read_to_end(&mut out))
            .map_err(|e| failed(&path, e))?;
        Ok(Some(out))
    }

    /// 새 파일을 다 쓴 뒤 이름을 바꿈. 도중에 멈춰도 앞의 파일이 남고, 그 자리에 링크가 있어도
    /// 따라가지 않음
    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), Failure> {
        let path = self.dir.join(name);
        let fresh = self.dir.join(format!("{name}.new"));
        let write = || {
            match std::fs::remove_file(&fresh) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&fresh)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&fresh, &path)?;
            File::open(&self.dir)?.sync_all()
        };
        write().map_err(|e| failed(&path, e))
    }

    fn json<T: for<'a> Deserialize<'a>>(&self, name: &str) -> Result<Option<T>, Failure> {
        let Some(bytes) = self.read(name)? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| failed(&self.dir.join(name), "모양이 틀림"))
    }

    pub(super) fn team(&self) -> Result<Option<Team>, Failure> {
        self.json(TEAM)
    }

    pub(super) fn set_team(&self, team: &Team) -> Result<(), Failure> {
        self.write(TEAM, &serde_json::to_vec(team).expect("글뿐임"))
    }

    pub(super) fn keys(&self) -> Result<Option<Keys>, Failure> {
        let Some(bytes) = self.read(KEY)? else {
            return Ok(None);
        };
        Keys::from_bytes(&bytes)
            .map(Some)
            .map_err(|e| failed(&self.dir.join(KEY), e))
    }

    /// 새 열쇠. 부르는 쪽이 아직 없는 것을 확인함
    pub(super) fn make_keys(&self) -> Result<Keys, Failure> {
        let keys = Keys::generate().map_err(|e| failed(&self.dir.join(KEY), e))?;
        self.write(KEY, &keys.to_bytes())?;
        Ok(keys)
    }

    pub(super) fn state(&self) -> Result<State, Failure> {
        let state: State = self.json(STATE)?.unwrap_or_default();
        if state.v != STATE_VERSION {
            return Err(failed(&self.dir.join(STATE), "이 프로그램이 모르는 판"));
        }
        Ok(state)
    }

    pub(super) fn set_state(&self, state: &State) -> Result<(), Failure> {
        self.write(STATE, &serde_json::to_vec(state).expect("글과 수뿐임"))
    }
}
