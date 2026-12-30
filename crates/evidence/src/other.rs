//! 커밋 설명과 돌린 시험 근거

use crate::Unverifiable;
use crate::git::{CommitId, Error, Repo, Session, is_hash};
use askt_proto::EvidenceState;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone)]
pub struct CommitCheck {
    pub state: EvidenceState,
    pub reason: Option<Unverifiable>,
    /// 되돌린 커밋
    pub changed_by: Vec<String>,
}

/// 커밋의 설명을 근거로 쓸 때. 기본 브랜치에 들어갔고 되돌려지지 않았는지만 봄
pub fn check_commit(repo: &Repo, target: &CommitId, hash: &str) -> Result<CommitCheck, Error> {
    match judge(&repo.session(), target, hash) {
        Err(Error::OutputTooLarge | Error::Timeout) => fail(Unverifiable::Limit),
        other => other,
    }
}

fn fail(reason: Unverifiable) -> Result<CommitCheck, Error> {
    Ok(CommitCheck {
        state: EvidenceState::Unverifiable,
        reason: Some(reason),
        changed_by: Vec::new(),
    })
}

fn judge(repo: &Session, target: &CommitId, hash: &str) -> Result<CommitCheck, Error> {
    if !is_hash(hash) {
        return fail(Unverifiable::BadCommit);
    }
    let Some(commit) = repo.resolve_commit(hash)? else {
        return fail(Unverifiable::CommitMissing);
    };
    if !repo.is_ancestor(&commit, target)? {
        return fail(Unverifiable::NotOnTarget);
    }

    // 잘린 이력에는 되돌린 커밋이 빠졌을 수 있음
    if repo.is_shallow()? {
        return fail(Unverifiable::Limit);
    }

    let range = format!("{}..{}", commit.as_str(), target.as_str());
    let format = "--format=%H%x00%P%x00%s%x00%b%x00";
    let parse = |out: Vec<u8>| -> Vec<Message> {
        let text = String::from_utf8_lossy(&out).into_owned();
        let fields: Vec<&str> = text.split('\0').collect();
        fields
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| Message {
                id: c[0].trim_start_matches('\n').to_owned(),
                parents: c[1].split_whitespace().map(str::to_owned).collect(),
                subject: c[2].to_owned(),
                body: c[3].to_owned(),
            })
            .collect()
    };
    let own = parse(repo.run(&["log", "-1", format, "--end-of-options", commit.as_str()])?);
    // 자식이 부모보다 먼저 나오게 함. 되돌림과 병합이 들여온 커밋을 이 순서로 판단함
    let later = parse(repo.run(&["log", "--topo-order", format, "--end-of-options", &range])?);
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
    parents: Vec<String>,
    subject: String,
    body: String,
}

/// `git revert`가 설명에 남기는 해시와, 병합을 되돌렸으면 남긴 쪽 부모
fn named_hashes(message: &Message) -> impl Iterator<Item = (&str, Option<&str>)> {
    fn hash(s: &str) -> &str {
        s.split(|c: char| !c.is_ascii_hexdigit())
            .next()
            .unwrap_or_default()
    }
    message
        .body
        .split("This reverts commit ")
        .skip(1)
        .map(|rest| {
            let mainline = rest.split_once("changes made to ").map(|(_, p)| hash(p));
            (hash(rest), mainline)
        })
        .filter(|(h, _)| h.len() >= 7)
}

/// GitHub의 되돌리기 PR이 본문에 남기는 `Reverts #12`, `Reverts org/repo#12`
fn named_pulls(message: &Message) -> impl Iterator<Item = u64> {
    message.body.lines().filter_map(|line| {
        let token = line.strip_prefix("Reverts ")?.split_whitespace().next()?;
        let (repo, number) = token.trim_end_matches(['.', ',']).split_once('#')?;
        (repo.is_empty() || repo.contains('/'))
            .then(|| number.parse().ok())
            .flatten()
    })
}

/// squash 병합이 제목 끝에 붙이는 ` (#12)`를 나눔
fn split_pull(subject: &str) -> (&str, Option<u64>) {
    subject
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" (#"))
        .and_then(|(title, n)| Some((title, Some(n.parse().ok()?))))
        .unwrap_or((subject, None))
}

/// 제목이 말하는 PR 번호
fn pull_of(subject: &str) -> Option<u64> {
    match subject.strip_prefix("Merge pull request #") {
        Some(rest) => rest.split(' ').next()?.parse().ok(),
        None => split_pull(subject).1,
    }
}

/// `Revert "…"`, `Revert "…" (#15)`가 되돌린다고 한 제목
fn reverted_title(subject: &str) -> Option<&str> {
    split_pull(subject)
        .0
        .strip_prefix("Revert \"")?
        .strip_suffix('"')
}

