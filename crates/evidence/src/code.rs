//! 코드 근거 판정. docs/05-기술-설계.md 「낡은 근거 판정」 1~4

use crate::enclosing::{Enclosing, enclosing};
use crate::git::{Blob, CommitId, Error, Repo, Session, is_repo_path};
use crate::history::{Change, Step, changes, follow, renamed_from};
use askt_proto::{EvidenceState, Location};
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// 근거로 삼는 줄의 수 상한(시작값)
const MAX_LINES: u32 = 200;
/// `changed_by`와 근거 줄을 넣은 커밋을 찾을 때 파일을 다시 읽는 커밋 수 상한
const MAX_STEPS: usize = 200;
/// 근거 줄을 넣은 커밋을 찾을 때 처음에 한 번에 읽는 커밋 수. 못 찾으면 갑절씩 늘림
const FIRST_READ: usize = 4;
/// 대신 삼을 커밋을 찾는 데 근거 하나가 쓰는 시간(시작값)
const ANCHOR_TIME: Duration = Duration::from_secs(5);
/// 판정 한 번에서 모든 근거가 합쳐 쓰는 시간(시작값)
const ANCHOR_TOTAL: Duration = Duration::from_secs(30);

/// 판정 한 번에서 근거들이 함께 쓰는 것: 대신 삼을 커밋을 찾는 남은 시간과 읽어 둔 파일.
///
/// 찾기가 오래 걸려도 근거의 줄을 판정할 시간이 남게 함. 다 쓰면 그 뒤의 근거는 찾지 않음
pub struct Anchors {
    left: Duration,
    /// blob id마다의 내용. 읽는 바이트의 상한까지만 둠
    blobs: HashMap<String, Vec<u8>>,
    held: u64,
}

impl Anchors {
    pub fn new(total: Duration) -> Self {
        Self {
            left: total,
            blobs: HashMap::new(),
            held: 0,
        }
    }

    /// blob에 `snippet`이 있는 곳의 수. 두었다 쓰는 내용도 읽은 것으로 셈
    fn count(&mut self, repo: &Session, id: &str, snippet: &[&[u8]]) -> Result<usize, Error> {
        if let Some(content) = self.blobs.get(id) {
            repo.charge(content.len() as u64)?;
            return Ok(matches(repo, content, snippet)?.len());
        }
        let content = repo.run(&["cat-file", "blob", id])?;
        let size = content.len() as u64;
        if size > repo.limits().file_bytes {
            return Err(Error::OutputTooLarge);
        }
        let found = matches(repo, &content, snippet)?.len();
        self.hold(repo, id.to_owned(), content);
        Ok(found)
    }

    fn hold(&mut self, repo: &Session, id: String, content: Vec<u8>) {
        let size = content.len() as u64;
        if self.held + size <= repo.limits().total_bytes {
            self.held += size;
            self.blobs.insert(id, content);
        }
    }

    /// 아직 두지 않은 blob을 한 번에 읽어 `snippet`이 있는 곳의 수를 `counted`에 담음
    fn count_ahead(
        &mut self,
        repo: &Session,
        changes: &[Change],
        snippet: &[&[u8]],
        counted: &mut HashMap<String, usize>,
    ) -> Result<(), Error> {
        let ids: BTreeSet<&str> = changes
            .iter()
            .flat_map(|c| [&c.old, &c.new])
            .filter_map(|id| id.as_deref())
            .filter(|id| !counted.contains_key(*id) && !self.blobs.contains_key(*id))
            .collect();
        let blobs = match repo.blobs(&ids.into_iter().collect::<Vec<_>>()) {
            // 앞의 몇 개만으로 정해질 수 있어, 묶음이 크면 하나씩 읽음
            Err(Error::OutputTooLarge) => return Ok(()),
            blobs => blobs?,
        };
        for (id, content) in blobs {
            counted.insert(id.clone(), matches(repo, &content, snippet)?.len());
            self.hold(repo, id, content);
        }
        Ok(())
    }
}

