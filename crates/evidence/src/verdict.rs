//! 근거들의 판정에서 문장의 상태를 정함

use crate::{CodeCheck, CommitCheck, Search, TestCheck, Unverifiable};
use askt_proto::{EvidenceState, Status};
use std::collections::HashSet;

/// 문장 하나를 받치는 근거
#[derive(Debug, Clone, Copy)]
pub enum Support<'a> {
    Code(&'a CodeCheck),
    Commit(&'a CommitCheck),
    Test(&'a TestCheck),
    /// 기록에만 있는 까닭
    Record,
}

/// 「확인됨」을 주지 못한 까닭
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caveat {
    /// 관련 변경 n개를 읽지 못함
    Unread(usize),
    /// 근거 커밋 뒤의 이력을 다 살피지 못함
    SearchIncomplete,
    /// 원격을 방금 받지 못함
    StaleTarget,
    /// 근거 커밋이 기본 브랜치의 조상이 아니고 대신 삼을 커밋도 정하지 못함
    NotOnTarget,
}

/// 지어냈거나 잘못 적은 근거는 모름, 확인만 못 한 것은 기록으로 봄
fn unverified(reason: Option<Unverifiable>) -> Status {
    use Unverifiable as U;
    match reason {
        Some(U::CommitMissing | U::NotOnTarget | U::Limit) => Status::RecordOnly,
        _ => Status::Unknown,
    }
}

fn of(support: Support) -> Status {
    match support {
        Support::Code(c) => match c.state {
            EvidenceState::Same if c.commit_found && (c.on_target || c.anchor.is_some()) => {
                Status::Confirmed
            }
            EvidenceState::Same | EvidenceState::Ambiguous => Status::RecordOnly,
            EvidenceState::Changed | EvidenceState::Gone => Status::Changed,
            EvidenceState::Unverifiable => unverified(c.reason),
            EvidenceState::Unrecognized(_) => Status::Unknown,
        },
        // 되돌리지 않았다는 것만 봄. 그 뒤에 값이 다시 바뀌었는지는 알 수 없어 확인됨이 아님
        Support::Commit(c) => match c.state {
            EvidenceState::Same => Status::RecordOnly,
            EvidenceState::Changed => Status::Changed,
            _ => unverified(c.reason),
        },
        // 지난 실행은 지금 통과하는지 말해 주지 않아 확인됨이 아님
        Support::Test(t) => t.reason.map_or(Status::RecordOnly, |r| unverified(Some(r))),
        Support::Record => Status::RecordOnly,
    }
}

/// 문장의 상태. 근거들 가운데 가장 낮은 것을 따르고, 근거가 없으면 모름.
///
/// `read`는 답을 만든 쪽이 읽은 관련 커밋, `fresh`는 원격을 방금 받았는지
pub fn claim_status(
    supports: &[Support],
    search: &Search,
    read: &HashSet<String>,
    fresh: bool,
) -> (Status, Vec<Caveat>) {
    if supports.is_empty() {
        return (Status::Unknown, Vec::new());
    }
    let statuses: Vec<Status> = supports.iter().map(|s| of(*s)).collect();
    let mut status = Status::lowest(&statuses);

    let mut caveats = Vec::new();
    if !fresh {
        caveats.push(Caveat::StaleTarget);
    }
    let needs_search = supports.iter().any(|s| matches!(s, Support::Code(_)));
    if needs_search && !search.complete {
        caveats.push(Caveat::SearchIncomplete);
    }
    if supports.iter().any(
        |s| matches!(s, Support::Code(c) if c.commit_found && !c.on_target && c.anchor.is_none()),
    ) {
        caveats.push(Caveat::NotOnTarget);
    }
    let unread = search.unread(read);
    if unread > 0 {
        caveats.push(Caveat::Unread(unread));
    }
    if status == Status::Confirmed && !caveats.is_empty() {
        status = Status::RecordOnly;
    }
    (status, caveats)
}
