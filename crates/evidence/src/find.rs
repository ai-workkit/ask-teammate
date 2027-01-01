//! 질문에 답할 근거 후보를 기준 커밋에서 찾음. 작업 폴더의 파일은 읽지 않음.
//!
//! 키 파일처럼 보이는 경로는 후보와 파일 목록에서 뺌

use crate::git::{Session, is_repo_path};
use crate::{CommitId, Error, Repo};
use std::collections::{BTreeMap, BTreeSet};

/// 찾은 줄의 앞뒤로 더 보여 주는 줄
const AROUND: u32 = 3;
/// 조각 하나의 줄 수
const MAX_LINES: u32 = 20;
/// 문서를 통째로 나눌 때 조각 하나의 바이트. 가장 긴 줄(`MAX_LINE`)보다 큼
const MAX_PIECE: usize = 2048;
/// 이보다 긴 줄이 든 조각은 사람이 읽는 글이 아닌 것으로 봄
const MAX_LINE: usize = 500;
/// 커밋 설명 하나의 글자 수
const MAX_MESSAGE: usize = 1000;

/// 파일의 이어진 줄
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub path: String,
    /// 처음과 끝 줄 번호(1부터, 끝 포함)
    pub lines: [u32; 2],
    /// 원문. 근거를 판정할 때만 씀
    pub text: String,
    /// 같은 줄의 가린 글. 밖으로는 이것만 냄
    pub shown: String,
}

/// 찾은 조각
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub snippets: Vec<Snippet>,
    /// 읽은 것 가운데 개인 키 머리말이 있어 통째로 뺀 파일
    pub keyed: BTreeSet<String>,
    /// 검색 출력이 읽기 상한을 넘어 뺀 낱말
    pub common: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub commit: String,
    /// 가린 뒤에 자른 설명
    pub text: String,
}

/// 이 낱말이 든 이름은 비밀값을 두는 곳으로 봄
const SECRET_WORDS: [&str; 6] = [
    "secret",
    "secrets",
    "credential",
    "credentials",
    "password",
    "passwords",
];

/// 위 낱말이 든 이름이라도 남기는 소스와 문서의 확장자. 내용은 가림을 거침.
/// 셸 스크립트와 자료 파일은 값을 적어 두기 쉬워 넣지 않음
const SOURCE: [&str; 24] = [
    "c", "cc", "cjs", "cpp", "cs", "go", "h", "java", "js", "jsx", "kt", "md", "mjs", "php", "py",
    "rb", "rs", "swift", "ts", "tsx", "vue", "scala", "dart", "html",
];

/// `SOURCE` 가운데 코드가 아닌 문서. `env` 폴더에서는 남기지 않음
const DOCUMENTS: [&str; 2] = ["md", "html"];

/// 백업이나 편집 중 파일에 붙는 끝말. 원래 이름으로 견줌
const BACKUPS: [&str; 7] = ["~", ".bak", ".orig", ".old", ".save", ".swp", ".swo"];

/// 비밀값이 든 파일의 정해진 이름
const SECRET_FILES: [&str; 14] = [
    ".docker",
    ".kube",
    ".aws",
    ".ssh",
    ".my.cnf",
    ".s3cfg",
    ".secret",
    ".secrets",
    "wp-config.php",
    "auth.json",
    "key.properties",
    "keystore.properties",
    "rclone.conf",
    ".htpasswd",
];

/// 점으로 나눈 둘째 조각부터 어디에 있어도 비밀 파일로 봄. `server.key.bak`, `x.tfstate.backup`
const SECRET_EXTENSIONS: [&str; 20] = [
    "pem",
    "key",
    "p8",
    "p12",
    "pfx",
    "ppk",
    "jks",
    "keystore",
    "env",
    "tfvars",
    "tfstate",
    "kubeconfig",
    "npmrc",
    "netrc",
    "pypirc",
    "git-credentials",
    "pgpass",
    "htpasswd",
    "dockercfg",
    "asc",
];

/// 저장소의 글을 내보내기 전에 가리는 일. 파일과 설명은 자르기 전의 전체를 넘김.
/// 파일에서는 줄 수를 지켜야 하며, 달라지면 줄 번호가 어긋나 그 파일을 뺌
pub type Mask<'a> = &'a dyn Fn(&str) -> String;

/// 개인 키가 든 글. PEM과 PGP의 머리말
pub fn has_private_key(text: &[u8]) -> bool {
    [&b"PRIVATE KEY-----"[..], b"PRIVATE KEY BLOCK-----"]
        .iter()
        .any(|header| text.windows(header.len()).any(|w| w == *header))
}

/// `wg0.conf`처럼 열쇠가 든 WireGuard 설정
fn is_wireguard(name: &str) -> bool {
    name.strip_prefix("wg")
        .and_then(|rest| rest.strip_suffix(".conf"))
        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
}

