//! 질문에 답할 근거 후보를 기준 커밋에서 찾음. 작업 폴더의 파일은 읽지 않음.
//!
//! 키 파일처럼 보이는 경로는 후보와 파일 목록에서 뺌

use crate::git::Session;
use crate::{CommitId, Error, Repo};
use std::collections::{BTreeMap, BTreeSet};

/// 찾은 줄의 앞뒤로 더 보여 주는 줄
const AROUND: u32 = 3;
/// 조각 하나의 줄 수
const MAX_LINES: u32 = 20;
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
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub commit: String,
    pub text: String,
}

/// 이름에 이것이 든 파일은 소스 파일일 수 있음
const SECRET_STEMS: [&str; 3] = ["credentials", "secrets", "service-account"];

/// 값을 적어 두는 일이 드문 소스 파일의 확장자. 셸 스크립트와 문서는 애매해 넣지 않음
const SOURCE: [&str; 17] = [
    "c", "cc", "cpp", "cs", "go", "h", "java", "js", "jsx", "kt", "php", "py", "rb", "rs", "swift",
    "ts", "tsx",
];

/// 점으로 나눈 둘째 조각부터 어디에 있어도 비밀 파일로 봄. `server.key.bak`, `x.tfstate.backup`
const SECRET_EXTENSIONS: [&str; 19] = [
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
];

/// 개인 키의 머리말 뒷부분
const KEY_HEADER: &str = "PRIVATE KEY-----";

/// 비밀값을 두는 파일이나 폴더. 대소문자를 가리지 않음
pub fn is_secret_path(path: &str) -> bool {
    let mut parts = path.split('/').map(str::to_ascii_lowercase).peekable();
    while let Some(part) = parts.next() {
        let part = part.trim_end_matches('~');
        let mut pieces = part.split('.');
        let stem = pieces.next().unwrap_or_default();
        let starts = [".env", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
        // 같은 이름의 소스 파일은 남김. 폴더는 안에 무엇이 있을지 몰라 뺌
        let source = parts.peek().is_none()
            && part
                .rsplit_once('.')
                .is_some_and(|(_, extension)| SOURCE.contains(&extension));
        if pieces.any(|p| SECRET_EXTENSIONS.contains(&p))
            || starts.iter().any(|s| part.starts_with(s))
            || stem == "kubeconfig"
            || part == ".docker"
            || part.starts_with(".docker.")
            || (!source && SECRET_STEMS.iter().any(|s| part.starts_with(s)))
        {
            return true;
        }
    }
    false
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
    /// 개인 키가 든 파일과 읽기 상한보다 큰 파일은 뺌
    pub fn find_lines(
        &self,
        at: &CommitId,
        terms: &[String],
        max: usize,
    ) -> Result<Vec<Snippet>, Error> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.session();
        let hits = hits(&session, at, terms)?;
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
        // 통째로 뺀 파일. 다시 읽지 않음
        let mut refused = BTreeSet::new();
        for (_, path, [start, end]) in windows {
            if out.len() == max {
                break;
            }
            if refused.contains(path) {
                continue;
            }
            let blob = match session.file(at.as_str(), path) {
                Ok(Some(blob)) => blob,
                Ok(None) | Err(Error::OutputTooLarge) => {
                    refused.insert(path);
                    continue;
                }
                Err(e) => return Err(e),
            };
            // 조각에 머리말이 없어도 파일 어디든 키가 있으면 뺌
            if blob
                .content
                .windows(KEY_HEADER.len())
                .any(|w| w == KEY_HEADER.as_bytes())
            {
                refused.insert(path);
                continue;
            }
            let mut all: Vec<&[u8]> = blob.content.split(|b| *b == b'\n').collect();
            if blob.content.ends_with(b"\n") {
                all.pop();
            }
            let end = end.min(all.len() as u32);
            if start > end {
                continue;
            }
            let part = &all[start as usize - 1..end as usize];
            let text: Option<Vec<&str>> = part
                .iter()
                .map(|l| std::str::from_utf8(l).ok().filter(|l| l.len() <= MAX_LINE))
                .collect();
            let Some(text) = text.map(|t| t.join("\n")) else {
                continue;
            };
            out.push(Snippet {
                path: path.to_owned(),
                lines: [start, end],
                text,
            });
        }
        Ok(out)
    }

    /// 설명에 `terms`가 든 커밋. 새것부터
    pub fn find_messages(
        &self,
        at: &CommitId,
        terms: &[String],
        max: usize,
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
            // 자르기 전의 설명 전체에서 봄
            .filter(|(_, message)| !message.contains(KEY_HEADER))
            .map(|(commit, message)| Message {
                commit: String::from_utf8_lossy(commit).into_owned(),
                text: message.trim().chars().take(MAX_MESSAGE).collect(),
            })
            .collect())
    }
}

/// 경로, 줄 번호, 그 줄에 든 낱말의 번호
type Hits = BTreeMap<String, BTreeMap<u32, BTreeSet<usize>>>;

fn hits(session: &Session, at: &CommitId, terms: &[String]) -> Result<Hits, Error> {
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
    for term in terms {
        args.extend(["-e", term]);
    }
    args.extend([at.as_str(), "--"]);
    let out = session.output(&args)?;
    // 1은 찾은 것이 없음
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(Error::Git("git grep이 실패함".to_owned()));
    }
    let lower: Vec<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    let prefix = format!("{}:", at.as_str());
    let mut hits = Hits::new();
    for record in out.stdout.split(|b| *b == b'\n') {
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
            .enumerate()
            .filter(|(_, t)| content.contains(t.as_str()))
            .map(|(i, _)| i);
        hits.entry(path.to_owned())
            .or_default()
            .entry(line)
            .or_default()
            .extend(found);
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::is_secret_path;
    use crate::{CommitId, Limits, Repo};
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn key_and_env_files_are_recognized_in_any_folder() {
        for path in [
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
            "secrets/loader.rs",
            "secrets.json",
            "secrets.sh",
            "Secrets.md",
            "service-account.json",
            "gcp/service-account-prod.yaml",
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
        ] {
            assert!(is_secret_path(path), "{path}");
        }
        for path in [
            "src/keyboard.ts",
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
        let found = repo.find_lines(&at, &terms, 10).unwrap();
        let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["ok.txt"]);
        assert_eq!(repo.find_messages(&at, &terms, 10).unwrap(), []);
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
        let found = repo.find_lines(&at, &["needle".to_owned()], 10).unwrap();
        let paths: Vec<&str> = found.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["ok.txt"]);
    }
}
