//! 근거 커밋부터 지금까지 파일이 거친 길

use crate::git::{CommitId, Error, Session};

/// 한 커밋에서 따라가던 파일에 일어난 일
pub(crate) struct Step {
    pub commit: String,
    /// 지웠으면 `None`
    pub after: Option<String>,
    /// 첫 부모에서와 이 커밋에서의 blob. 일반 파일이 아니면 `None`
    pub old: Option<String>,
    pub new: Option<String>,
}

/// `--raw`의 `옛모드 새모드 옛blob 새blob 상태`
struct Raw {
    old: Option<String>,
    new: Option<String>,
    status: String,
}

impl Raw {
    fn parse(meta: &str) -> Self {
        let mut meta = meta.split(' ');
        let (old_mode, new_mode) = (meta.next(), meta.next());
        let (old, new) = (meta.next(), meta.next());
        let file = |mode: Option<&str>, id: Option<&str>| {
            matches!(mode, Some("100644" | "100755"))
                .then(|| id.map(str::to_owned))
                .flatten()
        };
        Self {
            old: file(old_mode, old),
            new: file(new_mode, new),
            status: meta.next().unwrap_or_default().to_owned(),
        }
    }
}

/// 커밋 하나가 파일 하나에 한 일
pub(crate) struct Change {
    pub commit: String,
    /// 부모가 있음
    pub parent: bool,
    /// 첫 부모에서와 이 커밋에서의 blob. 일반 파일이 아니면 `None`
    pub old: Option<String>,
    pub new: Option<String>,
}

/// `from`의 본선에서 `path`를 바꾼 커밋. 새것부터 `limit`개까지.
///
/// git을 한 번만 부름. 커밋마다 파일을 따로 찾지 않아도 됨
pub(crate) fn changes(
    repo: &Session,
    from: &str,
    path: &str,
    limit: usize,
) -> Result<Vec<Change>, Error> {
    let count = format!("--max-count={limit}");
    let out = repo.run(&[
        "log",
        "--first-parent",
        "--diff-merges=first-parent",
        "--no-renames",
        "--format=%x01%H %P",
        "--raw",
        "--no-abbrev",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "-O/dev/null",
        &count,
        "--end-of-options",
        from,
        "--",
        path,
    ])?;
    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    let mut changes: Vec<Change> = Vec::new();
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Some(head) = token.strip_prefix('\u{1}') {
            let mut hashes = head.split_whitespace();
            changes.push(Change {
                commit: hashes.next().unwrap_or_default().to_owned(),
                parent: hashes.next().is_some(),
                old: None,
                new: None,
            });
        } else if let Some(meta) = token.strip_prefix(':') {
            let Some(at) = tokens.next() else { break };
            let Some(change) = changes.last_mut() else {
                continue;
            };
            // 폴더였던 때의 아래 파일은 이 파일이 아님
            if *at != *path {
                continue;
            }
            let raw = Raw::parse(meta);
            (change.old, change.new) = (raw.old, raw.new);
        }
    }
    Ok(changes)
}

/// `commit`이 다른 이름의 파일을 `path`로 옮겼으면 옛 이름
pub(crate) fn renamed_from(
    repo: &Session,
    commit: &str,
    path: &str,
) -> Result<Option<String>, Error> {
    let parent = format!("{commit}^");
    let out = repo.run(&[
        "diff-tree",
        "-r",
        "-z",
        "-M",
        "--name-status",
        "--no-ext-diff",
        "--no-textconv",
        "--end-of-options",
        &parent,
        commit,
    ])?;
    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    while let Some(status) = tokens.next() {
        let Some(old) = tokens.next() else { break };
        if status.starts_with('R') || status.starts_with('C') {
            let Some(new) = tokens.next() else { break };
            if status.starts_with('R') && *new == *path {
                return Ok(Some(old.into_owned()));
            }
        }
    }
    Ok(None)
}

/// `path`를 `from`부터 `to`까지 이름 바꿈을 따라가며 모음. 오래된 것부터
pub(crate) fn follow(
    repo: &Session,
    from: &CommitId,
    to: &CommitId,
    path: &str,
) -> Result<Vec<Step>, Error> {
    // 뒤의 커밋이 없음
    if from == to {
        repo.check_time()?;
        return Ok(Vec::new());
    }
    let range = format!("{}..{}", from.as_str(), to.as_str());
    let out = repo.run(&[
        "log",
        "--first-parent",
        "--diff-merges=first-parent",
        "--reverse",
        "-z",
        "--format=%x01%H",
        "-M",
        "--raw",
        "--no-abbrev",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "--no-relative",
        "-O/dev/null",
        "--end-of-options",
        &range,
    ])?;

    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    let mut steps = Vec::new();
    let mut current = Some(path.to_owned());
    let mut commit = String::new();
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Some(hash) = token.strip_prefix('\u{1}') {
            commit = hash.to_owned();
            continue;
        }
        let Some(meta) = token.strip_prefix(':') else {
            continue;
        };
        let raw = Raw::parse(meta);
        let status = |s: char| raw.status.starts_with(s);
        let renames = status('R') || status('C');
        let Some(old) = tokens.next() else { break };
        let new = if renames {
            tokens.next()
        } else {
            Some(old.clone())
        };
        let Some(new) = new else { break };
        match &current {
            Some(c) if *c == old && !status('C') => {
                let after = (!status('D')).then(|| new.into_owned());
                steps.push(Step {
                    commit: commit.clone(),
                    after: after.clone(),
                    old: raw.old,
                    new: raw.new,
                });
                current = after;
            }
            // 지운 뒤 같은 이름이 다시 생기면 그 파일을 이어서 봄
            None if status('A') && *new == *path => current = Some(path.to_owned()),
            _ => {}
        }
    }
    Ok(steps)
}