/// 이름을 `-`, `_`, `.`로 나눈 낱말로 봄. `client_secret.json`, `service-account.yaml`
fn has_secret_word(name: &str) -> bool {
    let words: Vec<&str> = name.split(['-', '_', '.']).collect();
    let pair = |first: &str, second: &str| words.windows(2).any(|w| w == [first, second]);
    words.iter().any(|w| SECRET_WORDS.contains(w))
        || words.contains(&"serviceaccount")
        || pair("service", "account")
        || pair("private", "key")
}

/// 백업 끝말을 뗀 이름과, 그 가운데 편집 중 파일의 끝말이 있었는지
fn without_backup_ends(part: &str) -> (&str, bool) {
    let mut name = part;
    let mut swap = false;
    while let Some((rest, end)) = BACKUPS
        .iter()
        .find_map(|end| Some((name.strip_suffix(end)?, *end)))
        .filter(|(rest, _)| !rest.is_empty())
    {
        swap |= end == ".swp" || end == ".swo";
        name = rest;
    }
    (name, swap)
}

/// 비밀값을 두는 파일이나 폴더. 대소문자를 가리지 않음
pub fn is_secret_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    // 소스인지는 적힌 이름으로 봄. 백업은 소스로 치지 않음
    let extension = lower
        .rsplit('/')
        .next()
        .and_then(|file| file.rsplit_once('.'))
        .map_or("", |(_, extension)| extension);
    let source = SOURCE.contains(&extension);
    let code = source && !DOCUMENTS.contains(&extension);
    let names: Vec<(&str, bool)> = lower.split('/').map(without_backup_ends).collect();
    // 편집 중 파일은 앞에 점이 붙어 `.wp-config.php.swp`가 되지만, `.npmrc.swp`의 점은 원래 이름일
    // 수 있음. 점을 그대로 둔 이름과 하나, 둘 뗀 이름을 모두 견줌
    (0..=2).any(|dots| {
        let parts: Vec<&str> = names
            .iter()
            .map(|&(name, swap)| {
                let have = name.len() - name.trim_start_matches('.').len();
                &name[if swap { dots.min(have) } else { 0 }..]
            })
            .collect();
        has_secret_name(&parts, source, code)
    })
}

/// 백업 표시를 뗀 경로의 조각이 비밀 파일 규칙에 걸리는지
fn has_secret_name(parts: &[&str], source: bool, code: bool) -> bool {
    let file = parts.last().copied().unwrap_or_default();
    let whole = format!("/{}", parts.join("/"));
    ["/.config/gh/hosts.yml", "/.m2/settings.xml"]
        .iter()
        .any(|end| whole.ends_with(end))
        || file == "env"
        // `env` 폴더에는 소스가 흔해 코드만 남김
        || !code && parts.iter().any(|p| *p == "env" || p.starts_with("env."))
        || parts.iter().any(|&part| {
            let mut pieces = part.split('.');
            let stem = pieces.next().unwrap_or_default();
            let starts = [
                ".env",
                ".vault",
                ".docker.",
                "id_rsa",
                "id_dsa",
                "id_ecdsa",
                "id_ed25519",
            ];
            pieces.any(|p| SECRET_EXTENSIONS.contains(&p))
                || starts.iter().any(|s| part.starts_with(s))
                || SECRET_FILES.contains(&part)
                || stem == "kubeconfig"
                || part.ends_with("_rsa")
                || part.ends_with("deploy_key")
                || is_wireguard(part)
                || (!source && has_secret_word(part))
        })
}

/// AI와 화면에 낼 수 없는 경로
fn is_hidden_path(path: &str) -> bool {
    path.contains(char::is_control) || is_secret_path(path)
}

impl Repo {
    /// 커밋에 있는 파일의 경로. 키 파일처럼 보이는 것과 제어 문자가 든 것은 뺌
    pub fn files(&self, at: &CommitId) -> Result<Vec<String>, Error> {
        let out = self.session().run(&[
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            "--full-tree",
            at.as_str(),
        ])?;
        Ok(out
            .split(|b| *b == 0)
            .filter_map(|p| std::str::from_utf8(p).ok())
            .filter(|p| !p.is_empty() && !is_hidden_path(p))
            .map(str::to_owned)
            .collect())
    }

