//! 반대 증거 찾기(판정표 5). 근거 줄이 그대로여도 다른 커밋이 뜻을 바꿀 수 있음.
//!
//! 근거 커밋부터 지금까지의 커밋 가운데, 답과 근거에 나온 이름을 바꾼 줄이나 설명에
//! 담았거나 근거 파일을 건드린 것을 모음. 뜻이 정말 바뀌었는지는 읽는 쪽이 판단함.
//! 다 찾았다고 말할 수 없으면 `complete`가 거짓

use crate::git::{CommitId, Error, Repo, Session};
use crate::{CodeCheck, CodeRef};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// 이름을 뽑는 글(문장, 근거 줄) 하나의 크기와 이름 수의 상한(시작값)
const MAX_TEXT: usize = 32 * 1024;
const MAX_NAMES: usize = 1000;
/// `.` `/` `-`로 이은 이름을 낱말 안에서 찾을 때 잇는 조각 수
const MAX_PARTS: usize = 8;
/// 찾는 이름은 이보다 짧음. 경로의 길이와 깊이 상한이기도 함(시작값)
const MAX_TOKEN: usize = 4096;
const MAX_DEPTH: usize = 64;
/// 이만큼 처리할 때마다 마감 시각을 봄
const TIME_CHECK_BYTES: usize = 64 * 1024;

/// ASCII가 아닌 이름 뒤에 붙는 조사. 뗀 것도 함께 찾음
const PARTICLES: &[&str] = &[
    "은", "는", "이", "가", "을", "를", "의", "에", "도", "로", "와", "과", "만", "으로", "에서",
    "부터", "까지",
];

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

/// ASCII가 아닌 글자. ASCII 낱말과 나눠 뽑아야 `MAX_RETRY는`에서 이름이 남음
fn is_foreign(c: char) -> bool {
    !c.is_ascii() && c.is_alphabetic()
}

/// 글에서 코드 이름과 경로처럼 보이는 것. 영어와 한글 낱말도 걸리며, 넓게 걸리는 쪽을 택함
pub fn names_in(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    // `v$VERSION`, `$A$B`처럼 낱말 가운데의 `$`에서도 나눠 봄. 앞의 `$`를 뗀 이름도 여기서 나옴
    let mut add = |s: &str| {
        for name in std::iter::once(s).chain(s.split('$')) {
            let bare = name.trim_start_matches('$').to_ascii_lowercase();
            if name.len() >= 3
                && name.chars().any(|c| c.is_ascii_alphabetic())
                && !COMMON.contains(&bare.as_str())
            {
                out.insert(name.to_owned());
            }
        }
    };
    for token in text.split(|c: char| !(is_word(c) || matches!(c, '.' | '/' | '-'))) {
        let token = token.trim_matches(['.', '/', '-']);
        add(token);
        token.split(['.', '/', '-']).for_each(&mut add);
    }
    for word in text.split(|c: char| !is_foreign(c)) {
        let stripped = PARTICLES.iter().filter_map(|p| word.strip_suffix(p));
        for name in std::iter::once(word).chain(stripped) {
            // 한 글자는 걸리는 곳이 너무 많음
            if name.chars().nth(1).is_some() {
                out.insert(name.to_owned());
            }
        }
    }
    out.into_iter().collect()
}

/// 처리한 바이트를 세어 마감 시각을 봄. 줄 하나가 길어도 걸림
struct Meter<'a, 'r> {
    repo: &'a Session<'r>,
    bytes: usize,
}

impl Meter<'_, '_> {
    fn add(&mut self, n: usize) -> Result<(), Error> {
        self.bytes += n + 1;
        if self.bytes >= TIME_CHECK_BYTES {
            self.bytes = 0;
            self.repo.check_time()?;
        }
        Ok(())
    }
}

