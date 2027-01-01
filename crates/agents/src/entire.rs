//! Entire가 git에 올린 대화 기록(checkpoint)의 이름과 메타데이터. 공개 소스(entireio/cli,
//! 커밋 46863be9)에서 본 모양을 읽음. 약속된 형식이 아니므로 모르는 모양이면 멈춤.
//!
//! git은 부르지 않음. 대화 파일의 해석은 `claude`와 `codex`가 함

use crate::Tool;
use crate::record::kind_name;
use serde_json::Value;
use std::fmt;

/// checkpoint마다 ref 하나. `<REFS><번호의 끝 두 글자>/<번호>`
pub const REFS: &str = "refs/entire/checkpoints/";
/// 옛 저장 방식의 브랜치를 받아 둔 것. 폴더 `<번호의 앞 두 글자>/<나머지>`마다 checkpoint 하나
pub const BRANCH: &str = "refs/remotes/origin/entire/checkpoints/v1";
/// 코드 커밋이 checkpoint를 가리키는 줄의 이름
pub const TRAILER: &str = "Entire-Checkpoint";
pub const METADATA: &str = "metadata.json";

/// 모르는 모양. `at`은 자리, `found`는 종류 이름만 담음
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    at: &'static str,
    found: String,
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "모르는 checkpoint 모양: {} = {}", self.at, self.found)
    }
}

impl std::error::Error for Unknown {}

fn unknown(at: &'static str, found: &str) -> Unknown {
    Unknown {
        at,
        found: found.to_owned(),
    }
}

/// checkpoint 안의 세션 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub session_id: String,
    /// 읽을 수 없는 AI 도구의 것이면 없음
    pub tool: Option<Tool>,
    /// UTC
    pub created_at: String,
    /// 사람이 한 대화가 아님. 다른 AI가 시켰거나 다른 저장소에서 한 세션의 표시뿐임
    pub not_ours: bool,
}

/// 번호는 소문자 16진수 12자리이거나 ULID
fn is_id(s: &str) -> bool {
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    let crockford = |b: u8| {
        b.is_ascii_digit() || b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U')
    };
    s.len() == 12 && s.bytes().all(hex)
        || s.len() == 26 && s.bytes().all(crockford) && s.as_bytes()[0] <= b'7'
}

/// ref의 이름에서 checkpoint 번호
pub fn id_of_ref(name: &str) -> Result<&str, Unknown> {
    let id = name.strip_prefix(REFS).and_then(|rest| {
        let (shard, id) = rest.split_once('/')?;
        (is_id(id) && id[id.len() - 2..].eq_ignore_ascii_case(shard)).then_some(id)
    });
    id.ok_or_else(|| unknown("ref", "번호가 아닌 이름"))
}

/// 옛 브랜치의 폴더에서 checkpoint 번호. 번호의 위나 아래 폴더면 `None`
pub fn id_of_folder(path: &str) -> Option<Result<String, Unknown>> {
    let wrong = || Some(Err(unknown("폴더", "번호가 아닌 이름")));
    match path.split('/').collect::<Vec<_>>()[..] {
        [shard] if shard.len() == 2 => None,
        [shard, rest] => {
            let id = format!("{shard}{rest}");
            if shard.len() == 2 && is_id(&id) {
                Some(Ok(id))
            } else {
                wrong()
            }
        }
        [_] => wrong(),
        _ => None,
    }
}

fn object(bytes: &[u8]) -> Result<Value, Unknown> {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| unknown(METADATA, "JSON 묶음이 아님"))
}

fn same_id(value: &Value, id: &str) -> Result<(), Unknown> {
    if value["checkpoint_id"] == id {
        Ok(())
    } else {
        Err(unknown("checkpoint_id", "이름과 다른 번호"))
    }
}

/// 경로의 끝이 `<번호>/<file>`이면 그 번호
fn session_folder<'a>(path: &'a str, file: &str) -> Option<&'a str> {
    let folder = path.strip_suffix(file)?.strip_suffix('/')?;
    let number = folder.rsplit('/').next()?;
    let plain = (1..=4).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit());
    plain.then_some(number)
}

/// 대화를 담은 첫 파일의 이름. 크면 `.001`부터 이어짐
const TRANSCRIPT: &str = "full.jsonl";

/// 대화 파일의 이름. 조각은 줄 사이에서 나뉘고 끝의 줄바꿈이 빠져 있음
pub fn transcript_part(part: usize) -> String {
    match part {
        0 => TRANSCRIPT.to_owned(),
        _ => format!("{TRANSCRIPT}.{part:03}"),
    }
}

/// checkpoint 맨 위의 메타데이터에서, 대화가 든 세션 폴더의 이름
pub fn sessions(bytes: &[u8], id: &str) -> Result<Vec<String>, Unknown> {
    let value = object(bytes)?;
    same_id(&value, id)?;
    let all = value["sessions"]
        .as_array()
        .ok_or_else(|| unknown("sessions", "목록이 아님"))?;
    let mut folders = Vec::new();
    for session in all {
        let wrong = || unknown("sessions", "모르는 경로");
        let path = |name: &str| session[name].as_str().filter(|p| !p.is_empty());
        let folder = path("metadata")
            .and_then(|p| session_folder(p, METADATA))
            .ok_or_else(wrong)?;
        match path("transcript") {
            None => {}
            Some(p) if session_folder(p, TRANSCRIPT) == Some(folder) => {
                folders.push(folder.to_owned());
            }
            Some(_) => return Err(wrong()),
        }
    }
    Ok(folders)
}