    /// `terms`가 글자 그대로(대소문자 무시) 든 조각. 서로 다른 낱말이 많이 든 것부터.
    /// 개인 키가 든 파일, 읽기 상한보다 큰 파일, UTF-8이 아닌 파일, 가린 뒤 줄 수가 달라진
    /// 파일은 뺌
    pub fn find_lines(
        &self,
        at: &CommitId,
        terms: &[String],
        max: usize,
        mask: Mask,
    ) -> Result<Lines, Error> {
        if terms.is_empty() {
            return Ok(Lines::default());
        }
        let session = self.session();
        // 검색 결과가 커도 파일을 읽을 몫이 남게 따로 셈
        let (hits, common) = hits(&session.with_fresh_bytes(), at, terms)?;
        let mut windows: Vec<(usize, &str, [u32; 2])> = Vec::new();
        for (path, lines) in &hits {
            let mut open: Option<([u32; 2], BTreeSet<usize>)> = None;
            for (&line, found) in lines {
                let start = line.saturating_sub(AROUND).max(1);
                let end = line.saturating_add(AROUND);
                match &mut open {
                    Some((w, terms)) if start <= w[1] + 1 && end < w[0] + MAX_LINES => {
                        w[1] = end;
                        terms.extend(found);
                    }
                    _ => {
                        if let Some((w, terms)) = open.replace(([start, end], found.clone())) {
                            windows.push((terms.len(), path, w));
                        }
                    }
                }
            }
            if let Some((w, terms)) = open {
                windows.push((terms.len(), path, w));
            }
        }
        windows.sort_by(|a, b| (b.0, a.1, a.2).cmp(&(a.0, b.1, b.2)));

        let mut out = Vec::new();
        let mut keyed = BTreeSet::new();
        // 파일마다 원문과 가린 글을 한 번만 만듦. 뺀 파일은 `None`
        let mut files: BTreeMap<&str, Option<Text>> = BTreeMap::new();
        for (_, path, [start, end]) in windows {
            if out.len() == max {
                break;
            }
            if !files.contains_key(path) {
                let file = read(&session, at, path, mask, &mut keyed)?;
                files.insert(path, file);
            }
            let Some(text) = &files[path] else {
                continue;
            };
            let original: Vec<&str> = lines(&text.original).collect();
            let end = end.min(original.len() as u32);
            if start > end {
                continue;
            }
            let part = &original[start as usize - 1..end as usize];
            if part.iter().any(|l| l.len() > MAX_LINE) {
                continue;
            }
            let shown: Vec<&str> = lines(&text.shown).collect();
            out.push(cut(path, &original, &shown, [start, end]));
        }
        Ok(Lines {
            snippets: out,
            keyed,
            common,
        })
    }

    /// `path`의 정한 줄. 빼는 파일은 `find_lines`와 같고, 없는 줄과 조각의 상한을 넘는 줄도 `None`
    pub fn lines_at(
        &self,
        at: &CommitId,
        path: &str,
        [start, end]: [u32; 2],
        mask: Mask,
    ) -> Result<Option<Snippet>, Error> {
        if !is_repo_path(path)
            || is_hidden_path(path)
            || start == 0
            || end < start
            || end - start >= MAX_LINES
        {
            return Ok(None);
        }
        let Some(text) = read(&self.session(), at, path, mask, &mut BTreeSet::new())? else {
            return Ok(None);
        };
        let original: Vec<&str> = lines(&text.original).collect();
        let shown: Vec<&str> = lines(&text.shown).collect();
        let fits = original
            .get(start as usize - 1..end as usize)
            .is_some_and(|cited| cited.iter().all(|l| l.len() <= MAX_LINE));
        Ok(fits.then(|| cut(path, &original, &shown, [start, end])))
    }

    /// `paths`의 파일을 처음부터 조각으로 나눈 것. 파일의 차례를 지킴. 빼는 파일은
    /// `find_lines`와 같음. 너무 긴 줄은 그 줄만 건너뜀
    pub fn whole_files(&self, at: &CommitId, paths: &[String], mask: Mask) -> Result<Lines, Error> {
        let session = self.session();
        let mut out = Lines::default();
        for path in paths {
            let Some(text) = read(&session, at, path, mask, &mut out.keyed)? else {
                continue;
            };
            let original: Vec<&str> = lines(&text.original).collect();
            let shown: Vec<&str> = lines(&text.shown).collect();
            let mut open: Option<([u32; 2], usize)> = None;
            for (number, line) in (1..).zip(&original) {
                let long = line.len() > MAX_LINE;
                let size = line.len() + 1;
                match &mut open {
                    Some((w, have))
                        if !long && number < w[0] + MAX_LINES && *have + size <= MAX_PIECE =>
                    {
                        w[1] = number;
                        *have += size;
                    }
                    _ => {
                        let next = (!long).then_some(([number, number], size));
                        if let Some((w, _)) = std::mem::replace(&mut open, next) {
                            out.snippets.push(cut(path, &original, &shown, w));
                        }
                    }
                }
            }
            if let Some((w, _)) = open {
                out.snippets.push(cut(path, &original, &shown, w));
            }
        }
        Ok(out)
    }