/// 줄을 한 번 낱말로 나눠 `names`에 있는 것을 `hit`에 넘김. 다른 이름의 일부는 걸리지 않음.
///
/// 긴 낱말도 이음 글자에서 나눠 봄. 이름은 `MAX_TOKEN`보다 짧아 그보다 긴 조각은 보지 않음
fn mentioned<'a>(
    line: &'a str,
    names: &HashSet<&str>,
    meter: &mut Meter,
    mut hit: impl FnMut(&'a str),
) -> Result<(), Error> {
    let joint = |c: char| matches!(c, '.' | '/' | '-');
    for token in line.split(|c: char| !(is_word(c) || joint(c))) {
        meter.add(token.len())?;
        // 낱말 안의 조각 경계. `a.b.c`에서 `b.c`도 찾음
        let mut starts = vec![0];
        let mut ends = Vec::new();
        for (at, _) in token.match_indices(joint) {
            ends.push(at);
            starts.push(at + 1);
        }
        ends.push(token.len());
        for (i, &start) in starts.iter().enumerate() {
            for &end in ends[i..].iter().take(MAX_PARTS) {
                if end - start >= MAX_TOKEN {
                    break;
                }
                meter.add(end - start)?;
                let part = &token[start..end];
                if names.contains(part) {
                    hit(part);
                }
                for piece in part.split('$') {
                    if piece != part && names.contains(piece) {
                        hit(piece);
                    }
                }
            }
        }
    }
    Ok(())
}

/// ASCII가 아닌 이름. 식별자는 바뀐 줄에 있으므로 커밋 설명의 글에서는 찾지 않음
fn mentioned_foreign<'a>(
    line: &'a str,
    names: &HashSet<&str>,
    meter: &mut Meter,
    mut hit: impl FnMut(&'a str),
) -> Result<(), Error> {
    if line.is_ascii() {
        return Ok(());
    }
    for word in line.split(|c: char| !is_foreign(c)) {
        meter.add(word.len())?;
        if names.contains(word) {
            hit(word);
        }
    }
    Ok(())
}