impl Default for Anchors {
    fn default() -> Self {
        Self::new(ANCHOR_TOTAL)
    }
}

/// 기록에 적힌 코드 근거. 모든 값이 믿지 못할 입력
#[derive(Debug, Clone)]
pub struct CodeRef {
    pub commit: String,
    pub path: String,
    /// 처음과 끝 줄(1부터, 끝 포함)
    pub lines: [u32; 2],
    /// 기록할 때의 줄 글
    pub text: Option<String>,
}

/// 판정하지 못한 까닭
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unverifiable {
    BadPath,
    BadCommit,
    BadLines,
    /// 근거 커밋이 이 저장소에 없음
    CommitMissing,
    /// 근거 커밋에 그 파일이 없음
    NotAtCommit,
    /// 기록한 글이 근거 커밋의 줄과 다름
    TextMismatch,
    /// 빈 줄만 가리킴
    Blank,
    /// 시간이나 크기 상한에 닿아 판정을 끝내지 못함
    Limit,
    /// 기본 브랜치에 들어가지 않은 커밋
    NotOnTarget,
}

/// 근거 커밋이 기본 브랜치에 없을 때 대신 삼은 자리. 둘 다 전체 해시
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// 근거 커밋
    pub read: String,
    /// 같은 줄이 있는 기본 브랜치의 커밋. `read`와의 차이도 읽을 관련 변경
    pub merged: String,
}

#[derive(Debug, Clone)]
pub struct CodeCheck {
    pub state: EvidenceState,
    pub reason: Option<Unverifiable>,
    /// 근거 커밋이 이 저장소에 있음
    pub commit_found: bool,
    /// 근거 커밋이 견준 커밋의 조상임
    pub on_target: bool,
    /// 파일이나 줄 번호가 달라진 곳
    pub moved_to: Option<Location>,
    /// 근거 줄을 없애거나 바꾼 커밋
    pub changed_by: Vec<String>,
    /// 판정에 쓴 줄. 반대 증거를 찾을 이름이 여기서 나옴
    pub cited: Vec<String>,
    /// 근거 줄을 감싼 정의의 이름. 이것도 반대 증거를 찾는 데 씀
    pub(crate) enclosing: Enclosing,
    /// 근거 커밋은 기본 브랜치에 없지만 같은 줄을 기본 브랜치에서 하나로 짚었음
    pub anchor: Option<Anchor>,
}

impl CodeCheck {
    fn new(state: EvidenceState) -> Self {
        Self {
            state,
            reason: None,
            commit_found: false,
            on_target: false,
            moved_to: None,
            changed_by: Vec::new(),
            cited: Vec::new(),
            enclosing: Enclosing::default(),
            anchor: None,
        }
    }

    fn unverifiable(reason: Unverifiable) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(EvidenceState::Unverifiable)
        }
    }
}

/// 줄 끝 공백만 버리고 줄로 나눔
fn lines(content: &[u8]) -> Vec<&[u8]> {
    let content = content.strip_suffix(b"\n").unwrap_or(content);
    content
        .split(|b| *b == b'\n')
        .map(<[u8]>::trim_ascii_end)
        .collect()
}

/// `snippet`이 이어져 나타나는 첫 줄 번호(1부터). 줄 단위 KMP라 파일 크기에 비례함
fn matches(repo: &Session, content: &[u8], snippet: &[&[u8]]) -> Result<Vec<u32>, Error> {
    // back[i]: snippet[..=i]의 앞이자 뒤인 가장 긴 부분의 길이
    let mut back = vec![0; snippet.len()];
    let mut k = 0;
    for i in 1..snippet.len() {
        while k > 0 && snippet[i] != snippet[k] {
            k = back[k - 1];
        }
        if snippet[i] == snippet[k] {
            k += 1;
        }
        back[i] = k;
    }

    let mut out = Vec::new();
    let mut k = 0;
    for (i, line) in lines(content).into_iter().enumerate() {
        if i % 4096 == 0 {
            repo.check_time()?;
        }
        while k > 0 && snippet[k] != line {
            k = back[k - 1];
        }
        if snippet[k] == line {
            k += 1;
        }
        if k == snippet.len() {
            out.push((i + 2 - k) as u32);
            k = back[k - 1];
        }
    }
    Ok(out)
}