    /// 설명에 `terms`가 든 커밋. 새것부터
    pub fn find_messages(
        &self,
        at: &CommitId,
        terms: &[String],
        max: usize,
        mask: Mask,
    ) -> Result<Vec<Message>, Error> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let count = format!("--max-count={max}");
        let greps: Vec<String> = terms.iter().map(|t| format!("--grep={t}")).collect();
        let mut args = vec![
            "log",
            "-z",
            "--no-decorate",
            "--format=%H%x00%B",
            "-i",
            "-F",
            &count,
        ];
        args.extend(greps.iter().map(String::as_str));
        args.push(at.as_str());
        let out = self.session().run(&args)?;
        let fields: Vec<_> = out.split(|b| *b == 0).collect();
        let (pairs, _) = fields.as_chunks::<2>();
        Ok(pairs
            .iter()
            .map(|[commit, message]| (commit, String::from_utf8_lossy(message)))
            // 자르기 전의 설명 전체에서 보고 가림
            .filter(|(_, message)| !has_private_key(message.as_bytes()))
            .map(|(commit, message)| Message {
                commit: String::from_utf8_lossy(commit).into_owned(),
                text: mask(message.trim()).chars().take(MAX_MESSAGE).collect(),
            })
            .collect())
    }
}

/// 끝의 줄바꿈 뒤는 줄로 치지 않음
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.strip_suffix('\n').unwrap_or(text).split('\n')
}

/// 파일 전체의 원문과 가린 글. 줄 수가 같음
struct Text {
    original: String,
    shown: String,
}

/// 파일의 줄 가운데 `[start, end]`. 파일 안의 줄이어야 함
fn cut(path: &str, original: &[&str], shown: &[&str], [start, end]: [u32; 2]) -> Snippet {
    let range = start as usize - 1..end as usize;
    Snippet {
        path: path.to_owned(),
        lines: [start, end],
        text: original[range.clone()].join("\n"),
        shown: shown[range].join("\n"),
    }
}

/// 파일을 읽어 가림. 뺄 파일은 `None`이고 개인 키 때문이면 `keyed`에 담음
fn read(
    session: &Session,
    at: &CommitId,
    path: &str,
    mask: Mask,
    keyed: &mut BTreeSet<String>,
) -> Result<Option<Text>, Error> {
    let content = match session.file(at.as_str(), path) {
        Ok(Some(blob)) => blob.content,
        Ok(None) | Err(Error::OutputTooLarge) => return Ok(None),
        Err(e) => return Err(e),
    };
    if has_private_key(&content) {
        keyed.insert(path.to_owned());
        return Ok(None);
    }
    let Ok(original) = String::from_utf8(content) else {
        return Ok(None);
    };
    let shown = mask(&original);
    let same = lines(&shown).count() == lines(&original).count();
    Ok(same.then_some(Text { original, shown }))
}

/// 경로, 줄 번호, 그 줄에 든 낱말의 번호
type Hits = BTreeMap<String, BTreeMap<u32, BTreeSet<usize>>>;

/// 낱말을 한 번에 찾음. 출력이 상한을 넘으면 하나씩 찾아 넘는 낱말만 빼고 그 낱말을 알림
fn hits(session: &Session, at: &CommitId, terms: &[String]) -> Result<(Hits, Vec<String>), Error> {
    let mut hits = Hits::new();
    let mut common = Vec::new();
    match grep(session, at, terms) {
        Ok(out) => add_hits(session, at, terms, 0..terms.len(), &out, &mut hits)?,
        Err(Error::OutputTooLarge) => {
            // 상한을 넘겨 끊은 호출은 읽은 것으로 세지 않아 남은 몫이 그대로임
            for i in 0..terms.len() {
                match grep(session, at, &terms[i..=i]) {
                    Ok(out) => add_hits(session, at, terms, i..i + 1, &out, &mut hits)?,
                    Err(Error::OutputTooLarge) => common.push(terms[i].clone()),
                    Err(e) => return Err(e),
                }
            }
        }
        Err(e) => return Err(e),
    }
    Ok((hits, common))
}

fn grep(session: &Session, at: &CommitId, terms: &[String]) -> Result<Vec<u8>, Error> {
    let mut args = vec![
        "grep",
        "-n",
        "-I",
        "-z",
        "-i",
        "-F",
        "--no-color",
        "--no-column",
        "--no-textconv",
        "--no-recurse-submodules",
    ];
    // 괄호로 묶으면 `git grep`이 줄마다 견줌. 묶지 않으면 걸릴 줄을 미리 건너뛰어 찾는데, 걸리는
    // 줄이 많고 드물거나 없는 낱말이 섞이면 큰 파일에서 파일 크기의 제곱으로 느려짐
    args.push("(");
    for term in terms {
        args.extend(["-e", term]);
    }
    args.extend([")", at.as_str(), "--"]);
    let out = session.output(&args)?;
    // 1은 찾은 것이 없음
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(Error::Git("git grep이 실패함".to_owned()));
    }
    Ok(out.stdout)
}

