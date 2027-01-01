//! 누구인지 확인하는 자리. 지금은 관리자가 준 초대 코드로 정하고, 회사 로그인으로 바꿀 때는
//! [`confirm`]만 고침. 그 뒤의 기기 열쇠와 권한은 이름만 받아 씀

use crate::Failure;
use askt_seal::{hex, random, sha256};
use rusqlite::{Connection, OptionalExtension, params};

const INVITE_SECONDS: u64 = 24 * 60 * 60;
const MAX_NAME: usize = 32;

/// 화면에서 다른 이름이나 옵션으로 보일 수 있는 이름을 받지 않음. 한글 자모는 완성된 글자와
/// 똑같이 보이는데 다른 이름이 되고, 그 안에 보이지 않는 글자도 있음
pub fn is_name(name: &str) -> bool {
    let inner = |c: char| matches!(c, '-' | '_' | '.');
    let jamo = |c: char| {
        matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3164}' | '\u{ffa0}'
        | '\u{a960}'..='\u{a97f}' | '\u{d7b0}'..='\u{d7ff}')
    };
    name.chars().count() <= MAX_NAME
        && name.chars().next().is_some_and(char::is_alphanumeric)
        && name
            .chars()
            .all(|c| (c.is_alphanumeric() || inner(c)) && !jamo(c))
}

fn digest(code: &str) -> [u8; 32] {
    sha256(&[b"askt-invite-v1\0", code.as_bytes()])
}

/// 코드는 128비트 난수이고 해시만 저장함
pub fn invite(db: &Connection, name: &str, now: u64) -> Result<String, Failure> {
    let code = format!("askt-{}", hex(&random::<16>()?));
    db.execute(
        "INSERT INTO invite (hash, name, expires) VALUES (?1, ?2, ?3)",
        params![digest(&code), name, now + INVITE_SECONDS],
    )?;
    Ok(code)
}

/// 증명이 맞으면 그 사람의 이름. 코드는 처음 쓴 기기만 다시 쓸 수 있음. 그 기기가 서버의 답을
/// 받지 못했을 때 다시 묻기 위한 것
pub fn confirm(
    db: &Connection,
    proof: &str,
    device: &str,
    now: u64,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "UPDATE invite SET used_by = ?2
         WHERE hash = ?1 AND expires > ?3 AND (used_by IS NULL OR used_by = ?2)
         RETURNING name",
        params![digest(proof), device, now],
        |row| row.get(0),
    )
    .optional()
}