/// `r`이 `target`에서도 맞는지 판정함
pub fn check_code(repo: &Repo, target: &CommitId, r: &CodeRef) -> Result<CodeCheck, Error> {
    check_code_with(repo, target, r, &mut Anchors::default())
}

/// 여러 근거를 판정할 때. `anchors`를 함께 쓰면 같은 파일을 다시 읽지 않고,
/// 대신 삼을 커밋을 찾는 시간이 모두 합쳐 상한을 넘지 않음
pub fn check_code_with(
    repo: &Repo,
    target: &CommitId,
    r: &CodeRef,
    anchors: &mut Anchors,
) -> Result<CodeCheck, Error> {
    match judge(&repo.session(), target, r, anchors) {
        Err(Error::OutputTooLarge | Error::Timeout) => {
            Ok(CodeCheck::unverifiable(Unverifiable::Limit))
        }
        other => other,
    }
}

fn judge(
    repo: &Session,
    target: &CommitId,
    r: &CodeRef,
    anchors: &mut Anchors,
) -> Result<CodeCheck, Error> {
    use Unverifiable as U;

    if !is_repo_path(&r.path) {
        return Ok(CodeCheck::unverifiable(U::BadPath));
    }
    if !crate::git::is_hash(&r.commit) {
        return Ok(CodeCheck::unverifiable(U::BadCommit));
    }
    let [first, last] = r.lines;
    if first == 0 || last < first || last - first >= MAX_LINES {
        return Ok(CodeCheck::unverifiable(U::BadLines));
    }
    let count = (last - first + 1) as usize;
    if r.text
        .as_ref()
        .is_some_and(|t| t.len() as u64 > repo.limits().file_bytes)
    {
        return Ok(CodeCheck::unverifiable(U::Limit));
    }
    let recorded = r.text.as_ref().map(|t| lines(t.as_bytes()));

    // 1. 근거 커밋을 찾음. 있으면 그 커밋의 줄이 기준
    let commit = repo.resolve_near(&r.commit, target)?;
    let original: Option<Blob> = match &commit {
        Some(c) => match repo.file(c.as_str(), &r.path)? {
            Some(blob) => Some(blob),
            None => return Ok(CodeCheck::unverifiable(U::NotAtCommit)),
        },
        None => None,
    };
    let snippet: Vec<&[u8]> = match &original {
        Some(blob) => {
            let all = lines(&blob.content);
            let Some(cited) = all.get(first as usize - 1..last as usize) else {
                return Ok(CodeCheck::unverifiable(U::BadLines));
            };
            if recorded.as_deref().is_some_and(|t| t != cited) {
                return Ok(CodeCheck::unverifiable(U::TextMismatch));
            }
            cited.to_vec()
        }
        None => match &recorded {
            Some(t) if t.len() == count => t.clone(),
            _ => return Ok(CodeCheck::unverifiable(U::CommitMissing)),
        },
    };
    if snippet.iter().all(|l| l.is_empty()) {
        return Ok(CodeCheck::unverifiable(U::Blank));
    }

    // 2. 그 경로가 지금 있는지 보고, 이름 바꿈을 따라감
    let steps = match &commit {
        Some(c) => follow(repo, c, target, &r.path)?,
        None => Vec::new(),
    };
    let followed = match steps.last() {
        Some(step) => step.after.clone(),
        None => Some(r.path.clone()),
    };
    let mut candidates = vec![r.path.clone()];
    candidates.extend(followed.clone().filter(|p| *p != r.path));

    // 3. 글자 그대로 이어져 있는 곳. 원래 경로에 있으면 그곳을, 없으면 따라간 곳을 봄
    let mut found = None;
    let mut found_content = Vec::new();
    let mut exists = false;
    for path in candidates.iter() {
        let blob = match &original {
            // 지금 커밋에서 읽은 근거. 둔 내용도 읽은 것으로 셈
            Some(o) if commit.as_ref() == Some(target) && *path == r.path => {
                repo.charge(o.content.len() as u64)?;
                Some(o.clone())
            }
            _ => repo.file(target.as_str(), path)?,
        };
        let Some(blob) = blob else {
            continue;
        };
        exists = true;
        let at = matches(repo, &blob.content, &snippet)?;
        if !at.is_empty() {
            let same_blob = original.as_ref().is_some_and(|o| o.id == blob.id);
            found = Some((path.clone(), at, same_blob));
            found_content = blob.content;
            if same_blob {
                break;
            }
            // 옛 이름에 다른 파일이 생겼으면 따라간 곳이 이김
            if followed.as_deref() == Some(path.as_str()) {
                break;
            }
        }
    }

    // 근거 커밋에서 감싼 정의. 뒤에 함수 이름이 바뀌었을 수 있어 지금 자리의 것도 더함
    let mut around = Enclosing::default();
    if let Some(blob) = &original {
        let all = lines(&blob.content);
        around.add(enclosing(
            &all,
            first as usize - 1,
            last as usize - 1,
            || repo.check_time(),
        )?);
    }

    // 근거 커밋과 지금 파일 모두에서 줄이 한 곳일 때의 지금 경로
    let mut single = None;
    let mut check = match found {
        Some((path, at, same_blob)) => {
            let twins = match &original {
                Some(o) => matches(repo, &o.content, &snippet)?.len(),
                None => 1,
            };
            let line = if same_blob && at.contains(&first) {
                Some(first)
            } else if at.len() == 1 && twins == 1 {
                Some(at[0])
            } else {
                None
            };
            if at.len() == 1 && twins == 1 {
                single = Some(path.clone());
            }
            match line {
                Some(line) => {
                    let start = line as usize - 1;
                    let now = lines(&found_content);
                    around.add(enclosing(&now, start, start + count - 1, || {
                        repo.check_time()
                    })?);
                    let mut check = CodeCheck::new(EvidenceState::Same);
                    check.moved_to = (path != r.path || line != first).then(|| Location {
                        path,
                        lines: [line, line + count as u32 - 1],
                        extra: Default::default(),
                    });
                    check
                }
                None => CodeCheck::new(EvidenceState::Ambiguous),
            }
        }
        // 4. 없으면 바뀌었거나 사라진 것
        None if commit.is_none() => CodeCheck::unverifiable(U::CommitMissing),
        None => {
            let mut check = CodeCheck::new(if exists {
                EvidenceState::Changed
            } else {
                EvidenceState::Gone
            });
            check.changed_by = changed_by(repo, &steps, &snippet)?;
            check
        }
    };
    check.cited = snippet
        .iter()
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect();
    check.enclosing = around;
    if let Some(c) = &commit {
        check.commit_found = true;
        check.on_target = repo.is_ancestor(c, target)?;
        if !check.on_target
            && let Some(path) = single
        {
            // 못 정하면 그대로 낮게 둠. 상한에 닿아도 줄의 판정은 남김
            let started = Instant::now();
            let limited = repo.within(ANCHOR_TIME.min(anchors.left));
            let found = anchor(&limited, anchors, c, target, &r.path, &path, &snippet);
            anchors.left = anchors.left.saturating_sub(started.elapsed());
            check.anchor = match found {
                Ok(anchor) => anchor,
                Err(Error::OutputTooLarge | Error::Timeout | Error::Git(_)) => None,
                Err(e) => return Err(e),
            };
        }
    }
    Ok(check)
}