/// 한 문장의 근거들에 대한 반대 증거. `claim`은 답의 문장
pub fn related_to_claim(
    repo: &Repo,
    target: &CommitId,
    claim: &str,
    evidence: &[(&CodeRef, &CodeCheck)],
) -> Result<Search, Error> {
    let repo = &repo.session();
    let mut complete = true;
    let mut names = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut add = |text: &str| {
        if text.len() > MAX_TEXT {
            complete = false;
        } else {
            names.extend(names_in(text));
        }
    };
    add(claim);
    let mut nameless = false;
    for (r, check) in evidence {
        let cited = check.cited.join("\n");
        add(&cited);
        // 근거 줄에 찾을 ASCII 이름이 없으면(`return 3;`) 호출하는 곳이 바뀌어도 알 수 없음.
        // ASCII가 아닌 낱말은 이름인지 주석의 글인지 가리지 못해 세지 않음
        nameless |= !names_in(&cited).iter().any(|n| n.is_ascii());
        paths.insert(r.path.clone());
        paths.extend(check.moved_to.iter().map(|m| m.path.clone()));
    }

    if nameless || names.len() > MAX_NAMES || names.iter().any(|n| n.len() >= MAX_TOKEN) {
        complete = false;
    }
    let names: HashSet<&str> = names.iter().take(MAX_NAMES).map(String::as_str).collect();

    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut order = Vec::new();
    let mut scanned = HashSet::new();
    for (r, _) in evidence {
        let since = match repo.resolve_commit(&r.commit) {
            Ok(Some(since)) => since,
            Ok(None) | Err(Error::Timeout | Error::OutputTooLarge) => {
                complete = false;
                continue;
            }
            Err(e) => return Err(e),
        };
        // 조상이 아니면 그 뒤의 커밋이라는 말이 성립하지 않음
        if !matches!(repo.is_ancestor(&since, target), Ok(true)) {
            complete = false;
        }
        if !scanned.insert(since.as_str().to_owned()) {
            continue;
        }
        match scan(repo, &since, target, &names, &paths) {
            Ok((hits, all)) => {
                complete &= all;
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
    if !matches!(repo.is_shallow(), Ok(false)) {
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
    names: &HashSet<&str>,
    paths: &BTreeSet<String>,
) -> Result<(Hits, bool), Error> {
    let range = format!("{}..{}", since.as_str(), target.as_str());
    // 병합 커밋은 부모마다 견줌. 한쪽을 그대로 고른 병합도 드러남
    let log = |extra: &[&str]| {
        let mut args = vec![
            "log",
            "--diff-merges=separate",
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

    let mut meter = Meter { repo, bytes: 0 };
    let mut all = true;

    // 커밋 설명과 건드린 경로. `--raw`는 서브모듈을 모드로 알려 줌
    let out = log(&["-z", "--format=%x01%H%x00%B", "--raw"])?;
    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    let mut commit = String::new();
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Some(hash) = token.strip_prefix('\u{1}') {
            commit = hash.to_owned();
            order.push(commit.clone());
            let message = tokens.next().unwrap_or_default();
            mentioned(&message, names, &mut meter, |n| {
                hits.entry(commit.clone()).or_default().insert(n.to_owned());
            })?;
        } else if !token.is_empty() {
            let Some(path) = tokens.next() else { break };
            // `:옛모드 새모드 …`. 서브모듈 안에서 무엇이 바뀌었는지는 볼 수 없음
            if token
                .split(' ')
                .take(2)
                .any(|mode| mode.trim_start_matches(':') == "160000")
            {
                hits.entry(commit.clone())
                    .or_default()
                    .insert(path.clone().into_owned());
            }
            meter.add(path.len())?;
            if path.len() > MAX_TOKEN || path.matches('/').count() >= MAX_DEPTH {
                all = false;
                continue;
            }
            // 경로 전체와 `/` 뒤의 끝부분들
            let tails =
                std::iter::once(&*path).chain(path.match_indices('/').map(|(i, _)| &path[i + 1..]));
            for tail in tails {
                meter.add(tail.len())?;
                if names.contains(tail) || paths.contains(tail) {
                    hits.entry(commit.clone())
                        .or_default()
                        .insert(tail.to_owned());
                }
            }
        }
    }

    // 바뀐 줄. `--text`로 저장소 속성이 차이를 숨기지 못하게 함
    let out = log(&["-p", "--text", "-U0", "--format=%x01%H"])?;
    let mut commit = String::new();
    for line in out.split(|b| *b == b'\n') {
        meter.add(line.len())?;
        if let Some(hash) = line.strip_prefix(b"\x01") {
            commit = String::from_utf8_lossy(hash).into_owned();
        } else if matches!(line.first(), Some(b'+' | b'-' | b' ')) {
            let line = String::from_utf8_lossy(line);
            let mut hit = |n: &str| {
                hits.entry(commit.clone()).or_default().insert(n.to_owned());
            };
            mentioned(&line, names, &mut meter, &mut hit)?;
            mentioned_foreign(&line, names, &mut meter, &mut hit)?;
        }
    }

    let hits = order
        .into_iter()
        .filter_map(|c| hits.remove(&c).map(|m| (c, m)))
        .collect();
    Ok((hits, all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Limits;
    use std::time::Duration;

    /// 마감이 지난 뒤에는 긴 줄을 끝까지 읽지 않음
    #[test]
    fn a_passed_deadline_stops_reading_a_long_line() {
        let dir = tempfile::tempdir().unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(made.success());
        let repo = Repo::open(dir.path()).unwrap().with_limits(Limits {
            time: Duration::ZERO,
            ..Limits::default()
        });
        let session = repo.session();
        let mut meter = Meter {
            repo: &session,
            bytes: 0,
        };
        let line = "word ".repeat(100_000);
        let got = mentioned(&line, &HashSet::new(), &mut meter, |_| {});
        assert!(matches!(got, Err(Error::Timeout)), "{got:?}");
    }
}
