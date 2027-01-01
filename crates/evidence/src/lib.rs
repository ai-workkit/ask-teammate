//! 근거가 지금 코드에서도 맞는지 판정함. 네트워크도 모델도 쓰지 않음.

mod code;
mod enclosing;
mod find;
mod git;
mod history;
mod matcher;
mod other;
mod related;
mod stored;
mod verdict;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;

pub use code::{Anchor, Anchors, CodeCheck, CodeRef, Unverifiable, check_code, check_code_with};
pub use find::{Lines, Mask, Message, Snippet, has_private_key, is_secret_path};
pub use git::{CommitId, Error, Limits, Repo};
pub use other::{CommitCheck, TestCheck, check_commit, check_test};
pub use related::{History, Related, Search, names_in, related_to_claim};
pub use stored::{Stored, StoredRef};
pub use verdict::{Caveat, Support, claim_status};