/// `commit`의 `path`에 `snippet`이 있는 곳의 수
fn count(repo: &Session, commit: &str, path: &str, snippet: &[&[u8]]) -> Result<usize, Error> {
    match repo.file(commit, path)? {
        Some(b) => Ok(matches(repo, &b.content, snippet)?.len()),
        None => Ok(0),
    }
}

/// squash처럼 근거 커밋 `read`가 기본 브랜치에 없을 때 대신 삼을 커밋.
///
/// 기본 브랜치에 그 줄을 넣은 커밋을 고름. 근거 커밋이 갈라지기 전에 이미 있던 줄이면
/// 갈라진 자리를 고름. 어느 것이든 `read`와의 차이와 그 뒤의 커밋을 함께 살펴야 함
fn anchor(
    repo: &Session,
    anchors: &mut Anchors,
    read: &CommitId,
    target: &CommitId,
    old_path: &str,
    path: &str,
    snippet: &[&[u8]],
) -> Result<Option<Anchor>, Error> {
    // 잘린 이력에서는 넣은 커밋처럼 보이는 것이 잘린 자리일 수 있음
    if repo.is_shallow()? {
        return Ok(None);
    }
    // 이어지지 않은 이력이거나 갈라진 자리가 여럿이면 정하지 않음
    let Some(base) = repo.merge_base(read, target)? else {
        return Ok(None);
    };
    let Some(put) = put_in(repo, anchors, target, path, snippet)? else {
        return Ok(None);
    };
    let Some(put) = repo.resolve_commit(&put)? else {
        return Ok(None);
    };
    let merged = if repo.is_ancestor(&put, read)? {
        if count(repo, base.as_str(), old_path, snippet)? != 1 {
            return Ok(None);
        }
        base
    } else {
        put
    };
    Ok(Some(Anchor {
        read: read.as_str().to_owned(),
        merged: merged.as_str().to_owned(),
    }))
}

