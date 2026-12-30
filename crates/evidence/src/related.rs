//! 반대 증거 찾기(판정표 5). 근거 줄이 그대로여도 다른 커밋이 뜻을 바꿀 수 있음.
//!
//! 근거 커밋부터 지금까지의 커밋 가운데, 답과 근거에 나온 이름을 바꾼 줄이나 설명에
//! 담았거나 근거 파일을 건드린 것을 모음. 뜻이 정말 바뀌었는지는 읽는 쪽이 판단함.
//! 다 찾았다고 말할 수 없으면 `complete`가 거짓

use crate::git::{CommitId, Error, Repo, Session};
use crate::{CodeCheck, CodeRef};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// 검색에 쓰지 않는 흔한 낱말
const COMMON: &[&str] = &[
    "and",
    "async",
    "await",
    "bool",
    "class",
    "const",
    "def",
    "else",
    "enum",
    "export",
    "false",
    "final",
    "for",
    "from",
    "func",
    "function",
    "impl",
    "import",
    "int",
    "interface",
    "let",
    "mod",
    "mut",
    "new",
    "nil",
    "none",
    "null",
    "private",
    "pub",
    "public",
    "return",
    "self",
    "static",
    "str",
    "string",
    "struct",
    "the",
    "this",
    "true",
    "type",
    "use",
    "var",
    "void",
    "while",
    "with",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Related {
    pub commit: String,
    /// 걸린 이름과 경로
    pub matched: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    pub related: Vec<Related>,
    /// 근거 커밋 뒤의 커밋을 모두 살폈음
    pub complete: bool,
}

impl Search {
    /// 관련 커밋 가운데 아직 읽지 않은 수
    pub fn unread(&self, read: &HashSet<String>) -> usize {
        self.related
            .iter()
            .filter(|r| !read.contains(&r.commit))
            .count()
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// 글에서 코드 이름과 경로처럼 보이는 것. 영어 낱말도 걸리며, 넓게 걸리는 쪽을 택함
pub fn names_in(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    let mut add = |s: &str| {
        if s.len() >= 3
            && s.chars().any(|c| c.is_ascii_alphabetic())
            && !COMMON.contains(&s.to_ascii_lowercase().as_str())
        {
            out.insert(s.to_owned());
        }
    };
    for token in text.split(|c: char| !(is_word(c) || matches!(c, '.' | '/' | '-'))) {
        let token = token.trim_matches(['.', '/', '-']);
        add(token);
        token.split(['.', '/', '-']).for_each(&mut add);
    }
    out.into_iter().collect()
}

/// `name`이 다른 이름의 일부가 아니게 들어 있음
fn mentions(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(at, _)| {
        !line[..at].chars().next_back().is_some_and(is_word)
            && !line[at + name.len()..].chars().next().is_some_and(is_word)
    })
}

/// 한 문장의 근거들에 대한 반대 증거. `claim`은 답의 문장
pub fn related_to_claim(
    repo: &Repo,
    target: &CommitId,
    claim: &str,
    evidence: &[(&CodeRef, &CodeCheck)],
) -> Result<Search, Error> {
    let repo = &repo.session();
    let mut names: BTreeSet<String> = names_in(claim).into_iter().collect();
    let mut paths = BTreeSet::new();
    for (r, check) in evidence {
        check.cited.iter().for_each(|l| names.extend(names_in(l)));
        paths.insert(r.path.clone());
        paths.extend(check.moved_to.iter().map(|m| m.path.clone()));
    }

    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut order = Vec::new();
    let mut complete = true;
    for (r, _) in evidence {
        let Some(since) = repo.resolve_commit(&r.commit)? else {
            complete = false;
            continue;
        };
        match scan(repo, &since, target, &names, &paths) {
            Ok(hits) => {
                for (commit, matched) in hits {
                    if !found.contains_key(&commit) {
                        order.push(commit.clone());
                    }
                    found.entry(commit).or_default().extend(matched);
                }
            }
            // 다 읽지 못함. 「확인됨」을 주지 않게 표시만 남김
            Err(Error::OutputTooLarge | Error::Timeout | Error::Git(_)) => complete = false,
            Err(e) => return Err(e),
        }
    }
    // 잘린 이력에서는 빠진 커밋이 있을 수 있음
    if repo.is_shallow()? {
        complete = false;
    }
    Ok(Search {
        related: order
            .into_iter()
            .map(|commit| Related {
                matched: found[&commit].iter().cloned().collect(),
                commit,
            })
            .collect(),
        complete,
    })
}

type Hits = Vec<(String, BTreeSet<String>)>;

fn scan(
    repo: &Session,
    since: &CommitId,
    target: &CommitId,
    names: &BTreeSet<String>,
    paths: &BTreeSet<String>,
) -> Result<Hits, Error> {
    let range = format!("{}..{}", since.as_str(), target.as_str());
    // 병합 커밋은 어느 부모와도 다른 부분만 봄. 저장소의 병합 도구를 부르지 않음
    let log = |extra: &[&str]| {
        let mut args = vec![
            "log",
            "--diff-merges=dense-combined",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--submodule=short",
            "--no-relative",
            "--no-color",
            "--encoding=UTF-8",
            "-O/dev/null",
        ];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["--end-of-options", &range]);
        repo.run(&args)
    };
    let mut hits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut order = Vec::new();

    // 커밋 설명과 건드린 경로
    let out = log(&["-z", "--format=%x01%H%x00%B", "--name-status"])?;
    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    let mut commit = String::new();
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Some(hash) = token.strip_prefix('\u{1}') {
            commit = hash.to_owned();
            order.push(commit.clone());
            let message = tokens.next().unwrap_or_default();
            for name in names.iter().filter(|n| mentions(&message, n)) {
                hits.entry(commit.clone()).or_default().insert(name.clone());
            }
        } else if !token.is_empty() {
            let Some(path) = tokens.next() else { break };
            let matched = paths
                .iter()
                .chain(names.iter())
                .filter(|p| *p == path.as_ref() || path.ends_with(&format!("/{p}")));
            for p in matched {
                hits.entry(commit.clone()).or_default().insert(p.clone());
            }
        }
    }

    // 바뀐 줄. `--text`로 저장소 속성이 차이를 숨기지 못하게 함
    let out = log(&["-p", "--text", "-U0", "--format=%x01%H"])?;
    let mut commit = String::new();
    for line in out.split(|b| *b == b'\n') {
        if let Some(hash) = line.strip_prefix(b"\x01") {
            commit = String::from_utf8_lossy(hash).into_owned();
        } else if matches!(line.first(), Some(b'+' | b'-' | b' ')) {
            let line = String::from_utf8_lossy(line);
            for name in names.iter().filter(|n| mentions(&line, n)) {
                hits.entry(commit.clone()).or_default().insert(name.clone());
            }
        }
    }

    Ok(order
        .into_iter()
        .filter_map(|c| hits.remove(&c).map(|m| (c, m)))
        .collect())
}