/// `target`을 되돌렸고 그 자신은 다시 되돌려지지 않은 커밋.
///
/// `later`는 새것부터이고 자식이 부모보다 먼저임. 새 커밋만 옛 커밋을 되돌릴 수 있어
/// 한 번 훑으면 끝남. 해시가 없으면 PR 번호나 제목(`Revert "…"`)으로 알아봄
fn standing_reverts(target: &Message, later: &[Message]) -> Vec<String> {
    // `target`을 담은 커밋
    let mut holds: HashSet<&str> = HashSet::from([target.id.as_str()]);
    for commit in later.iter().rev() {
        if commit.parents.iter().any(|p| holds.contains(p.as_str())) {
            holds.insert(&commit.id);
        }
    }
    let merges: BTreeMap<&str, &Message> = later
        .iter()
        .filter(|c| c.parents.len() > 1)
        .map(|c| (c.id.as_str(), c))
        .collect();

    // `target`과, 그것을 본선에 들여온 병합의 제목과 PR 번호
    let brought = merges
        .values()
        .filter(|m| holds.contains(m.id.as_str()) && !holds.contains(m.parents[0].as_str()));
    let own: Vec<&str> = std::iter::once(target)
        .chain(brought.copied())
        .map(|m| m.subject.as_str())
        .collect();
    let pulls: HashSet<u64> = own.iter().filter_map(|s| pull_of(s)).collect();

    // `hash`가 `target`이거나, 되돌리면 `target`이 빠지는 병합인지
    let undoes = |hash: &str, mainline: Option<&str>| {
        if target.id.starts_with(hash) {
            return true;
        }
        let Some((_, merge)) = merges
            .range(hash..)
            .next()
            .filter(|(id, _)| id.starts_with(hash))
        else {
            return false;
        };
        let kept = mainline
            .and_then(|m| merge.parents.iter().find(|p| p.starts_with(m)))
            .unwrap_or(&merge.parents[0]);
        holds.contains(merge.id.as_str()) && !holds.contains(kept.as_str())
    };

    // 살아 있는 더 새 커밋이 되돌린다고 한 해시 앞부분, 제목, PR 번호
    let mut hashes: HashSet<&str> = HashSet::new();
    let mut subjects: HashSet<&str> = HashSet::new();
    let mut numbers: HashSet<u64> = HashSet::new();

    let mut out = Vec::new();
    for commit in later {
        let undone = (7..=commit.id.len())
            .any(|n| commit.id.get(..n).is_some_and(|p| hashes.contains(p)))
            || subjects.contains(commit.subject.as_str())
            || pull_of(&commit.subject).is_some_and(|n| numbers.contains(&n));
        if commit.id == target.id || undone {
            continue;
        }
        let named: Vec<(&str, Option<&str>)> = named_hashes(commit).collect();
        if named.is_empty() {
            let refs: Vec<u64> = named_pulls(commit).collect();
            let title = reverted_title(&commit.subject);
            let by_title = title.is_some_and(|t| {
                own.iter()
                    // 본문이 PR을 가리키면 번호를 뗀 제목으로는 견주지 않음
                    .any(|s| *s == t || (refs.is_empty() && split_pull(s).0 == t))
            });
            if by_title || refs.iter().any(|n| pulls.contains(n)) {
                out.push(commit.id.clone());
            }
            subjects.extend(title);
            numbers.extend(refs);
        } else {
            if named.iter().any(|(h, mainline)| undoes(h, *mainline)) {
                out.push(commit.id.clone());
            }
            hashes.extend(named.into_iter().map(|(h, _)| h));
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct TestCheck {
    pub commit: String,
    pub exit_code: i32,
    /// 시험한 커밋 뒤에 쌓인 커밋 수. 기본 브랜치에서 알 수 없으면 `None`
    pub commits_since: Option<u64>,
    /// 기본 브랜치에서 그 커밋을 확인하지 못한 까닭
    pub reason: Option<Unverifiable>,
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
    let mut commits_since = None;
    let reason = match repo.resolve_commit(hash)? {
        _ if !is_hash(hash) => Some(Unverifiable::BadCommit),
        None => Some(Unverifiable::CommitMissing),
        Some(commit) if !repo.is_ancestor(&commit, target)? => Some(Unverifiable::NotOnTarget),
        Some(commit) => {
            let range = format!("{}..{}", commit.as_str(), target.as_str());
            let out = repo.run(&["rev-list", "--count", "--end-of-options", &range])?;
            commits_since = String::from_utf8_lossy(&out).trim().parse().ok();
            None
        }
    };
    Ok(TestCheck {
        // 해시 모양이 아닌 값은 화면에 옮기지 않음
        commit: if is_hash(hash) { hash } else { "?" }.to_owned(),
        exit_code,
        commits_since,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(i: usize) -> String {
        format!("{i:07x}{}", "0".repeat(33))
    }

    fn msg(i: usize, reverting: &[usize]) -> Message {
        Message {
            id: id(i),
            parents: Vec::new(),
            subject: format!("c{i}"),
            body: reverting
                .iter()
                .map(|t| format!("This reverts commit {}.\n", id(*t)))
                .collect(),
        }
    }

    // `later`는 새것부터. 커밋 번호가 클수록 새것

    #[test]
    fn a_commit_that_reverts_itself_does_not_count_twice() {
        let later = [msg(1, &[1, 0])];
        assert_eq!(standing_reverts(&msg(0, &[]), &later), [id(1)]);
    }

    #[test]
    fn only_a_newer_commit_can_revert_an_older_one() {
        // 서로를 되돌린다고 적은 두 커밋. 옛것(1)의 말은 새것(2)에 닿지 않음
        let later = [msg(2, &[1]), msg(1, &[2, 0])];
        assert_eq!(standing_reverts(&msg(0, &[]), &later), Vec::<String>::new());
    }

    #[test]
    fn a_very_long_chain_of_reverts_ends() {
        let n = 100_000;
        let later: Vec<Message> = (1..=n).rev().map(|i| msg(i, &[i - 1])).collect();
        // 1이 0을 되돌리고 2가 1을 되돌림. 짝수 개면 0은 살아 있음
        assert!(standing_reverts(&msg(0, &[]), &later).is_empty());
    }

    #[test]
    fn commits_that_name_every_earlier_one_end() {
        let later: Vec<Message> = (1..=64)
            .rev()
            .map(|i| msg(i, &(0..i).collect::<Vec<_>>()))
            .collect();
        assert_eq!(standing_reverts(&msg(0, &[]), &later), [id(64)]);
    }
}