/// `target`의 본선에서 `snippet`을 마지막으로 넣은 커밋.
///
/// 그 뒤로 지금까지 늘 한 곳이어야 함. 두 곳이 된 적이 있으면 지금 남은 것이 어느 것인지
/// 알 수 없어 `None`
fn put_in(
    repo: &Session,
    anchors: &mut Anchors,
    target: &CommitId,
    path: &str,
    snippet: &[&[u8]],
) -> Result<Option<String>, Error> {
    let mut path = path.to_owned();
    let mut tip = target.as_str().to_owned();
    let mut left = MAX_STEPS;
    // 이웃한 커밋은 blob을 나눠 가져 한 번만 셈
    let mut counted: HashMap<String, usize> = HashMap::new();
    loop {
        let list = changes(repo, &tip, &path, left)?;
        let (mut read, mut next) = (0, FIRST_READ);
        let mut renamed = None;
        for (i, change) in list.iter().enumerate() {
            left -= 1;
            if i == read {
                read = list.len().min(i + next);
                next *= 2;
                anchors.count_ahead(repo, &list[i..read], snippet, &mut counted)?;
            }
            let mut count_of = |id: &Option<String>| -> Result<usize, Error> {
                let Some(id) = id else { return Ok(0) };
                if let Some(n) = counted.get(id) {
                    return Ok(*n);
                }
                let n = anchors.count(repo, id, snippet)?;
                counted.insert(id.clone(), n);
                Ok(n)
            };
            if count_of(&change.new)? != 1 {
                return Ok(None);
            }
            // 첫 커밋
            if !change.parent {
                return Ok(Some(change.commit.clone()));
            }
            let parent = format!("{}^", change.commit);
            match count_of(&change.old)? {
                1 => continue,
                0 if change.old.is_none() => match renamed_from(repo, &change.commit, &path)? {
                    Some(old) => match count(repo, &parent, &old, snippet)? {
                        0 => return Ok(Some(change.commit.clone())),
                        1 => {
                            renamed = Some((parent, old));
                            break;
                        }
                        _ => return Ok(None),
                    },
                    None => return Ok(Some(change.commit.clone())),
                },
                0 => return Ok(Some(change.commit.clone())),
                _ => return Ok(None),
            }
        }
        match renamed {
            Some((parent, old)) if left > 0 => (tip, path) = (parent, old),
            _ => return Ok(None),
        }
    }
}

