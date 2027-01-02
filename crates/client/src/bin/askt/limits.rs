//! 받은 질문에 내 AI가 답해도 되는지. 저장소마다의 방식과 하루에 쓴 돈을 나만 읽는 파일에 둠.
//!
//! 파일은 `$XDG_CONFIG_HOME/askt`(없으면 `~/.config/askt`)의 `modes.json`, `spent.json`. 모양이나
//! 권한이 다르면 기본값으로 보지 않고 멈춤

use crate::verify::{Failure, UNDECIDED, invalid};
use askt_evidence::Repo;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 하루에 만드는 초안의 상한(시작값)
pub const DAILY_COST: f64 = 2.0;
pub const DAILY_COUNT: u64 = 30;
const MODES: &str = "modes.json";
const SPENT: &str = "spent.json";
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 답하지 않음
    Off,
    /// 초안을 만들고 주인이 보고 보냄
    Ask,
}

impl Mode {
    pub fn parse(name: &str) -> Result<Self, Failure> {
        match name {
            "off" => Ok(Self::Off),
            "ask" => Ok(Self::Ask),
            "auto" => Err(invalid(
                "auto는 아직 받지 않음. 초안을 보고 보내는 ask만 켤 수 있음",
            )),
            other => Err(invalid(format!("모르는 방식: {other}. off나 ask"))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
        }
    }
}

/// 저장소의 신원(공용 git 폴더)마다의 방식
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Modes {
    v: u32,
    repos: BTreeMap<String, String>,
}

/// 하루에 쓴 것
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spent {
    v: u32,
    /// 1970-01-01부터 센 날(UTC)
    day: u64,
    count: u64,
    dollars: f64,
}

pub struct Limits {
    dir: PathBuf,
    /// 이 저장소의 이름
    pub repo: String,
}

/// 미리 잡아 둔 돈. 쓴 만큼을 알리지 않고 끝나면 모두 쓴 것으로 남음
pub struct Held<'a> {
    limits: &'a Limits,
    day: u64,
    dollars: f64,
}

fn stuck(what: &str, e: &std::io::Error) -> Failure {
    Failure {
        code: UNDECIDED,
        message: format!("{what}: {e}"),
    }
}

/// 설정을 두는 폴더
fn place() -> Result<PathBuf, Failure> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let dir = absolute("XDG_CONFIG_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".config")))
        .ok_or_else(|| invalid("설정을 둘 곳을 모름. HOME이 절대 경로여야 함"))?
        .join("askt");
    Ok(dir)
}

/// `ask`로 켠 저장소들의 신원. 설정 폴더가 저장소와 떨어져 있는지는 `Limits::of`가 봄
pub fn turned_on() -> Result<Vec<PathBuf>, Failure> {
    let settings = Limits {
        dir: place()?,
        repo: String::new(),
    };
    let modes: Option<Modes> = settings.read(MODES)?;
    let all = modes.into_iter().flat_map(|m| m.repos);
    let on = all.filter(|(_, mode)| mode == Mode::Ask.name());
    Ok(on.map(|(repo, _)| repo.into()).collect())
}

impl Limits {
    pub fn of(repo: &Repo) -> Result<Self, Failure> {
        let dir = place()?;
        // 아직 없는 폴더는 있는 데까지 올라가서 봄
        let there = dir.ancestors().find(|d| d.symlink_metadata().is_ok());
        if !there.is_some_and(|d| repo.is_apart(d)) {
            return Err(invalid("설정 폴더가 저장소 안이거나 저장소를 거쳐 감"));
        }
        let repo = repo
            .identity()
            .and_then(|id| id.to_str().map(str::to_owned))
            .ok_or_else(|| invalid("저장소의 경로를 적을 수 없음"))?;
        Ok(Self { dir, repo })
    }

    pub fn mode(&self) -> Result<Mode, Failure> {
        let modes: Option<Modes> = self.read(MODES)?;
        match modes.as_ref().and_then(|m| m.repos.get(&self.repo)) {
            Some(name) => Mode::parse(name),
            None => Ok(Mode::Off),
        }
    }

    pub fn set_mode(&self, mode: Mode) -> Result<(), Failure> {
        let _lock = self.lock()?;
        let mut modes = self.read(MODES)?.unwrap_or(Modes {
            v: 1,
            repos: BTreeMap::new(),
        });
        modes.repos.insert(self.repo.clone(), mode.name().into());
        self.write(MODES, &modes)
    }

