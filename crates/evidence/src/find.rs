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

/// 비밀값을 두는 파일의 이름
pub fn is_secret_path(path: &str) -> bool {
    path.split('/').any(|part| {
        let part = part.to_ascii_lowercase();
        let ends = [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".jks",
            ".keystore",
            ".tfstate",
            ".env",
        ];
        let starts = [
            ".env",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            "credentials",
            "secrets",
        ];
        let is = [".npmrc", ".netrc", ".pypirc", ".git-credentials"];
        ends.iter().any(|e| part.ends_with(e))
            || starts.iter().any(|s| part.starts_with(s))
            || is.contains(&part.as_str())
    })
}

impl Repo {
    /// 커밋에 있는 파일의 경로. 키 파일처럼 보이는 것은 뺌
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
            .filter(|p| !p.is_empty() && !is_secret_path(p))
            .map(str::to_owned)
            .collect())
    }

    /// `terms`가 글자 그대로(대소문자 무시) 든 조각. 서로 다른 낱말이 많이 든 것부터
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
        for (_, path, [start, end]) in windows {
            if out.len() == max {
                break;
            }
            let Some(blob) = session.file(at.as_str(), path)? else {
                continue;
            };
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
            if text.contains("PRIVATE KEY-----") {
                continue;
            }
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
            .map(|[commit, message]| Message {
                commit: String::from_utf8_lossy(commit).into_owned(),
                text: String::from_utf8_lossy(message)
                    .trim()
                    .chars()
                    .take(MAX_MESSAGE)
                    .collect(),
            })
            .filter(|m| !m.text.contains("PRIVATE KEY-----"))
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
        if is_secret_path(path) {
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

    #[test]
    fn key_and_env_files_are_recognized_in_any_folder() {
        for path in [
            ".env",
            "app/.env.local",
            "prod.env",
            "certs/server.PEM",
            "a/server.key",
            ".ssh/id_ed25519",
            "config/credentials.yml",
            "secrets/token.txt",
            ".npmrc",
            "infra/main.tfstate",
        ] {
            assert!(is_secret_path(path), "{path}");
        }
        for path in ["src/keyboard.ts", "environment.md", "src/monkey.rs"] {
            assert!(!is_secret_path(path), "{path}");
        }
    }
}
