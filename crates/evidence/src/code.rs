//! 코드 근거 판정. docs/05-기술-설계.md 「낡은 근거 판정」 1~4

use crate::enclosing::{Enclosing, enclosing};
use crate::git::{Blob, CommitId, Error, Repo, Session, is_repo_path};
use crate::history::{Step, follow, renamed_from, touching};
use askt_proto::{EvidenceState, Location};

/// 근거로 삼는 줄의 수 상한(시작값)
const MAX_LINES: u32 = 200;
/// `changed_by`와 근거 줄을 넣은 커밋을 찾을 때 파일을 다시 읽는 커밋 수 상한
const MAX_STEPS: usize = 200;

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
    match judge(&repo.session(), target, r) {
        Err(Error::OutputTooLarge | Error::Timeout) => {
            Ok(CodeCheck::unverifiable(Unverifiable::Limit))
        }
        other => other,
    }
}

fn judge(repo: &Session, target: &CommitId, r: &CodeRef) -> Result<CodeCheck, Error> {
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
    let commit = repo.resolve_commit(&r.commit)?;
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
        let Some(blob) = repo.file(target.as_str(), path)? else {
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
            check.anchor = match anchor(repo, c, target, &r.path, &path, &snippet) {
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
    let Some(put) = put_in(repo, target, path, snippet)? else {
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
    target: &CommitId,
    path: &str,
    snippet: &[&[u8]],
) -> Result<Option<String>, Error> {
    let mut path = path.to_owned();
    let mut tip = target.as_str().to_owned();
    let mut left = MAX_STEPS;
    loop {
        let commits = touching(repo, &tip, &path, left)?;
        let mut renamed = None;
        for commit in commits {
            left -= 1;
            if count(repo, &commit, &path, snippet)? != 1 {
                return Ok(None);
            }
            let parents = repo.run(&["rev-list", "--parents", "-n", "1", &commit])?;
            // 첫 커밋
            if String::from_utf8_lossy(&parents).split_whitespace().count() < 2 {
                return Ok(Some(commit));
            }
            let parent = format!("{commit}^");
            let existed = repo.file(&parent, &path)?.is_some();
            match count(repo, &parent, &path, snippet)? {
                1 => continue,
                0 if !existed => match renamed_from(repo, &commit, &path)? {
                    Some(old) => match count(repo, &parent, &old, snippet)? {
                        0 => return Ok(Some(commit)),
                        1 => {
                            renamed = Some((parent, old));
                            break;
                        }
                        _ => return Ok(None),
                    },
                    None => return Ok(Some(commit)),
                },
                0 => return Ok(Some(commit)),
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
    let mut out = Vec::new();
    let skipped = steps.len().saturating_sub(MAX_STEPS);
    for step in &steps[skipped..] {
        let before = count(repo, &format!("{}^", step.commit), &step.before, snippet)?;
        let after = match &step.after {
            Some(path) => count(repo, &step.commit, path, snippet)?,
            None => 0,
        };
        if after < before {
            out.push(step.commit.clone());
        }
    }
    if out.is_empty() {
        out = steps[skipped..].iter().map(|s| s.commit.clone()).collect();
    }
    Ok(out)
}