/// 세션 폴더의 메타데이터
pub fn session(bytes: &[u8], id: &str) -> Result<Session, Unknown> {
    let value = object(bytes)?;
    same_id(&value, id)?;
    let text = |name: &str| value[name].as_str().unwrap_or_default();
    let session_id = text("session_id");
    if session_id.is_empty() {
        return Err(unknown("session_id", "없음"));
    }
    let created_at = text("created_at");
    if !is_utc(created_at) {
        return Err(unknown("created_at", "UTC 시각이 아님"));
    }
    let by_ai = match text("kind") {
        "" | "imported" => false,
        "agent_review" | "agent_investigate" => true,
        other => return Err(unknown("kind", kind_name(other))),
    };
    Ok(Session {
        session_id: session_id.to_owned(),
        tool: match text("agent") {
            "Claude Code" => Some(Tool::ClaudeCode),
            "Codex" => Some(Tool::Codex),
            _ => None,
        },
        created_at: created_at.to_owned(),
        not_ours: by_ai || value["is_task"] == true || !value["cross_repo"].is_null(),
    })
}

/// `2026-12-01T10:00:00Z` 꼴. 초 아래는 있어도 됨
pub fn is_utc(at: &str) -> bool {
    let shape = b"0000-00-00T00:00:00";
    at.ends_with('Z')
        && at.len() > shape.len()
        && at.is_ascii()
        && at.bytes().zip(shape).all(|(got, want)| match want {
            b'0' => got.is_ascii_digit(),
            _ => got == *want,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789ab";

    fn bytes(value: &Value) -> Vec<u8> {
        value.to_string().into_bytes()
    }

    #[test]
    fn only_the_known_names_hold_a_checkpoint() {
        for (name, want) in [
            ("refs/entire/checkpoints/ab/0123456789ab", Some(ID)),
            (
                "refs/entire/checkpoints/CZ/01KWXZRCYHYMEGP8MNGYH9B7CZ",
                Some("01KWXZRCYHYMEGP8MNGYH9B7CZ"),
            ),
            ("refs/entire/checkpoints/01/0123456789ab", None),
            ("refs/entire/checkpoints/v2/full/current", None),
            ("refs/entire/checkpoints/v2/full/0000000000034", None),
            (
                "refs/entire/checkpoints/cz/01kwxzrcyhymegp8mngyh9b7cz",
                None,
            ),
        ] {
            assert_eq!(id_of_ref(name).ok(), want, "{name}");
        }
        assert_eq!(id_of_folder("01/23456789ab").unwrap().unwrap(), ID);
        assert!(id_of_folder("01").is_none() && id_of_folder("01/23456789ab/0").is_none());
        assert!(id_of_folder("01/notes").unwrap().is_err());
        assert!(id_of_folder("archive").unwrap().is_err());
    }

    #[test]
    fn sessions_with_a_transcript_are_listed_from_both_stores() {
        let entry = |base: &str, n: u8, transcript: bool| {
            let mut entry = json!({"metadata": format!("{base}/{n}/metadata.json")});
            if transcript {
                entry["transcript"] = json!(format!("{base}/{n}/full.jsonl"));
            }
            entry
        };
        for base in ["", "/01/23456789ab"] {
            let all = [
                entry(base, 0, true),
                entry(base, 1, false),
                entry(base, 2, true),
            ];
            let value = json!({"checkpoint_id": ID, "sessions": all});
            assert_eq!(sessions(&bytes(&value), ID).unwrap(), ["0", "2"]);
            assert!(sessions(&bytes(&value), "ffffffffffff").is_err());
        }
        for wrong in [
            json!([]),
            json!({"checkpoint_id": ID}),
            json!({"checkpoint_id": ID, "sessions": [{"metadata": "/0/other.json"}]}),
            json!({"checkpoint_id": ID, "sessions": [{"metadata": "/../metadata.json"}]}),
            json!({"checkpoint_id": ID, "sessions":
                [{"metadata": "/0/metadata.json", "transcript": "/0/raw_transcript"}]}),
        ] {
            assert!(sessions(&bytes(&wrong), ID).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_session_says_whose_it_is_and_an_unknown_kind_stops() {
        let base = json!({"checkpoint_id": ID, "session_id": "s", "agent": "Claude Code",
                          "created_at": "2026-12-01T10:00:00.5Z"});
        let with = |name: &str, value: Value| {
            let mut changed = base.clone();
            changed[name] = value;
            session(&bytes(&changed), ID)
        };
        let plain = session(&bytes(&base), ID).unwrap();
        assert_eq!(plain.tool, Some(Tool::ClaudeCode));
        assert!(!plain.not_ours);
        assert_eq!(with("agent", json!("Cursor")).unwrap().tool, None);
        assert!(!with("kind", json!("imported")).unwrap().not_ours);
        for (name, value) in [
            ("kind", json!("agent_review")),
            ("is_task", json!(true)),
            ("cross_repo", json!({"origin": "x"})),
        ] {
            assert!(with(name, value).unwrap().not_ours, "{name}");
        }
        for (name, value) in [
            ("kind", json!("새 종류")),
            ("session_id", json!("")),
            ("created_at", json!("2026-12-01T10:00:00+09:00")),
            ("checkpoint_id", json!("ffffffffffff")),
        ] {
            let got = with(name, value).unwrap_err().to_string();
            assert!(got.contains(name) && !got.contains("새 종류"), "{got}");
        }
    }
}