/// `asked`는 이 출력을 낸 낱말의 번호
fn add_hits(
    session: &Session,
    at: &CommitId,
    terms: &[String],
    asked: std::ops::Range<usize>,
    out: &[u8],
    hits: &mut Hits,
) -> Result<(), Error> {
    let lower: Vec<(usize, String)> = asked.map(|i| (i, terms[i].to_lowercase())).collect();
    let prefix = format!("{}:", at.as_str());
    for record in out.split(|b| *b == b'\n') {
        session.check_time()?;
        let mut fields = record.splitn(3, |b| *b == 0);
        let (Some(name), Some(line), Some(content)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = std::str::from_utf8(name)
            .ok()
            .and_then(|n| n.strip_prefix(&prefix));
        let line = std::str::from_utf8(line).ok().and_then(|l| l.parse().ok());
        let (Some(path), Some(line)) = (path, line) else {
            continue;
        };
        if is_hidden_path(path) {
            continue;
        }
        let content = String::from_utf8_lossy(content).to_lowercase();
        let found = lower
            .iter()
            .filter(|(_, t)| content.contains(t.as_str()))
            .map(|(i, _)| *i);
        hits.entry(path.to_owned())
            .or_default()
            .entry(line)
            .or_default()
            .extend(found);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Mask, is_secret_path};
    use crate::{CommitId, Limits, Repo};
    use std::path::Path;
    use std::process::Command;

    /// 가릴 것이 없는 글을 보는 시험에서만 씀
    const AS_IS: Mask = &|text| text.to_owned();

    /// `<`와 `>` 사이를 줄 수를 지키며 가림
    fn between_angles(text: &str) -> String {
        let mut hidden = false;
        text.chars()
            .map(|c| {
                hidden = (hidden || c == '<') && c != '>';
                if hidden && c != '<' && c != '\n' {
                    '*'
                } else {
                    c
                }
            })
            .collect()
    }

    #[test]
    fn a_folder_belongs_to_the_repository_by_the_first_git_above_it() {
        let top = tempfile::tempdir().unwrap();
        let repo_dir = top.path().join("repo");
        let tree = top.path().join("tree");
        let other = repo_dir.join("vendor/other");
        std::fs::create_dir_all(repo_dir.join("src")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&repo_dir, &["init", "-q"]);
        git(&repo_dir, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(
            &repo_dir,
            &["worktree", "add", "-q", tree.to_str().unwrap()],
        );
        git(&other, &["init", "-q"]);
        for opened in [&repo_dir, &tree] {
            let repo = Repo::open(opened).unwrap();
            assert!(repo.owns(&repo_dir) && repo.owns(&repo_dir.join("src")) && repo.owns(&tree));
            assert!(!repo.owns(&other), "안에 든 다른 저장소");
            assert!(!repo.owns(top.path()) && !repo.owns(&repo_dir.join("gone")));
            assert!(!repo.owns(std::path::Path::new("src")) || opened == &repo_dir);
            let dirs = repo.work_dirs();
            assert_eq!(dirs.len(), 2, "{dirs:?}");
        }
    }

    /// 저장소를 가리키기만 하고 저장소가 되돌려 가리키지 않는 폴더는 남임
    #[test]
    fn a_folder_that_only_claims_to_belong_is_not_the_repository() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path().canonicalize().unwrap();
        let repo_dir = top.join("repo");
        let tree = top.join("tree");
        std::fs::create_dir(&repo_dir).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&repo_dir, &["init", "-q"]);
        git(&repo_dir, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(
            &repo_dir,
            &["worktree", "add", "-q", tree.to_str().unwrap()],
        );
        let ours = repo_dir.join(".git");
        let entry = ours.join("worktrees/tree");
        let forged = |name: &str| {
            let dir = top.join(name);
            std::fs::create_dir(&dir).unwrap();
            dir
        };
        // `.git` 파일이 저장소나 남의 작업 폴더 자리를 가리킴
        let points_at_us = forged("points-at-us");
        std::fs::write(
            points_at_us.join(".git"),
            format!("gitdir: {}\n", ours.display()),
        )
        .unwrap();
        let points_at_tree = forged("points-at-tree");
        std::fs::write(
            points_at_tree.join(".git"),
            format!("gitdir: {}\n", entry.display()),
        )
        .unwrap();
        // 자기 `.git` 폴더의 `commondir`이 저장소를 가리킴
        let borrows = forged("borrows");
        git(&borrows, &["init", "-q"]);
        std::fs::write(
            borrows.join(".git/commondir"),
            format!("{}\n", ours.display()),
        )
        .unwrap();
        // `.git`이 저장소의 것을 가리키는 링크
        let linked = forged("linked");
        std::os::unix::fs::symlink(&ours, linked.join(".git")).unwrap();

        let repo = Repo::open(&repo_dir).unwrap();
        assert!(repo.owns(&tree) && repo.owns(&repo_dir));
        for dir in [&points_at_us, &points_at_tree, &borrows, &linked] {
            assert!(!repo.owns(dir), "{dir:?}");
        }
        assert_eq!(repo.work_dirs(), [repo_dir.clone(), tree.clone()]);
        // 꾸민 폴더를 열어도 저장소의 것을 제 것으로 보지 않음
        for dir in [&points_at_us, &points_at_tree, &borrows, &linked] {
            let Ok(opened) = Repo::open(dir) else {
                continue;
            };
            assert!(!opened.owns(&repo_dir) && !opened.owns(&tree), "{dir:?}");
            assert!(!opened.work_dirs().contains(&repo_dir), "{dir:?}");
        }
        // 지운 작업 폴더는 저장소의 것인지 알 수 없음
        std::fs::remove_dir_all(&tree).unwrap();
        assert!(!repo.owns(&tree));
        assert_eq!(repo.work_dirs(), [repo_dir]);
    }

    /// 비밀 파일로 빠져야 하는 경로
    const SECRET_SAMPLES: &[&str] = &[
        "secret.yaml",
        "db-secret.yaml",
        "app-secrets.yaml",
        ".secret",
        ".secrets",
        "prod-credentials.json",
        "credential.json",
        "client_secret.json",
        "client_secret_123.apps.googleusercontent.com.json",
        "service_account.json",
        "gcp-service-account.json",
        "env",
        "env.production",
        "env.sh",
        ".kube/config",
        ".aws/config",
        ".vault-token",
        ".vault_pass",
        "deploy_rsa",
        "home/.config/gh/hosts.yml",
        ".my.cnf",
        ".s3cfg",
        "passwords.txt",
        "private_key.txt",
        "private-key.txt",
        "key.properties",
        "keystore.properties",
        "rclone.conf",
        "wg0.conf",
        "pgp.asc",
        "github_deploy_key",
        "auth.json",
        "src/secrets/values.yaml",
        ".env",
        "app/.env.local",
        "prod.env",
        "prod.env.bak",
        "certs/server.PEM",
        "a/server.key",
        "a/server.key.bak",
        "a/server.key~",
        "AuthKey.p8",
        "putty.ppk.old",
        ".ssh/id_ed25519",
        "id_dsa",
        "old/id_ecdsa.bak",
        "config/Credentials.yml",
        "credentials",
        "secrets/token.txt",
        "secrets.json",
        "secrets.sh",
        "service-account.json",
        "gcp/service-account-prod.yaml",
        "wp-config.php",
        ".env.swp",
        "app/.env.local.swp",
        "env~",
        "config/env~",
        ".m2/settings.xml~",
        "home/.m2/settings.xml.bak",
        "wp-config.php~",
        "wp-config.php.bak",
        "wp-config.php.orig",
        "wp-config.php.old",
        "wp-config.php.save",
        ".wp-config.php.swp",
        "wp-config.php.bak~",
        "WP-CONFIG.PHP.BAK",
        ".ENV",
        ".ENV.BAK",
        ".config/gh/hosts.yml.old",
        "auth.json.save",
        "secrets.rs.bak",
        "env/prod.yaml",
        "env.d/db.conf",
        "env/production",
        "env.d/base.yml",
        "env/README.txt",
        "env/notes.md",
        "env/page.html",
        "src/env",
        "db/reset_password.sql",
        "db/reset_password.SQL",
        "secrets/dump.sql",
        "site/WP-Config.php",
        ".m2/settings.xml",
        "home/.m2/settings.xml",
        "config/env",
        ".npmrc",
        "a/.netrc",
        ".pypirc.bak",
        ".git-credentials",
        ".pgpass",
        "web/.htpasswd",
        ".dockercfg",
        ".docker/config.json",
        "infra/main.tfstate",
        "infra/main.tfstate.backup",
        "infra/terraform.tfstate.1700000000.backup",
        "prod.tfvars",
        "prod.auto.TFVARS.json",
        "kubeconfig",
        "kubeconfig.yaml",
        "ops/prod.kubeconfig",
    ];

    /// 백업이나 편집 중 파일이 되어도 빠짐. vim은 이름 앞에 점을 하나 붙임
    #[test]
    fn a_backup_or_swap_file_of_a_secret_is_left_out_too() {
        let extra = [
            ".npmrc",
            ".netrc",
            ".pgpass",
            ".pypirc",
            ".git-credentials",
            ".dockercfg",
            ".vault-token",
            ".envrc",
            ".env",
            ".my.cnf",
            ".s3cfg",
            "wp-config.php",
        ];
        let mut missed = Vec::new();
        for path in SECRET_SAMPLES.iter().chain(&extra) {
            let (folder, name) = path.split_at(path.rfind('/').map_or(0, |i| i + 1));
            let mut variants = vec![
                format!("{folder}.{name}.swp"),
                format!("{folder}.{name}.swo"),
            ];
            for end in [
                "~", ".bak", ".orig", ".old", ".save", ".swp", ".swo", ".bak~",
            ] {
                variants.push(format!("{path}{end}"));
            }
            missed.extend(variants.into_iter().filter(|v| !is_secret_path(v)));
        }
        assert!(missed.is_empty(), "{}: {missed:?}", missed.len());
    }

    #[test]
    fn key_and_env_files_are_recognized_in_any_folder() {
        for path in SECRET_SAMPLES {
            assert!(is_secret_path(path), "{path}");
        }
        for path in [
            "src/secrets/loader.rs",
            "packages/credentials/index.mjs",
            "src/secrets/README.md",
            "app/secrets/Form.vue",
            "docs/password-policy.md",
            "src/env.ts",
            "src/secret_store.py",
            "nginx.conf",
            "src/rsa.rs",
            "config/environment.yml",
            "tokenizer.json",
            "src/keyboard.ts",
            "src/env/server.ts",
            "src/env.ts",
            "db/schema.sql",
            "app/Main.kt.bak",
            "maven/settings.xml",
            "app/Secrets.scala",
            "lib/credentials.dart",
            "web/password.html",
            "src/key.rs",
            "environment.md",
            "src/monkey.rs",
            "src/secrets.rs",
            "app/Credentials.java",
            "pkg/credentials_test.go",
            "lib/service-account.ts",
            "docker/README.md",
        ] {
            assert!(!is_secret_path(path), "{path}");
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn head(repo: &Repo, d: &Path) -> CommitId {
        let head = git(d, &["rev-parse", "HEAD"]);
        repo.resolve_commit(&head).unwrap().unwrap()
    }

    /// 조각과 커밋 설명이 덩어리 가운데를 잘라 내도 개인 키가 든 것은 통째로 뺌
    #[test]
    fn a_private_key_anywhere_keeps_the_whole_file_or_message_out() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        // 시험 파일 자체가 점검에 걸리지 않게 머리말을 이어 붙임
        let header = ["-----BEGIN ", "PRIVATE KEY", "-----"].concat();
        let body = "bWFkZS11cA==\n".repeat(30);
        std::fs::write(
            d.join("notes.txt"),
            format!("{header}\n{body}needle\n{body}"),
        )
        .unwrap();
        std::fs::write(d.join("ok.txt"), "needle\n").unwrap();
        git(d, &["add", "-A"]);
        let message = format!("needle\n\n{}\n{header}\n", "x".repeat(2000));
        git(d, &["commit", "-q", "-m", &message]);
        let repo = Repo::open(d).unwrap();
        let at = head(&repo, d);
        let terms = ["needle".to_owned()];
        let found = repo.find_lines(&at, &terms, 10, AS_IS).unwrap().snippets;
        let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["ok.txt"]);
        assert_eq!(repo.find_messages(&at, &terms, 10, AS_IS).unwrap(), []);
    }

    /// 읽기 상한보다 큰 파일에서 걸려도 나머지는 찾음
    #[test]
    fn a_file_too_large_to_read_does_not_end_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.lock"), "needle\n".repeat(100)).unwrap();
        std::fs::write(d.join("ok.txt"), "needle\n").unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "c"]);
        let limits = Limits {
            file_bytes: 64,
            ..Default::default()
        };
        let repo = Repo::open(d).unwrap().with_limits(limits);
        let at = head(&repo, d);
        let found = repo
            .find_lines(&at, &["needle".to_owned()], 10, AS_IS)
            .unwrap()
            .snippets;
        let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["ok.txt"]);
    }

    #[test]
    fn a_pgp_private_key_block_is_kept_out_too() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        let header = ["-----BEGIN PGP ", "PRIVATE KEY", " BLOCK-----"].concat();
        std::fs::write(d.join("notes.txt"), format!("needle\n{header}\nbWFkZQ==\n")).unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", &format!("needle\n\n{header}\n")]);
        let repo = Repo::open(d).unwrap();
        let at = head(&repo, d);
        let terms = ["needle".to_owned()];
        assert_eq!(
            repo.find_lines(&at, &terms, 10, AS_IS).unwrap().snippets,
            []
        );
        assert_eq!(repo.find_messages(&at, &terms, 10, AS_IS).unwrap(), []);
    }

    /// 문서를 통째로 나누면 너무 긴 줄 말고는 빠지거나 겹치는 줄이 없음
    #[test]
    fn whole_files_are_cut_into_pieces_without_gaps_except_long_lines() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        let wide = format!("{}\n", "x".repeat(400)).repeat(6);
        let file = format!("{}{}\n{wide}", "short\n".repeat(25), "y".repeat(501));
        std::fs::write(d.join("a.md"), file).unwrap();
        std::fs::write(d.join("empty.md"), "").unwrap();
        std::fs::write(d.join("b.md"), "<v>\n").unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "c"]);
        let repo = Repo::open(d).unwrap();
        let at = head(&repo, d);
        let paths = ["b.md", "a.md", "gone.md"].map(str::to_owned);
        let found = repo.whole_files(&at, &paths, &between_angles).unwrap();
        let got: Vec<(&str, [u32; 2])> = found
            .snippets
            .iter()
            .map(|s| (s.path.as_str(), s.lines))
            .collect();
        let expected = [
            ("b.md", [1, 1]),
            ("a.md", [1, 20]),
            ("a.md", [21, 25]),
            ("a.md", [27, 31]),
            ("a.md", [32, 32]),
        ];
        assert_eq!(got, expected);
        assert_eq!(found.snippets[0].text, "<v>");
        assert_eq!(found.snippets[0].shown, "<*>");
    }

    /// 줄을 정해 꺼낼 때도 파일 전체를 먼저 가리고, 내지 않는 파일과 줄은 내지 않음
    #[test]
    fn cited_lines_are_masked_as_a_whole_file_and_hidden_ones_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        let repo = Repo::open(d).unwrap();
        assert_eq!(repo.head().unwrap(), None);
        let file = format!("<a\nb>\nc\n{}\n{}", "y".repeat(501), "z\n".repeat(30));
        std::fs::write(d.join("a.txt"), file).unwrap();
        std::fs::write(d.join("server.key"), "c\n").unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "c"]);
        std::fs::write(d.join("later.txt"), "c\n").unwrap();
        let at = repo.head().unwrap().unwrap();
        assert_eq!(at, head(&repo, d));
        let cited = |path: &str, lines| repo.lines_at(&at, path, lines, &between_angles).unwrap();
        let found = cited("a.txt", [2, 3]).unwrap();
        assert_eq!((found.lines, found.text.as_str()), ([2, 3], "b>\nc"));
        assert!(!found.shown.contains('b'), "{found:?}");
        assert!(cited("a.txt", [5, 24]).is_some());
        for (path, lines) in [
            ("a.txt", [0, 1]),
            ("a.txt", [3, 2]),
            ("a.txt", [3, 4]),
            ("a.txt", [5, 25]),
            ("a.txt", [34, 35]),
            ("server.key", [1, 1]),
            ("later.txt", [1, 1]),
            ("../a.txt", [1, 1]),
            ("-a", [1, 1]),
        ] {
            assert_eq!(cited(path, lines), None, "{path} {lines:?}");
        }
    }

    /// 조각의 경계에 걸리거나 여러 줄인 값도 파일 전체를 먼저 가려서 놓치지 않음
    #[test]
    fn the_whole_file_is_masked_before_it_is_cut_and_keeps_its_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        // 값은 2줄에서 시작해 12줄에서 끝나고 조각은 그 가운데부터임
        let value = "hidden\n".repeat(10);
        let file = format!("top\n<{value}>\n1\nneedle\n");
        std::fs::write(d.join("a.txt"), &file).unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "c"]);
        let repo = Repo::open(d).unwrap();
        let at = head(&repo, d);
        let terms = ["needle".to_owned()];
        let found = repo
            .find_lines(&at, &terms, 10, &between_angles)
            .unwrap()
            .snippets;
        assert_eq!(found[0].lines, [11, 14]);
        assert!(found[0].text.starts_with("hidden\n>"), "{found:?}");
        assert_eq!(found[0].shown, "******\n>\n1\nneedle");

        // 줄 수가 달라지면 줄 번호를 믿을 수 없어 그 파일을 뺌
        let joins = |text: &str| text.replace("hidden\nhidden", "***");
        assert_eq!(
            repo.find_lines(&at, &terms, 10, &joins).unwrap().snippets,
            []
        );
    }

    /// 자르는 자리에 걸친 값도 설명 전체를 먼저 가려서 앞부분이 남지 않음
    #[test]
    fn a_commit_message_is_masked_before_it_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        git(d, &["add", "-A"]);
        let message = format!("needle {}<{}>", "x".repeat(980), "secret".repeat(10));
        git(d, &["commit", "-q", "-m", &message]);
        let repo = Repo::open(d).unwrap();
        let at = head(&repo, d);
        let terms = ["needle".to_owned()];
        // 닫는 글자까지 있어야 가리는 가림. 자른 뒤에 가리면 걸리지 않음
        let whole = |text: &str| match text.contains('>') {
            true => between_angles(text),
            false => text.to_owned(),
        };
        let found = repo.find_messages(&at, &terms, 10, &whole).unwrap();
        assert_eq!(found[0].text.len(), 1000);
        assert!(!found[0].text.contains("secret"), "{}", found[0].text);
    }

    /// 흔한 낱말 하나 때문에 검색 전체가 끝나지 않음
    #[test]
    fn a_term_too_common_to_read_is_left_out_and_the_rest_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("big.txt"), "common\n".repeat(1000)).unwrap();
        std::fs::write(d.join("ok.txt"), "rare\n").unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "c"]);
        let limits = Limits {
            total_bytes: 4096,
            ..Default::default()
        };
        let repo = Repo::open(d).unwrap().with_limits(limits);
        let at = head(&repo, d);
        let terms = ["common".to_owned(), "rare".to_owned()];
        let found = repo.find_lines(&at, &terms, 10, AS_IS).unwrap();
        let paths: Vec<&str> = found.snippets.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["ok.txt"]);
        assert_eq!(found.common, ["common"]);
    }
}
