//! 반대 증거 찾기(판정표 5). 근거 줄이 그대로여도 다른 커밋이 뜻을 바꿀 수 있음.
//!
//! 근거 커밋부터 지금까지의 커밋 가운데, 답과 근거에 나온 이름을 바꾼 줄이나 설명에
//! 담았거나 근거 파일을 건드린 것을 모음. 뜻이 정말 바뀌었는지는 읽는 쪽이 판단함.
//! 다 찾았다고 말할 수 없으면 `complete`가 거짓

use crate::git::{CommitId, Error, Repo, Session};
use crate::matcher::Matcher;
use crate::{Anchor, CodeCheck, CodeRef};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

/// 이름을 뽑는 글(문장, 근거 줄) 하나의 크기와 이름 수의 상한(시작값)
const MAX_TEXT: usize = 32 * 1024;
const MAX_NAMES: usize = 1000;
/// `.` `/` `-`로 이은 이름을 낱말 안에서 찾을 때 잇는 조각 수
const MAX_PARTS: usize = 8;
/// 찾는 이름은 이보다 짧음. 경로의 길이와 깊이 상한이기도 함(시작값)
const MAX_TOKEN: usize = 4096;
const MAX_DEPTH: usize = 64;
/// 나눠 쓰는 이력에 미리 합치는 이름의 수와 바이트 상한(시작값)
const MAX_SHARED_NAMES: usize = 10_000;
const MAX_SHARED_BYTES: usize = 256 * 1024;
/// 이만큼 처리할 때마다 마감 시각을 봄
const TIME_CHECK_BYTES: usize = 64 * 1024;

/// ASCII가 아닌 이름 뒤에 붙는 조사. 뗀 것도 함께 찾음
const PARTICLES: &[&str] = &[
    "은", "는", "이", "가", "을", "를", "의", "에", "도", "로", "와", "과", "만", "으로", "에서",
    "부터", "까지",
];

/// 어느 저장소에나 흔한 이름. 근거 줄에 다른 이름이 함께 있으면, 이 이름은 바뀐 줄에서
/// 정의하거나 값을 넣는 곳만 관련 변경으로 봄. 소문자로 견줌
const GENERIC: &[&str] = &[
    "append",
    "arg",
    "args",
    "assert",
    "assert_eq",
    "base",
    "body",
    "clone",
    "code",
    "collect",
    "config",
    "console",
    "context",
    "count",
    "ctx",
    "data",
    "default",
    "err",
    "error",
    "errorf",
    "errors",
    "expect",
    "fatalf",
    "file",
    "filter",
    "find",
    "fmt",
    "format",
    "get",
    "index",
    "info",
    "input",
    "insert",
    "item",
    "items",
    "iter",
    "join",
    "json",
    "key",
    "keys",
    "len",
    "length",
    "line",
    "lines",
    "list",
    "log",
    "map",
    "message",
    "msg",
    "name",
    "number",
    "object",
    "ok",
    "option",
    "options",
    "out",
    "output",
    "package",
    "parse",
    "path",
    "println",
    "push",
    "read",
    "req",
    "request",
    "res",
    "response",
    "result",
    "run",
    "runs",
    "send",
    "set",
    "size",
    "some",
    "split",
    "src",
    "start",
    "state",
    "status",
    "stringify",
    "test",
    "text",
    "time",
    "to_string",
    "trim",
    "undefined",
    "unwrap",
    "url",
    "usize",
    "value",
    "values",
    "vec",
    "write",
];

/// 이름을 선언하는 낱말
const DECLARES: &[&str] = &[
    "class",
    "const",
    "def",
    "define",
    "enum",
    "export",
    "fn",
    "func",
    "function",
    "interface",
    "let",
    "static",
    "struct",
    "trait",
    "type",
    "val",
    "var",
];

fn is_generic(name: &str) -> bool {
    GENERIC
        .iter()
        .any(|g| g.eq_ignore_ascii_case(name.trim_start_matches('$')))
}

/// 정의인지 볼 때 이름의 앞과 뒤에서 읽는 바이트
const AROUND: usize = 256;