    /// 오늘의 상한에 들면 이 질문의 상한만큼 미리 잡음. 여럿이 함께 돌아도 합이 넘지 않음
    pub fn hold(&self, dollars: f64) -> Result<Held<'_>, Failure> {
        let day = today()?;
        let _lock = self.lock()?;
        let mut spent = self.spent(day)?;
        if spent.count >= DAILY_COUNT || spent.dollars + dollars > DAILY_COST + 1e-9 {
            return Err(Failure {
                code: UNDECIDED,
                message: format!(
                    "하루 상한에 닿아 답하지 않음(오늘 {}개, ${:.2}. 상한 {DAILY_COUNT}개, ${DAILY_COST:.2}). \
날은 UTC로 셈",
                    spent.count, spent.dollars
                ),
            });
        }
        spent.count += 1;
        spent.dollars += dollars;
        self.write(SPENT, &spent)?;
        Ok(Held {
            limits: self,
            day: spent.day,
            dollars,
        })
    }

    /// 오늘 쓴 것. 날이 바뀌었으면 0부터. 시계가 뒤로 가면 앞의 것을 이어 셈
    fn spent(&self, day: u64) -> Result<Spent, Failure> {
        let spent = self.read::<Spent>(SPENT)?;
        if spent.as_ref().is_some_and(|s| s.dollars < 0.0) {
            return Err(invalid(format!("{SPENT}의 값이 이상함")));
        }
        Ok(spent.filter(|s| s.day >= day).unwrap_or(Spent {
            v: 1,
            day,
            count: 0,
            dollars: 0.0,
        }))
    }

    /// 폴더를 만들고 다른 `askt`가 끝낼 때까지 기다림. 돌려준 것을 버리면 풀림
    pub fn lock(&self) -> Result<File, Failure> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|e| stuck("설정 폴더를 만들지 못함", &e))?;
        self.check_dir()?;
        let dir = File::open(&self.dir).map_err(|e| stuck("설정 폴더를 열지 못함", &e))?;
        dir.lock()
            .map_err(|e| stuck("설정 폴더를 잠그지 못함", &e))?;
        Ok(dir)
    }

    /// 남이 파일을 바꿔 놓을 수 있는 폴더는 쓰지 않음
    fn check_dir(&self) -> Result<(), Failure> {
        let meta = self
            .dir
            .symlink_metadata()
            .map_err(|e| stuck("설정 폴더를 보지 못함", &e))?;
        if !meta.is_dir() {
            return Err(invalid("설정 폴더가 링크이거나 폴더가 아님"));
        }
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(invalid(format!(
                "설정 폴더를 남이 고칠 수 있음. `chmod 700 {}`",
                self.dir.display()
            )));
        }
        Ok(())
    }

    /// 나만 읽는 일반 파일이고 아는 모양일 때만 읽음. 없으면 `None`
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Failure> {
        let path = self.dir.join(name);
        if !is_plain(&path)? {
            return Ok(None);
        }
        self.check_dir()?;
        let unread = |e: std::io::Error| stuck(&format!("{name}을 읽지 못함"), &e);
        let file = File::open(&path).map_err(unread)?;
        if file.metadata().map_err(unread)?.permissions().mode() & 0o077 != 0 {
            return Err(invalid(format!(
                "{name}을 남이 읽을 수 있음. `chmod 600 {}`",
                path.display()
            )));
        }
        let mut text = String::new();
        file.take(MAX_FILE)
            .read_to_string(&mut text)
            .map_err(unread)?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .filter(|v| v["v"] == 1)
            .and_then(|v| serde_json::from_value(v).ok())
            .map(Some)
            .ok_or_else(|| invalid(format!("{}의 모양을 모름. 고치거나 지움", path.display())))
    }

    /// 새 파일을 만들어 바꿔 넣음. 쓰다 멈춰도 앞의 것이 남음. 잠근 채로 부름
    pub fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), Failure> {
        let path = self.dir.join(name);
        is_plain(&path)?;
        let text = written(value)?;
        let new = self.dir.join(format!(".{name}.{}", std::process::id()));
        let saved = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&new, &path));
        saved.map_err(|e| {
            let _ = std::fs::remove_file(&new);
            stuck(&format!("{name}을 쓰지 못함"), &e)
        })
    }
}

impl Held<'_> {
    /// 잡아 둔 돈을 쓴 돈으로 바꿈. 얼마를 썼는지 모르면 잡아 둔 만큼. 오늘 쓴 돈을 돌려줌
    pub fn settle(self, used: Option<f64>) -> Result<f64, Failure> {
        let _lock = self.limits.lock()?;
        let mut spent = self.limits.spent(self.day)?;
        // 도는 사이에 날이 바뀌었으면 앞날의 것은 이미 버려짐
        if spent.day == self.day
            && let Some(used) = used
        {
            spent.dollars = (spent.dollars - self.dollars + used).max(0.0);
            self.limits.write(SPENT, &spent)?;
        }
        Ok(spent.dollars)
    }
}

/// 파일에 적는 글
fn written<T: Serialize>(value: &T) -> Result<String, Failure> {
    serde_json::to_string_pretty(value).map_err(|e| invalid(e.to_string()))
}

/// 적어도 다시 읽을 수 있는 크기인지
pub fn fits<T: Serialize>(value: &T) -> Result<bool, Failure> {
    Ok(written(value)?.len() as u64 <= MAX_FILE)
}

/// 링크가 아닌 일반 파일이 있는지. 링크나 다른 것이면 오류
fn is_plain(path: &Path) -> Result<bool, Failure> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(invalid(format!(
            "{}이 링크이거나 일반 파일이 아니라 쓰지 않음",
            path.display()
        ))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(stuck("설정을 보지 못함", &e)),
    }
}

fn today() -> Result<u64, Failure> {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid("컴퓨터의 시계가 1970년보다 앞임"))?;
    Ok(since.as_secs() / 86_400)
}
