//! 이미 받아 둔 ref와 커밋에서 파일을 읽음. 원격에서 받지 않음

use crate::git::{CommitId, Error, Repo, is_repo_path};
use std::collections::BTreeSet;

/// 받아 둔 ref 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRef {
    pub name: String,
    /// 커밋이 아닌 것을 가리키면 없음
    pub commit: Option<CommitId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// 커밋에 없거나, 부분 복제라 받아 두지 않음
    Missing,
    /// `Limits::file_bytes`보다 큼
    TooLarge,
    Content(Vec<u8>),
}

fn lines(out: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(out);
    text.lines().map(str::to_owned).collect()
}

impl Repo {
    /// `prefix`와 같거나 그 아래인 ref. 새것부터
    pub fn refs_under(&self, prefix: &str) -> Result<Vec<StoredRef>, Error> {
        let out = self.session().run(&[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname) %(objecttype) %(objectname)",
            "--",
            prefix,
        ])?;
        Ok(lines(&out)
            .iter()
            .filter_map(|line| {
                let mut parts = line.split(' ');
                let (name, kind, id) = (parts.next()?, parts.next()?, parts.next()?);
                Some(StoredRef {
                    name: name.to_owned(),
                    commit: (kind == "commit").then(|| CommitId(id.to_owned())),
                })
            })
            .collect())
    }

    /// 커밋 안의 모든 폴더
    pub fn folders(&self, at: &CommitId) -> Result<Vec<String>, Error> {
        let args = ["ls-tree", "-r", "-d", "-z", "--name-only", "--full-tree"];
        let out = self.session().run(&[&args[..], &[at.as_str()]].concat())?;
        Ok(out
            .split(|b| *b == 0)
            .filter(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect())
    }

    /// 커밋과 경로마다의 파일. 차례는 `asked`와 같음
    pub fn read_stored(&self, asked: &[(&CommitId, String)]) -> Result<Vec<Stored>, Error> {
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        if asked.iter().any(|(_, path)| !is_repo_path(path)) {
            return Err(Error::Git("저장소 안의 경로가 아님".to_owned()));
        }
        let session = self.session();
        let names: String = asked
            .iter()
            .map(|(commit, path)| format!("{}:{path}\n", commit.as_str()))
            .collect();
        let heads = session.run_with(&["cat-file", "--batch-check"], Some(names))?;
        let heads = lines(&heads);
        if heads.len() != asked.len() {
            return Err(Error::Git("cat-file의 답이 물은 수와 다름".to_owned()));
        }
        // 읽기 전에 크기를 봄
        let found: Vec<Option<(&str, u64)>> = heads
            .iter()
            .map(|head| {
                let (rest, size) = head.rsplit_once(' ')?;
                Some((rest.strip_suffix(" blob")?, size.parse().ok()?))
            })
            .collect();
        let limit = session.limits().file_bytes;
        let ids: Vec<&str> = found
            .iter()
            .flatten()
            .filter(|(_, size)| *size <= limit)
            .map(|(id, _)| *id)
            .collect();
        let blobs = session.blobs(&ids)?;
        Ok(found
            .iter()
            .map(|found| match found {
                None => Stored::Missing,
                Some((id, _)) => blobs
                    .get(*id)
                    .map_or(Stored::TooLarge, |content| Stored::Content(content.clone())),
            })
            .collect())
    }

    /// 그 커밋들까지의 이력에서 커밋을 쓴 사람의 이름
    pub fn authors(&self, at: &BTreeSet<&str>) -> Result<BTreeSet<String>, Error> {
        let tips = at.iter().map(|commit| format!("{commit}\n")).collect();
        let args = ["log", "--format=%an", "--stdin"];
        let out = self.session().run_with(&args, Some(tips))?;
        Ok(lines(&out).into_iter().collect())
    }

    /// 설명에 `<key>: <값>` 줄이 있는 커밋과 그 값. 새것부터
    pub fn commits_naming(
        &self,
        at: &CommitId,
        key: &str,
    ) -> Result<Vec<(CommitId, String)>, Error> {
        let start = format!("{key}: ");
        let grep = format!("--grep={start}");
        let format = "--format=%H%x00%B";
        let args = ["log", "-z", "--no-decorate", format, "-F", &grep];
        let out = self.session().run(&[&args[..], &[at.as_str()]].concat())?;
        let fields: Vec<_> = out.split(|b| *b == 0).collect();
        let mut named = Vec::new();
        for [commit, message] in fields.as_chunks::<2>().0 {
            let commit = CommitId(String::from_utf8_lossy(commit).into_owned());
            for line in String::from_utf8_lossy(message).lines() {
                if let Some(value) = line.strip_prefix(&start) {
                    named.push((commit.clone(), value.trim().to_owned()));
                }
            }
        }
        Ok(named)
    }

    /// 커밋이 고친 파일의 수와, 그 가운데 `target`에서 내용이 다른 것의 수
    pub fn changed_since(
        &self,
        commit: &CommitId,
        target: &CommitId,
    ) -> Result<(usize, usize), Error> {
        let session = self.session();
        let names = |args: &[&str]| -> Result<BTreeSet<Vec<u8>>, Error> {
            let out = session.run(args)?;
            Ok(out
                .split(|b| *b == 0)
                .map(|name| name.trim_ascii_start().to_vec())
                .filter(|name| !name.is_empty())
                .collect())
        };
        let touched = names(&[
            "log",
            "-1",
            "-z",
            "--format=",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--root",
            "--diff-merges=first-parent",
            commit.as_str(),
        ])?;
        let now = names(&[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            commit.as_str(),
            target.as_str(),
        ])?;
        Ok((touched.len(), touched.intersection(&now).count()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::Fixture;

    fn repo(f: &Fixture) -> (Repo, CommitId) {
        let repo = Repo::open(&f.path()).unwrap();
        let head = repo.resolve_commit(&f.head()).unwrap().unwrap();
        (repo, head)
    }

    #[test]
    fn refs_under_a_name_are_listed_with_what_they_point_at() {
        let f = Fixture::new();
        f.write("a", "1\n");
        f.commit("처음");
        let blob = f.git(&["rev-parse", "HEAD:a"]);
        f.git(&["update-ref", "refs/store/x/1", "HEAD"]);
        f.git(&["update-ref", "refs/store/x/2", &blob]);
        f.git(&["update-ref", "refs/storehouse/3", "HEAD"]);
        let (repo, head) = repo(&f);
        let mut got = repo.refs_under("refs/store/").unwrap();
        got.sort_by(|a, b| a.name.cmp(&b.name));
        let want = [("refs/store/x/1", Some(head)), ("refs/store/x/2", None)];
        let want = want.map(|(name, commit)| StoredRef {
            name: name.to_owned(),
            commit,
        });
        assert_eq!(got, want);
    }

    #[test]
    fn missing_and_large_files_are_told_apart_and_keep_their_order() {
        let f = Fixture::new();
        f.write("d e/a", "가나\n");
        f.write("big", "12345678901\n");
        f.commit("처음");
        let (repo, head) = repo(&f);
        assert_eq!(repo.folders(&head).unwrap(), ["d e"]);
        let repo = repo.with_limits(crate::Limits {
            file_bytes: 10,
            ..crate::Limits::default()
        });
        let asked = ["big", "none", "d e", "d e/a"].map(|p| (&head, p.to_owned()));
        let got = repo.read_stored(&asked).unwrap();
        let want = [
            Stored::TooLarge,
            Stored::Missing,
            Stored::Missing,
            Stored::Content("가나\n".into()),
        ];
        assert_eq!(got, want);
        for path in ["../a", "a\nb", "-a", ""] {
            assert!(repo.read_stored(&[(&head, path.to_owned())]).is_err());
        }
    }

    #[test]
    fn commits_are_found_by_the_line_they_carry_in_any_paragraph() {
        let f = Fixture::new();
        let squash = f.commit("합침\n\n* 하나\n\nKey: aa\n\n* 둘\n\nKey: bb");
        f.commit("글 가운데의 Key: cc는 아님");
        let (repo, head) = repo(&f);
        let got = repo.commits_naming(&head, "Key").unwrap();
        let got: Vec<_> = got.iter().map(|(c, v)| (c.as_str(), v.as_str())).collect();
        assert_eq!(got, [(squash.as_str(), "aa"), (squash.as_str(), "bb")]);
    }

    #[test]
    fn everyone_who_wrote_the_history_is_named() {
        let f = Fixture::new();
        for (branch, name) in [("x", "하나"), ("x", "둘"), ("y", "셋"), ("z", "넷")] {
            let author = format!("--author={name} <a@example.invalid>");
            f.git(&["checkout", "-q", "-B", branch]);
            f.git(&["commit", "-q", "--allow-empty", &author, "-m", name]);
        }
        let (repo, _) = repo(&f);
        let tips = ["x", "y"].map(|b| f.git(&["rev-parse", b]));
        let tips = tips.iter().map(String::as_str).collect();
        let got = repo.authors(&tips).unwrap();
        assert_eq!(got, ["둘", "셋", "하나"].map(str::to_owned).into());
    }

    #[test]
    fn files_a_commit_touched_are_compared_with_now() {
        let f = Fixture::new();
        f.write("a", "1\n");
        f.write("b", "1\n");
        let first = f.commit("처음");
        f.write("a", "2\n");
        f.write("c", "1\n");
        let second = f.commit("둘째");
        let (repo, head) = repo(&f);
        let at = |hash: &str| repo.resolve_commit(hash).unwrap().unwrap();
        assert_eq!(repo.changed_since(&at(&first), &head).unwrap(), (2, 1));
        assert_eq!(repo.changed_since(&at(&second), &head).unwrap(), (2, 0));
    }
}