/// `line[at..at + len]`의 이름을 이 줄이 정의하거나 값을 넣는지와, 읽은 바이트.
/// 애매하면 참이고, 앞뒤 `AROUND` 안에서 끝까지 볼 수 없어도 참.
///
/// `braced`는 줄이 `{`로 끝나는 것. 걸린 이름마다 줄 전체를 보지 않게 부르는 쪽이 한 번만 봄
fn defines(line: &str, at: usize, len: usize, braced: bool) -> (bool, usize) {
    // 첫 글자 `+`, `-`, 빈칸은 차이의 표시
    if at > AROUND + 1 {
        return (true, 0);
    }
    let before = line[..at].get(1..).unwrap_or_default();
    let full = &line[at + len..];
    let mut end = full.len().min(AROUND);
    while !full.is_char_boundary(end) {
        end -= 1;
    }
    let rest = &full[..end];
    let read = before.len() + rest.len();

    let mut after = rest.trim_start_matches(['"', '\'', '`', ']', '?', '!', ' ', '\t']);
    // `status, err := …`, `let (name, id) = …`
    while let Some(next) = after.strip_prefix(',') {
        after = next
            .trim_start()
            .trim_start_matches(is_word)
            .trim_start_matches([')', '}', ']', ' ']);
    }
    after = after.trim_start_matches([')', '}', ' ']);
    let assigns = |s: &str| s.starts_with('=') && !s.starts_with("==") && !s.starts_with("=>");
    // `+=`, `:=`, `||=`
    let operator = after.trim_start_matches(['+', '-', '*', '/', '%', '|', '&', '^', ':']);
    let found = (end < full.len() && operator.is_empty())
        || assigns(after)
        || (operator.len() < after.len() && assigns(operator))
        || (after.starts_with(':') && !after.starts_with("::"))
        || before
            .split(|c: char| !is_word(c))
            .any(|w| DECLARES.contains(&w))
        // `name(…) {`
        || (after.starts_with('(') && braced && !before.ends_with('.'))
        // Go의 `Name string`처럼 이름과 타입만 적는 필드
        || (before.trim().is_empty()
            && rest.starts_with([' ', '\t'])
            && rest
                .trim_start()
                .starts_with(|c: char| c.is_alphabetic() || matches!(c, '*' | '[')));
    (found, read)
}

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
    // 걸린 이름을 두고 더 읽은 바이트를 돌려줌
    mut hit: impl FnMut(&'a str) -> usize,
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
                    meter.add(hit(part))?;
                }
                for piece in part.split('$') {
                    if piece != part && names.contains(piece) {
                        meter.add(hit(piece))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// ASCII가 아닌 이름이 걸린 모양
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// 낱말이 그대로 있음
    Word,
    /// 낱말이 그대로 있고 홀로 섬. 빈칸을 건너 양옆이 ASCII가 아닌 글자가 아니라,
    /// 글월의 낱말이 아니라 코드의 이름일 수 있음
    Alone,
    /// 코드의 줄에 있음. 조사나 다른 낱말이 붙은 꼴도 여기에 듦
    Code,
}

/// ASCII가 아닌 이름. 식별자는 바뀐 줄에 있으므로 커밋 설명의 글에서는 찾지 않음.
///
/// `code`는 문서나 주석이 아닌 줄이고, 이때는 `foreign`의 낱말이 일부로 든 것도 넘김
fn mentioned_foreign(
    line: &str,
    names: &HashSet<&str>,
    foreign: &mut Matcher,
    code: bool,
    meter: &mut Meter,
    mut hit: impl FnMut(&str, Found),
) -> Result<(), Error> {
    if line.is_ascii() {
        return Ok(());
    }
    for word in line.split(|c: char| !is_foreign(c)) {
        meter.add(word.len())?;
        if word.is_empty() {
            continue;
        }
        if names.contains(word) {
            let at = word.as_ptr() as usize - line.as_ptr() as usize;
            let before = line[..at].trim_end().chars().next_back();
            let after = line[at + word.len()..].trim_start().chars().next();
            hit(word, Found::Word);
            if !before.into_iter().chain(after).any(is_foreign) {
                hit(word, Found::Alone);
            }
        }
        if code {
            foreign.find(word, |n| meter.add(n), |name| hit(name, Found::Code))?;
        }
    }
    Ok(())
}

/// 글월을 적는 파일
fn is_prose(extension: &str) -> bool {
    matches!(extension, "adoc" | "markdown" | "md" | "rst")
}

fn extension(path: &str) -> &str {
    path.trim_end_matches('"')
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
}

/// 줄 전체가 주석. 모르는 종류의 파일이면 거짓
fn is_comment(extension: &str, line: &str) -> bool {
    let line = line.trim_start();
    match extension {
        "c" | "cc" | "cjs" | "cpp" | "cs" | "go" | "h" | "java" | "js" | "jsx" | "kt" | "mjs"
        | "proto" | "rs" | "scala" | "swift" | "ts" | "tsx" => {
            let block = line.starts_with("/*") || line == "*" || line.starts_with("* ");
            line.starts_with("//")
                // `/* … */` 뒤에 코드가 이어지면 코드의 줄
                || (block && line.split_once("*/").is_none_or(|(_, r)| r.trim().is_empty()))
        }
        "bash" | "py" | "rb" | "sh" | "tf" | "toml" | "yaml" | "yml" | "zsh" => {
            line.starts_with('#')
        }
        "hs" | "lua" | "sql" => line.starts_with("--"),
        _ => false,
    }
}

/// 문장의 낱말 가운데 백틱 안에 적은 것. 짝이 없는 백틱 뒤는 끝까지 안으로 봄
fn quoted_names(claim: &str) -> HashSet<String> {
    claim
        .split('`')
        .skip(1)
        .step_by(2)
        .flat_map(names_in)
        .collect()
}

/// 찾을 이름과 경로
#[derive(Default)]
struct Wanted {
    names: HashSet<String>,
    /// 문장의 글에만 있는 ASCII가 아닌 낱말. 문서와 주석 줄에서는 홀로 선 곳만 걸림
    loose: HashSet<String>,
    /// `names` 가운데 바뀐 줄에서 정의하거나 값을 넣는 곳만 걸리는 흔한 이름
    narrow: HashSet<String>,
    paths: BTreeSet<String>,
}

impl Wanted {
    fn covers(&self, other: &Wanted) -> bool {
        other.names.is_subset(&self.names)
            && other
                .loose
                .iter()
                .all(|n| self.loose.contains(n) || self.names.contains(n))
            && other.paths.is_subset(&self.paths)
    }

    fn add(&mut self, other: &Wanted) {
        self.names.extend(other.names.iter().cloned());
        self.loose.extend(other.loose.iter().cloned());
        self.paths.extend(other.paths.iter().cloned());
    }
}

/// 한 문장에서 찾을 것. 이름을 다 담지 못했으면 거짓도 돌려줌
fn wanted(claim: &str, evidence: &[(&CodeRef, &CodeCheck)]) -> (Wanted, bool) {
    let mut complete = true;
    let mut names = BTreeSet::new();
    let mut loose = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut narrow = BTreeSet::new();
    // 근거 하나라도 넓게 찾아야 하는 이름
    let mut wide = BTreeSet::new();
    if claim.len() > MAX_TEXT {
        complete = false;
    } else {
        // 한글 낱말은 이름인지 글월의 낱말인지 가리지 못함. 백틱 안이 아니면 좁게 찾음
        let quoted = quoted_names(claim);
        for name in names_in(claim) {
            if name.chars().all(is_foreign) && !quoted.contains(&name) {
                loose.insert(name);
            } else {
                names.insert(name);
            }
        }
    }
    let mut nameless = false;
    for (r, check) in evidence {
        let cited = check.cited.join("\n");
        let found = if cited.len() > MAX_TEXT {
            complete = false;
            Vec::new()
        } else {
            names_in(&cited)
        };
        // 흔한 이름뿐인 줄은 그 이름으로 넓게 찾음
        let specific = !check.enclosing.names.is_empty()
            || found.iter().any(|n| n.is_ascii() && !is_generic(n));
        for name in found {
            if specific && is_generic(&name) {
                narrow.insert(name.clone());
            } else {
                wide.insert(name.clone());
            }
            names.insert(name);
        }
        // 근거 줄에 찾을 ASCII 이름이 없으면(`return 3;`) 호출하는 곳이 바뀌어도 알 수 없음.
        // ASCII가 아닌 낱말은 이름인지 주석의 글인지 가리지 못해 세지 않음
        nameless |= !names_in(&cited).iter().any(|n| n.is_ascii());
        names.extend(check.enclosing.names.iter().cloned());
        wide.extend(check.enclosing.names.iter().cloned());
        complete &= !check.enclosing.unsearchable;
        paths.insert(r.path.clone());
        paths.extend(check.moved_to.iter().map(|m| m.path.clone()));
    }
    loose.retain(|n| !names.contains(n));
    // 문장에 적은 이름은 좁히지 않음
    if claim.len() <= MAX_TEXT {
        wide.extend(names_in(claim));
    }
    narrow.retain(|n| !wide.contains(n));

    let mut all = names.iter().chain(&loose);
    if nameless || names.len() + loose.len() > MAX_NAMES || all.any(|n| n.len() >= MAX_TOKEN) {
        complete = false;
    }
    let names: HashSet<String> = names.into_iter().take(MAX_NAMES).collect();
    let loose = loose.into_iter().take(MAX_NAMES - names.len()).collect();
    (
        Wanted {
            names,
            loose,
            narrow: narrow.into_iter().collect(),
            paths,
        },
        complete,
    )
}

/// 커밋 하나에서 걸린 것
#[derive(Default)]
struct Hit {
    /// 설명과 바뀐 줄의 이름
    names: BTreeSet<String>,
    /// 흔한 이름 가운데 바뀐 줄이 정의하거나 값을 넣은 것
    defined: BTreeSet<String>,
    /// 바뀐 줄에 홀로 선 ASCII가 아닌 이름
    alone: BTreeSet<String>,
    /// 코드의 줄이나 경로에 든 ASCII가 아닌 이름. 다른 글자가 붙은 꼴을 포함
    in_code: BTreeSet<String>,
    /// 건드린 경로와 그 끝부분. 이름이나 근거 경로와 같음
    paths: BTreeSet<String>,
    /// 바뀐 서브모듈. 이름과 관계없이 관련 변경
    submodules: BTreeSet<String>,
}

/// 한 번에 읽는 범위
enum Range {
    /// 커밋 뒤부터 대상까지의 커밋들
    Since(CommitId),
    /// 두 커밋의 차이를 커밋 하나처럼 봄
    Diff(Anchor),
}

impl Range {
    /// 보관하는 이름. 차이는 읽었다고 알릴 때 쓰는 이름이기도 함
    fn key(&self) -> String {
        match self {
            Self::Since(c) => c.as_str().to_owned(),
            Self::Diff(a) => format!("{}..{}", a.read, a.merged),
        }
    }
}

/// 범위 하나를 끝까지 읽어 찾은 것
struct Scan {
    /// 이것들로 찾았음
    wanted: Wanted,
    /// git에서 읽은 출력 둘의 크기
    bytes: [u64; 2],
    /// 로그에 나온 차례. 병합 커밋은 부모 수만큼 나올 수 있음
    order: Vec<String>,
    hits: HashMap<String, Hit>,
    /// 건너뛴 경로가 없음
    all: bool,
}

impl Scan {
    /// `wanted`에 걸리는 커밋. `wanted`는 이 탐색이 찾은 것의 일부여야 함
    fn pick(&self, wanted: &Wanted) -> Hits {
        let mut seen = HashSet::new();
        self.order
            .iter()
            .filter(|commit| seen.insert(commit.as_str()))
            .filter_map(|commit| {
                let hit = self.hits.get(commit)?;
                let names = hit
                    .names
                    .iter()
                    .filter(|n| wanted.names.contains(*n) && !wanted.narrow.contains(*n));
                let defined = hit.defined.iter().filter(|n| wanted.narrow.contains(*n));
                let alone = hit.alone.iter().filter(|n| wanted.loose.contains(*n));
                let in_code = hit
                    .in_code
                    .iter()
                    .filter(|n| wanted.names.contains(*n) || wanted.loose.contains(*n));
                let paths = hit.paths.iter().filter(|p| {
                    wanted.names.contains(*p)
                        || wanted.loose.contains(*p)
                        || wanted.paths.contains(*p)
                });
                let matched: BTreeSet<String> = names
                    .chain(alone)
                    .chain(defined)
                    .chain(in_code)
                    .chain(paths)
                    .chain(&hit.submodules)
                    .cloned()
                    .collect();
                (!matched.is_empty()).then(|| (commit.clone(), matched))
            })
            .collect()
    }
}

/// 판정 한 번에서 여러 문장이 함께 읽는 이력. 같은 커밋의 근거는 범위를 한 번만 읽고 훑음.
///
/// 끝까지 읽은 것만 보관함. 읽은 바이트는 보관한 것을 쓰는 문장에도 똑같이 셈
pub struct History {
    target: CommitId,
    /// 미리 알려 준 문장들의 이름과 경로
    expected: Wanted,
    /// git dir과 범위마다
    kept: HashMap<(PathBuf, String), Scan>,
    /// 보관한 것이 나온 git 출력의 합. 읽는 바이트의 상한까지만 보관함
    held: u64,
    /// git에서 범위를 읽은 횟수
    #[cfg(test)]
    reads: usize,
}

impl History {
    pub fn new(target: CommitId) -> Self {
        Self {
            target,
            expected: Wanted::default(),
            kept: HashMap::new(),
            held: 0,
            #[cfg(test)]
            reads: 0,
        }
    }

    /// 뒤에 물을 문장과 근거를 미리 알려 줌. 알리지 않아도 결과는 같고 다시 읽을 뿐임.
    ///
    /// 합친 이름이 상한을 넘게 되는 문장은 담지 않음. 그 문장은 제 이름만으로 따로 읽음
    pub fn expect(&mut self, claim: &str, evidence: &[(&CodeRef, &CodeCheck)]) {
        let more = wanted(claim, evidence).0;
        let (mut count, mut bytes) = (0, 0);
        let new_names = more.names.difference(&self.expected.names);
        for name in new_names.chain(more.loose.difference(&self.expected.loose)) {
            count += 1;
            bytes += name.len();
        }
        for name in self.expected.names.iter().chain(&self.expected.loose) {
            count += 1;
            bytes += name.len();
        }
        if count <= MAX_SHARED_NAMES && bytes <= MAX_SHARED_BYTES {
            self.expected.add(&more);
        }
    }

    /// 한 문장의 근거들에 대한 반대 증거. `claim`은 답의 문장
    pub fn related_to_claim(
        &mut self,
        repo: &Repo,
        claim: &str,
        evidence: &[(&CodeRef, &CodeCheck)],
    ) -> Result<Search, Error> {
        let repo = &repo.session();
        let (wanted, mut complete) = wanted(claim, evidence);

        let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut order = Vec::new();
        let mut scanned = HashSet::new();
        for (r, check) in evidence {
            let since = match repo.resolve_commit(&r.commit) {
                Ok(Some(since)) => since,
                Ok(None) | Err(Error::Timeout | Error::OutputTooLarge) => {
                    complete = false;
                    continue;
                }
                Err(e) => return Err(e),
            };
            // 대신 삼은 커밋이 있으면 근거 커밋과의 차이를 보고 그 뒤를 봄
            let anchor = check.anchor.as_ref().filter(|a| a.read == since.as_str());
            let merged = match anchor {
                Some(a) => match repo.resolve_commit(&a.merged) {
                    Ok(merged) => merged,
                    Err(Error::Timeout | Error::OutputTooLarge) => None,
                    Err(e) => return Err(e),
                },
                None => None,
            };
            let ranges = match (anchor, merged) {
                (Some(a), Some(merged)) => vec![Range::Diff(a.clone()), Range::Since(merged)],
                _ => vec![Range::Since(since)],
            };
            for range in ranges {
                // 조상이 아니면 그 뒤의 커밋이라는 말이 성립하지 않음
                if let Range::Since(c) = &range
                    && !matches!(repo.is_ancestor(c, &self.target), Ok(true))
                {
                    complete = false;
                }
                if !scanned.insert(range.key()) {
                    continue;
                }
                match self.hits(repo, &range, &wanted) {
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

    /// `range`에서 `wanted`에 걸리는 커밋과, 건너뛴 것이 없는지
    fn hits(
        &mut self,
        repo: &Session,
        range: &Range,
        wanted: &Wanted,
    ) -> Result<(Hits, bool), Error> {
        let key = (repo.git_dir().to_owned(), range.key());
        if let Some(scan) = self.kept.get(&key).filter(|s| s.wanted.covers(wanted)) {
            // 다시 읽었을 때와 같이 셈. 마감이 지났거나 남은 바이트가 모자라면 실패
            for bytes in scan.bytes {
                repo.charge(bytes)?;
            }
            return Ok((scan.pick(wanted), scan.all));
        }

        let mut all = Wanted::default();
        all.add(&self.expected);
        all.add(wanted);
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let scan = scan(repo, range, &self.target, all)?;
        let out = (scan.pick(wanted), scan.all);
        let size: u64 = scan.bytes.iter().sum();
        if self.held + size <= repo.limits().total_bytes {
            self.held += size;
            self.kept.insert(key, scan);
        }
        Ok(out)
    }
}

/// 한 문장의 근거들에 대한 반대 증거. `claim`은 답의 문장
pub fn related_to_claim(
    repo: &Repo,
    target: &CommitId,
    claim: &str,
    evidence: &[(&CodeRef, &CodeCheck)],
) -> Result<Search, Error> {
    History::new(target.clone()).related_to_claim(repo, claim, evidence)
}

type Hits = Vec<(String, BTreeSet<String>)>;

fn scan(repo: &Session, range: &Range, target: &CommitId, wanted: Wanted) -> Result<Scan, Error> {
    let (command, ends) = match range {
        // 병합 커밋은 부모마다 견줌. 한쪽을 그대로 고른 병합도 드러남
        Range::Since(since) => (
            ["log", "--diff-merges=separate"],
            vec![format!("{}..{}", since.as_str(), target.as_str())],
        ),
        Range::Diff(a) => (["diff-tree", "-r"], vec![a.read.clone(), a.merged.clone()]),
    };
    let log = |extra: &[&str]| {
        let mut args = command.to_vec();
        args.extend_from_slice(&[
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--submodule=short",
            "--no-relative",
            "--no-color",
            "--encoding=UTF-8",
            "-O/dev/null",
        ]);
        args.extend_from_slice(extra);
        args.push("--end-of-options");
        args.extend(ends.iter().map(String::as_str));
        repo.run(&args)
    };
    let names: HashSet<&str> = wanted
        .names
        .iter()
        .chain(&wanted.loose)
        .map(String::as_str)
        .collect();
    let mut foreign = Matcher::new(names.iter().copied().filter(|n| n.chars().all(is_foreign)));
    // 이름이 많으면 만드는 데도 시간이 듦
    repo.check_time()?;
    let mut hits: HashMap<String, Hit> = HashMap::new();
    let mut order = Vec::new();

    let mut meter = Meter { repo, bytes: 0 };
    let mut all = true;

    // 커밋 설명과 건드린 경로. `--raw`는 서브모듈을 모드로 알려 줌
    // 두 커밋의 차이에는 커밋 머리가 없음
    let (format, mut commit): (&[&str], _) = match range {
        Range::Since(_) => (&["--format=%x01%H%x00%B"], String::new()),
        Range::Diff(_) => (&[], range.key()),
    };
    if !commit.is_empty() {
        order.push(commit.clone());
    }
    let out = log(&[&["-z", "--raw"], format].concat())?;
    let mut bytes = [out.len() as u64, 0];
    let mut tokens = out.split(|b| *b == 0).map(String::from_utf8_lossy);
    while let Some(token) = tokens.next() {
        let token = token.trim_start_matches('\n');
        if let Some(hash) = token.strip_prefix('\u{1}') {
            commit = hash.to_owned();
            order.push(commit.clone());
            let message = tokens.next().unwrap_or_default();
            mentioned(&message, &names, &mut meter, |n| {
                keep(&mut hits, &commit, n, |h| &mut h.names);
                0
            })?;
        } else if !token.is_empty() {
            let Some(path) = tokens.next() else { break };
            // `:옛모드 새모드 …`. 서브모듈 안에서 무엇이 바뀌었는지는 볼 수 없음
            if token
                .split(' ')
                .take(2)
                .any(|mode| mode.trim_start_matches(':') == "160000")
            {
                keep(&mut hits, &commit, &path, |h| &mut h.submodules);
            }
            meter.add(path.len())?;
            if path.len() > MAX_TOKEN || path.matches('/').count() >= MAX_DEPTH {
                all = false;
                continue;
            }
            // 붙은 꼴의 파일 이름(`최대횟수설정.py`). 문서의 이름은 글월로 봄
            if !path.is_ascii() && !is_prose(extension(&path)) {
                foreign.find(
                    &path,
                    |n| meter.add(n),
                    |name| keep(&mut hits, &commit, name, |h| &mut h.in_code),
                )?;
            }
            // 경로 전체와 `/` 뒤의 끝부분들
            let tails =
                std::iter::once(&*path).chain(path.match_indices('/').map(|(i, _)| &path[i + 1..]));
            for tail in tails {
                meter.add(tail.len())?;
                if names.contains(tail) || wanted.paths.contains(tail) {
                    keep(&mut hits, &commit, tail, |h| &mut h.paths);
                }
            }
        }
    }

    // 바뀐 줄. `--text`로 저장소 속성이 차이를 숨기지 못하게 함
    let (format, mut commit): (&[&str], _) = match range {
        Range::Since(_) => (&["--format=%x01%H"], String::new()),
        Range::Diff(_) => (&[], range.key()),
    };
    let out = log(&[&["-p", "--text", "-U0"], format].concat())?;
    bytes[1] = out.len() as u64;
    // 지금 읽는 파일의 확장자와, `@@` 앞의 머리인지
    let mut kind = String::new();
    let mut header = true;
    for line in out.split(|b| *b == b'\n') {
        meter.add(line.len())?;
        if let Some(hash) = line.strip_prefix(b"\x01") {
            commit = String::from_utf8_lossy(hash).into_owned();
        } else if line.starts_with(b"diff --git ") {
            kind = extension(&String::from_utf8_lossy(line)).to_owned();
            header = true;
        } else if line.starts_with(b"@@") {
            header = false;
        } else if matches!(line.first(), Some(b'+' | b'-' | b' ')) {
            let line = String::from_utf8_lossy(line);
            let braced = line.trim_end().ends_with('{');
            mentioned(&line, &names, &mut meter, |n| {
                keep(&mut hits, &commit, n, |h| &mut h.names);
                // 이 커밋에서 이미 정의로 적은 이름은 다시 보지 않음
                let known = hits.get(&commit).is_some_and(|h| h.defined.contains(n));
                if known || !is_generic(n) {
                    return 0;
                }
                let at = n.as_ptr() as usize - line.as_ptr() as usize;
                let (found, read) = defines(&line, at, n.len(), braced);
                if found {
                    keep(&mut hits, &commit, n, |h| &mut h.defined);
                }
                read
            })?;
            let code = !header && !is_prose(&kind) && !is_comment(&kind, &line[1..]);
            mentioned_foreign(&line, &names, &mut foreign, code, &mut meter, |n, found| {
                let of: fn(&mut Hit) -> &mut BTreeSet<String> = match found {
                    Found::Word => |h| &mut h.names,
                    Found::Alone => |h| &mut h.alone,
                    Found::Code => |h| &mut h.in_code,
                };
                keep(&mut hits, &commit, n, of);
            })?;
        }
    }

    drop(foreign);
    drop(names);
    Ok(Scan {
        wanted,
        bytes,
        order,
        hits,
        all,
    })
}

/// 걸린 것을 한 번만 담음. 문장이 많으면 같은 것이 거듭 걸려 새로 만들지 않고 먼저 찾아봄
fn keep(
    hits: &mut HashMap<String, Hit>,
    commit: &str,
    found: &str,
    of: fn(&mut Hit) -> &mut BTreeSet<String>,
) {
    if !hits.contains_key(commit) {
        hits.insert(commit.to_owned(), Hit::default());
    }
    if let Some(hit) = hits.get_mut(commit) {
        let set = of(hit);
        if !set.contains(found) {
            set.insert(found.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Limits;
    use std::path::Path;
    use std::time::Duration;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    /// 근거 커밋 하나 뒤에 서로 다른 이름과 파일을 건드린 커밋들
    struct Shared {
        dir: tempfile::TempDir,
        claims: Vec<(&'static str, CodeRef, CodeCheck)>,
        target: CommitId,
    }

    impl Shared {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            let write = |name: &str, content: &str| std::fs::write(d.join(name), content).unwrap();
            let commit = |message: &str| {
                git(d, &["add", "-A"]);
                git(d, &["commit", "-q", "-m", message]);
                git(d, &["rev-parse", "HEAD"])
            };
            git(d, &["init", "-q", "-b", "main"]);
            write("a.ts", "const ALPHA = 1;\n");
            write("b.ts", "const BRAVO = 2;\n");
            write("c.ts", "const CHARLIE = 3;\n");
            let first = commit("처음");
            write("use.ts", "run(ALPHA);\n");
            commit("ALPHA를 씀");
            write("b.ts", "const BRAVO = 2;\nconst other = 0;\n");
            commit("b를 고침");
            write("use.ts", "run(ALPHA, CHARLIE, 값);\n");
            commit("BRAVO 이야기만 있는 설명");
            Self::of(
                dir,
                &[
                    ("첫째", &first, "a.ts"),
                    ("둘째", &first, "b.ts"),
                    ("셋째 값", &first, "c.ts"),
                ],
            )
        }

        /// 문장마다 (글, 근거 커밋, 그 커밋의 파일 첫 줄)
        fn of(dir: tempfile::TempDir, claims: &[(&'static str, &str, &str)]) -> Self {
            let head = git(dir.path(), &["rev-parse", "HEAD"]);
            let repo = Repo::open(dir.path()).unwrap();
            let target = repo.resolve_commit(&head).unwrap().unwrap();
            let claims = claims
                .iter()
                .map(|&(text, since, path)| {
                    let r = CodeRef {
                        commit: since.into(),
                        path: path.into(),
                        lines: [1, 1],
                        text: None,
                    };
                    let check = crate::check_code(&repo, &target, &r).unwrap();
                    (text, r, check)
                })
                .collect();
            Self {
                dir,
                claims,
                target,
            }
        }

        /// `steps`마다 파일을 쓰고 커밋 하나. 커밋 해시를 차례로 돌려줌
        fn history(steps: &[&[(&str, &str)]]) -> (tempfile::TempDir, Vec<String>) {
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            git(d, &["init", "-q", "-b", "main"]);
            let commits = steps
                .iter()
                .map(|files| {
                    for (name, content) in *files {
                        let path = d.join(name);
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::write(path, content).unwrap();
                    }
                    git(d, &["add", "-A"]);
                    git(d, &["commit", "-q", "-m", "변경"]);
                    git(d, &["rev-parse", "HEAD"])
                })
                .collect();
            (dir, commits)
        }

        fn repo(&self, limits: Limits) -> Repo {
            Repo::open(self.dir.path()).unwrap().with_limits(limits)
        }

        fn ask(&self, history: &mut History, i: usize, limits: Limits) -> Search {
            let (text, r, check) = &self.claims[i];
            history
                .related_to_claim(&self.repo(limits), text, &[(r, check)])
                .unwrap()
        }

        fn alone(&self, i: usize) -> Search {
            let (text, r, check) = &self.claims[i];
            let repo = self.repo(Limits::default());
            related_to_claim(&repo, &self.target, text, &[(r, check)]).unwrap()
        }

        fn expected(&self) -> History {
            let mut history = History::new(self.target.clone());
            for (text, r, check) in &self.claims {
                history.expect(text, &[(r, check)]);
            }
            history
        }
    }

    #[test]
    fn claims_on_the_same_commit_read_its_history_once() {
        let s = Shared::new();
        let mut history = s.expected();
        for i in 0..3 {
            let got = s.ask(&mut history, i, Limits::default());
            assert_eq!(got, s.alone(i), "{i}");
            assert!(got.complete && !got.related.is_empty(), "{i} {got:?}");
        }
        assert_eq!(history.reads, 1);
    }

    /// 미리 알리지 않은 이름은 보관한 것에서 찾았다고 하지 않고 다시 읽음
    #[test]
    fn a_claim_that_was_not_announced_is_still_searched_in_full() {
        let s = Shared::new();
        let mut history = History::new(s.target.clone());
        for i in [0, 1, 2, 0, 1, 2] {
            assert_eq!(s.ask(&mut history, i, Limits::default()), s.alone(i), "{i}");
        }
    }

    /// 보관한 이력을 써도 그 문장이 읽은 것으로 셈
    #[test]
    fn a_kept_history_still_counts_against_each_claims_bytes() {
        let s = Shared::new();
        let mut history = s.expected();
        assert!(s.ask(&mut history, 0, Limits::default()).complete);
        let small = Limits {
            total_bytes: 200,
            ..Limits::default()
        };
        let got = s.ask(&mut history, 1, small);
        assert!(!got.complete && got.related.is_empty(), "{got:?}");
        assert!(s.ask(&mut history, 2, Limits::default()).complete);
    }

    #[test]
    fn a_passed_deadline_is_not_answered_from_the_kept_history() {
        let s = Shared::new();
        let mut history = s.expected();
        assert!(s.ask(&mut history, 0, Limits::default()).complete);
        let none = Limits {
            time: Duration::ZERO,
            ..Limits::default()
        };
        let got = s.ask(&mut history, 1, none);
        assert!(!got.complete && got.related.is_empty(), "{got:?}");
    }

    /// 상한에 닿은 탐색은 보관하지 않음
    #[test]
    fn a_search_that_hit_a_limit_is_not_kept_for_the_next_claim() {
        let s = Shared::new();
        let mut history = s.expected();
        let small = Limits {
            total_bytes: 200,
            ..Limits::default()
        };
        assert!(!s.ask(&mut history, 0, small).complete);
        for i in [1, 0] {
            assert_eq!(s.ask(&mut history, i, Limits::default()), s.alone(i), "{i}");
        }
    }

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
        let got = mentioned(&line, &HashSet::new(), &mut meter, |_| 0);
        assert!(matches!(got, Err(Error::Timeout)), "{got:?}");
    }

    /// 건너뛴 경로가 있었다는 것은 보관한 것을 쓰는 문장에도 전해짐
    #[test]
    fn a_path_too_deep_to_read_stays_unfinished_for_the_second_claim() {
        let deep = format!("{}end.ts", "d/".repeat(70));
        let (dir, c) = Shared::history(&[
            &[
                ("a.ts", "const ALPHA = 1;\n"),
                ("b.ts", "const BRAVO = 2;\n"),
            ],
            &[(&deep, "x\n")],
        ]);
        let s = Shared::of(dir, &[("첫째", &c[0], "a.ts"), ("둘째", &c[0], "b.ts")]);
        let mut history = s.expected();
        for i in [0, 1] {
            let got = s.ask(&mut history, i, Limits::default());
            assert!(!got.complete, "{i} {got:?}");
            assert_eq!(got, s.alone(i), "{i}");
        }
        assert_eq!(history.reads, 1);
    }

    #[test]
    fn a_submodule_change_is_related_to_every_claim_that_shares_the_history() {
        let (lib, lib_commits) = Shared::history(&[&[("l.ts", "1\n")], &[("l.ts", "2\n")]]);
        let (dir, _) = Shared::history(&[&[
            ("a.ts", "const ALPHA = 1;\n"),
            ("b.ts", "const BRAVO = 2;\n"),
        ]]);
        let d = dir.path();
        let allow = ["-c", "protocol.file.allow=always"];
        let url = lib.path().display().to_string();
        git(
            d,
            &[&allow[..], &["submodule", "add", "-q", &url, "sub"]].concat(),
        );
        git(&d.join("sub"), &["checkout", "-q", &lib_commits[0]]);
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "서브모듈"]);
        let since = git(d, &["rev-parse", "HEAD"]);
        git(&d.join("sub"), &["checkout", "-q", &lib_commits[1]]);
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "올림"]);
        let s = Shared::of(dir, &[("첫째", &since, "a.ts"), ("둘째", &since, "b.ts")]);
        let mut history = s.expected();
        for i in [0, 1] {
            let got = s.ask(&mut history, i, Limits::default());
            assert_eq!(got.related.len(), 1, "{i} {got:?}");
            assert_eq!(got.related[0].matched, ["sub"], "{i}");
            assert_eq!(got, s.alone(i), "{i}");
        }
        assert_eq!(history.reads, 1);
    }

    /// 함께 훑어도 다른 문장의 근거 경로는 내 관련 변경이 아님
    #[test]
    fn a_path_cited_by_one_claim_does_not_match_another() {
        let (dir, c) = Shared::history(&[
            &[
                ("a.ts", "const ALPHA = 1;\n"),
                ("b.ts", "const BRAVO = 2;\n"),
            ],
            &[("a.ts", "const ALPHA = 1;\nconst other = 0;\n")],
        ]);
        let s = Shared::of(dir, &[("첫째", &c[0], "a.ts"), ("둘째", &c[0], "b.ts")]);
        let mut history = s.expected();
        assert_eq!(s.ask(&mut history, 0, Limits::default()).related.len(), 1);
        let got = s.ask(&mut history, 1, Limits::default());
        assert!(got.complete && got.related.is_empty(), "{got:?}");
        assert_eq!(history.reads, 1);
    }

    /// 같은 낱말을 한 문장은 백틱 안에, 다른 문장은 글에만 적어도 저마다의 결과가 나옴
    #[test]
    fn a_quoted_and_a_loose_korean_word_share_a_history_without_mixing() {
        let (dir, c) = Shared::history(&[
            &[("a.ts", "const ALPHA = 1;\n")],
            &[("doc.md", "이 설정 파일을 바꿈\n")],
        ]);
        let claims = ["`설정`", "설정 그대로"];
        let s = Shared::of(
            dir,
            &[(claims[0], &c[0], "a.ts"), (claims[1], &c[0], "a.ts")],
        );
        let mut history = s.expected();
        for i in [0, 1, 0] {
            let got = s.ask(&mut history, i, Limits::default());
            assert_eq!(got, s.alone(i), "{i}");
            assert_eq!(got.related.len(), usize::from(i == 0), "{i}");
        }
        assert_eq!(history.reads, 1);
    }

    /// 미리 알려 합치는 이름에는 상한이 있고, 담지 못한 문장도 같은 결과가 나옴
    #[test]
    fn the_names_announced_together_are_capped() {
        let s = Shared::new();
        let mut history = History::new(s.target.clone());
        let (_, r, check) = &s.claims[0];
        for i in 0..40 {
            let claim: String = (0..900).map(|j| format!("name_{i}_{j} ")).collect();
            history.expect(&claim, &[(r, check)]);
        }
        assert!(history.expected.names.len() <= MAX_SHARED_NAMES);
        for i in 0..3 {
            assert_eq!(s.ask(&mut history, i, Limits::default()), s.alone(i), "{i}");
        }
    }

    /// 보관 합계가 읽는 바이트의 상한을 넘으면 더 보관하지 않고 다시 읽음. 결과는 같음
    #[test]
    fn past_the_kept_total_a_history_is_read_again_with_the_same_result() {
        let filler = |name: &str| format!("ALPHA {name}\n").repeat(400);
        let (one, two) = (filler("one"), filler("two"));
        let (dir, c) = Shared::history(&[
            &[("a.ts", "const ALPHA = 1;\n")],
            &[("one.txt", &one)],
            &[("two.txt", &two)],
        ]);
        let s = Shared::of(dir, &[("첫째", &c[1], "a.ts"), ("둘째", &c[0], "a.ts")]);
        // 범위 하나는 읽을 수 있고 둘을 함께 보관하지는 못하는 크기
        let limits = Limits {
            total_bytes: 12 * 1024,
            ..Limits::default()
        };
        let mut history = s.expected();
        for (i, reads) in [(0, 1), (1, 2), (1, 3), (0, 3)] {
            let got = s.ask(&mut history, i, limits);
            assert!(got.complete && !got.related.is_empty(), "{i} {got:?}");
            assert_eq!(got, s.alone(i), "{i}");
            assert_eq!(history.reads, reads, "{i}");
        }
        assert!(history.held <= limits.total_bytes);
    }
}
