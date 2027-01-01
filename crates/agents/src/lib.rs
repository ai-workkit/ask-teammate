//! Claude Code와 Codex 연결. 지금은 세션 기록과, Entire가 git에 올린 기록 읽기만 있음.
//!
//! 기록 형식은 두 도구의 내부용이라 판마다 바뀜. 아는 모양만 읽고, 모르면 어디가
//! 다른지 알리며 멈춤. 오류에는 대화 내용을 싣지 않음

pub mod claude;
pub mod codex;
pub mod entire;
mod record;

pub use record::{Error, Event, HistoryBase, Limits, Outcome, Record, Tool, What};
