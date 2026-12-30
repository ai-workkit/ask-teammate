//! 커밋 설명과 돌린 시험 근거

use crate::Unverifiable;
use crate::git::{CommitId, Error, Repo, is_hash};
use askt_proto::EvidenceState;

#[derive(Debug, Clone)]
pub struct CommitCheck {
    pub state: EvidenceState,
    pub reason: Option<Unverifiable>,
    /// 되돌린 커밋
    pub changed_by: Vec<String>,
}

/// 커밋의 설명을 근거로 쓸 때. 기본 브랜치에 들어갔고 되돌려지지 않았는지만 봄
pub fn check_commit(repo: &Repo, target: &CommitId, hash: &str) -> Result<CommitCheck, Error> {
    let repo = &repo.session();
    let fail = |reason| {
        Ok(CommitCheck {
            state: EvidenceState::Unverifiable,
            reason: Some(reason),
            changed_by: Vec::new(),
        })
    };
    if !is_hash(hash) {
        return fail(Unverifiable::BadCommit);
    }
    let Some(commit) = repo.resolve_commit(hash)? else {
        return fail(Unverifiable::CommitMissing);
    };
    if !repo.is_ancestor(&commit, target)? {
        return fail(Unverifiable::NotOnTarget);
    }

    let range = format!("{}..{}", commit.as_str(), target.as_str());
    let format = "--format=%H%x00%s%x00%b%x00";
    let parse = |out: Vec<u8>| -> Vec<Message> {
        let text = String::from_utf8_lossy(&out).into_owned();
        let fields: Vec<&str> = text.split('\0').collect();
        fields
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| Message {
                id: c[0].trim_start_matches('\n').to_owned(),
                subject: c[1].to_owned(),
                body: c[2].to_owned(),
            })
            .collect()
    };
    let own = parse(repo.run(&["log", "-1", format, "--end-of-options", commit.as_str()])?);
    let later = parse(repo.run(&["log", format, "--end-of-options", &range])?);
    let changed_by = match own.first() {
        Some(own) => standing_reverts(own, &later),
        None => Vec::new(),
    };
    Ok(CommitCheck {
        state: if changed_by.is_empty() {
            EvidenceState::Same
        } else {
            EvidenceState::Changed
        },
        reason: None,
        changed_by,
    })
}

struct Message {
    id: String,
    subject: String,
    body: String,
}

/// `git revert`가 남기는 해시, 해시가 없으면 제목으로 되돌림을 알아봄
fn reverts(later: &Message, target: &Message) -> bool {
    let mut named = later
        .body
        .split("This reverts commit ")
        .skip(1)
        .map(|rest| {
            rest.split(|c: char| !c.is_ascii_hexdigit())
                .next()
                .unwrap_or_default()
        });
    match named.next() {
        Some(first) => std::iter::once(first)
            .chain(named)
            .any(|h| h.len() >= 7 && target.id.starts_with(h)),
        None => later.subject == format!("Revert \"{}\"", target.subject),
    }
}

/// `target`을 되돌렸고 그 자신은 다시 되돌려지지 않은 커밋
fn standing_reverts(target: &Message, later: &[Message]) -> Vec<String> {
    later
        .iter()
        .filter(|r| r.id != target.id && reverts(r, target))
        .filter(|r| standing_reverts(r, later).is_empty())
        .map(|r| r.id.clone())
        .collect()
}

#[derive(Debug, Clone)]
pub struct TestCheck {
    pub commit: String,
    pub exit_code: i32,
    /// 시험한 커밋 뒤에 쌓인 커밋 수. 기본 브랜치에서 알 수 없으면 `None`
    pub commits_since: Option<u64>,
}

impl TestCheck {
    /// 지난 사실만 말함. 지금 통과한다고 말하지 않으며 다시 돌리지 않음
    pub fn summary(&self) -> String {
        let commit = self.commit.get(..7).unwrap_or(&self.commit);
        let result = if self.exit_code == 0 {
            "통과"
        } else {
            "실패"
        };
        let since = match self.commits_since {
            Some(n) => format!("그 뒤 커밋 {n}개"),
            None => "그 뒤 커밋 수는 알 수 없음".to_owned(),
        };
        format!("커밋 {commit}에서 {result}, {since}")
    }
}

pub fn check_test(
    repo: &Repo,
    target: &CommitId,
    hash: &str,
    exit_code: i32,
) -> Result<TestCheck, Error> {
    let repo = &repo.session();
    let commits_since = match repo.resolve_commit(hash)? {
        Some(commit) if repo.is_ancestor(&commit, target)? => {
            let range = format!("{}..{}", commit.as_str(), target.as_str());
            let out = repo.run(&["rev-list", "--count", "--end-of-options", &range])?;
            String::from_utf8_lossy(&out).trim().parse().ok()
        }
        _ => None,
    };
    Ok(TestCheck {
        // 해시 모양이 아닌 값은 화면에 옮기지 않음
        commit: if is_hash(hash) { hash } else { "?" }.to_owned(),
        exit_code,
        commits_since,
    })
}