/// 근거 줄의 수를 줄인 커밋. 못 찾으면 파일을 건드린 커밋 모두
fn changed_by(repo: &Session, steps: &[Step], snippet: &[&[u8]]) -> Result<Vec<String>, Error> {
    let steps = &steps[steps.len().saturating_sub(MAX_STEPS)..];
    // 이웃한 커밋은 blob을 나눠 가져 한 번만 읽고 셈
    let ids: BTreeSet<&str> = steps
        .iter()
        .flat_map(|s| [&s.old, &s.new])
        .filter_map(|id| id.as_deref())
        .collect();
    let mut counts = HashMap::new();
    for (id, content) in repo.blobs(&ids.into_iter().collect::<Vec<_>>())? {
        counts.insert(id, matches(repo, &content, snippet)?.len());
    }
    let count = |id: &Option<String>| id.as_ref().and_then(|id| counts.get(id)).copied();
    let mut out: Vec<String> = steps
        .iter()
        .filter(|s| count(&s.new).unwrap_or(0) < count(&s.old).unwrap_or(0))
        .map(|s| s.commit.clone())
        .collect();
    if out.is_empty() {
        out = steps.iter().map(|s| s.commit.clone()).collect();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Limits;
    use crate::related::History;
    use crate::support::Fixture;
    use std::process::Command;

    fn line_two(commit: &str) -> CodeRef {
        CodeRef {
            commit: commit.to_owned(),
            path: "a".into(),
            lines: [2, 2],
            text: None,
        }
    }

    /// 프로세스를 띄우는 시간은 컴퓨터가 바쁠수록 늘어, 커밋마다 띄우면 상한에 닿음
    #[test]
    fn a_long_history_does_not_start_git_for_every_commit() {
        let calls = |steps: usize| {
            let f = Fixture::new();
            let contents: Vec<_> = (0..=steps)
                .map(|i| format!("keep\nvalue = {i}\n"))
                .collect();
            let first = f.versions("a", &contents);
            let repo = Repo::open(&f.path()).unwrap();
            let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
            repo.calls.set(0);
            let got = check_code(&repo, &target, &line_two(&first)).unwrap();
            assert_eq!(got.state, EvidenceState::Changed);
            // `value = 0`을 없앤 것은 바로 다음 커밋 하나
            assert_eq!(got.changed_by.len(), 1);
            repo.calls.get()
        };
        let (short, long) = (calls(3), calls(40));
        assert_eq!(short, long);
        assert!(long <= 10, "{long}");
    }

    /// 줄을 넣은 커밋이 파일의 이력에서 멀어도 커밋마다 띄우지 않음
    #[test]
    fn an_old_line_is_traced_without_starting_git_for_every_commit() {
        let calls = |steps: usize| {
            let f = Fixture::new();
            let mut contents = vec!["keep\n".to_owned()];
            contents.extend((0..steps).map(|i| format!("keep\nvalue = 0\nend = {i}\n")));
            f.versions("a", &contents);
            let repo = Repo::open(&f.path()).unwrap();
            let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
            let session = repo.session();
            repo.calls.set(0);
            let put = put_in(
                &session,
                &mut Anchors::default(),
                &target,
                "a",
                &[b"value = 0"],
            )
            .unwrap()
            .unwrap();
            let calls = repo.calls.get();
            let at = session.resolve_commit(&put).unwrap().unwrap();
            assert_eq!(
                count(&session, at.as_str(), "a", &[b"value = 0"]).unwrap(),
                1
            );
            let before = format!("{put}^");
            assert_eq!(count(&session, &before, "a", &[b"value = 0"]).unwrap(), 0);
            calls
        };
        // 이력을 읽는 한 번과, 갑절씩 묶어 읽는 내용
        assert_eq!(calls(2), 2);
        let long = calls(40);
        assert!(long <= 6, "{long}");
    }

    fn limited(f: &Fixture, limits: Limits) -> Repo {
        Repo::open(&f.path()).unwrap().with_limits(limits)
    }

    /// 묶어 읽다가 상한을 넘어도, 앞의 판만으로 정해지면 찾음
    #[test]
    fn versions_that_are_not_needed_do_not_use_up_the_limit() {
        let f = Fixture::new();
        let mut contents: Vec<_> = (0..4)
            .map(|i| format!("{i}{}\n", "x".repeat(2000)))
            .collect();
        contents.push("value = 0\n".to_owned());
        f.versions("a", &contents);
        let total_bytes = 6000;
        let repo = limited(
            &f,
            Limits {
                total_bytes,
                ..Limits::default()
            },
        );
        let target = repo.resolve_commit(&f.head()).unwrap().unwrap();
        let put = put_in(
            &repo.session(),
            &mut Anchors::default(),
            &target,
            "a",
            &[b"value = 0"],
        );
        assert_eq!(put.unwrap().as_deref(), Some(target.as_str()));
    }

    /// 다시 읽지 않은 지금 파일도 읽은 양으로 셈
    #[test]
    fn a_file_read_once_is_counted_for_both_uses() {
        let f = Fixture::new();
        f.versions("a", &[format!("keep\nvalue = 0\n{}\n", "x".repeat(3000))]);
        let head = f.head();
        let state = |total_bytes| {
            let repo = limited(
                &f,
                Limits {
                    total_bytes,
                    ..Limits::default()
                },
            );
            let target = repo.resolve_commit(&head).unwrap().unwrap();
            check_code(&repo, &target, &line_two(&head)).unwrap().state
        };
        assert_eq!(state(5000), EvidenceState::Unverifiable);
        assert_eq!(state(7000), EvidenceState::Same);
    }

    /// 지금 커밋에서 읽은 근거는 뒤의 이력이 없음. 답이 정해진 것을 git에 묻지 않음
    #[test]
    fn evidence_read_at_the_target_starts_git_only_to_read_it() {
        let f = Fixture::new();
        let contents = ["keep\nvalue = 0\n", "keep\nvalue = 1\n"].map(str::to_owned);
        f.versions("a", &contents);
        let last = f.head();
        let repo = Repo::open(&f.path()).unwrap();
        let target = repo.resolve_commit(&last).unwrap().unwrap();
        repo.calls.set(0);
        let r = line_two(&last);
        let check = check_code(&repo, &target, &r).unwrap();
        assert_eq!(check.state, EvidenceState::Same);
        assert!(check.on_target && check.commit_found && check.moved_to.is_none());
        let mut history = History::new(target);
        let got = history
            .related_to_claim(&repo, "value는 1", &[(&r, &check)])
            .unwrap();
        assert!(got.complete && got.related.is_empty());
        // 파일의 항목과 내용, 잘린 이력인지
        assert_eq!(repo.calls.get(), 3);
    }

    /// 같은 파일의 근거들은 파일의 판마다 한 번만 읽음
    #[test]
    fn evidence_in_one_file_reads_each_version_once() {
        let dir = std::env::temp_dir().join(format!("askt-anchors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let commit = |content: &str, message: &str| {
            std::fs::write(dir.join("a"), content).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-qm", message, "--allow-empty"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q", "-b", "main"]);
        commit("x\n", "처음");
        git(&["switch", "-q", "-c", "feat"]);
        let read = commit("first = 1\nsecond = 2\n", "가지");
        git(&["switch", "-q", "main"]);
        git(&["merge", "-q", "--squash", "feat"]);
        commit("first = 1\nsecond = 2\n", "squash");
        let target = commit("first = 1\nsecond = 2\nthird = 3\n", "뒤");

        let repo = Repo::open(&dir).unwrap();
        let target = repo.resolve_commit(&target).unwrap().unwrap();
        let mut anchors = Anchors::default();
        for line in [1, 2] {
            let r = CodeRef {
                commit: read.clone(),
                path: "a".into(),
                lines: [line, line],
                text: None,
            };
            let check = check_code_with(&repo, &target, &r, &mut anchors).unwrap();
            assert!(check.anchor.is_some(), "{line}");
            // 지금, squash, 그 앞의 판
            assert_eq!(anchors.blobs.len(), 3, "{line}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
