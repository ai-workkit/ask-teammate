//! 근거 커밋부터 지금까지 파일이 거친 길

use crate::git::{CommitId, Error, Session};

/// 한 커밋에서 따라가던 파일에 일어난 일
pub(crate) struct Step {
    pub commit: String,
    pub before: String,
    /// 지웠으면 `None`
    pub after: Option<String>,
}

/// `path`를 `from`부터 `to`까지 이름 바꿈을 따라가며 모음. 오래된 것부터
pub(crate) fn follow(
    repo: &Session,
    from: &CommitId,
    to: &CommitId,
    path: &str,
) -> Result<Vec<Step>, Error> {
    let range = format!("{}..{}", from.as_str(), to.as_str());
    let out = repo.run(&[
        "log",
        "--first-parent",
        "--diff-merges=first-parent",
        "--reverse",
        "-z",
        "--format=%x01%H",
        "-M",
        "--name-status",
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
        if token.is_empty() {
            continue;
        }
        let renames = token.starts_with('R') || token.starts_with('C');
        let Some(old) = tokens.next() else { break };
        let new = if renames {
            tokens.next()
        } else {
            Some(old.clone())
        };
        let Some(new) = new else { break };
        match &current {
            Some(c) if *c == old && !token.starts_with('C') => {
                let after = (!token.starts_with('D')).then(|| new.into_owned());
                steps.push(Step {
                    commit: commit.clone(),
                    before: c.clone(),
                    after: after.clone(),
                });
                current = after;
            }
            // 지운 뒤 같은 이름이 다시 생기면 그 파일을 이어서 봄
            None if token.starts_with('A') && *new == *path => current = Some(path.to_owned()),
            _ => {}
        }
    }
    Ok(steps)
}
