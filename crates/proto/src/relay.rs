//! 중계 서버와 주고받는 글의 모양. docs/05-기술-설계.md의 「중계 서버와 암호화」를 따름

use crate::WrittenBy;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// 서버에 부탁하는 일의 경로. 모두 `POST`이고 본문은 JSON
pub const JOIN: &str = "/v1/join";
pub const PEOPLE: &str = "/v1/people";
pub const SEND: &str = "/v1/send";
pub const FETCH: &str = "/v1/fetch";
pub const ACK: &str = "/v1/ack";

/// 부탁 하나의 본문 상한. 서버와 클라이언트가 같은 값을 씀
pub const MAX_BODY: usize = 1024 * 1024;
/// 질문이나 답 하나의 글자 바이트 상한
pub const MAX_TEXT: usize = 16 * 1024;
/// 한 기기에 가는 편지의 `head`와 `body` 각각의 상한. 암호문을 base64로 적은 크기
pub const MAX_LETTER: usize = 32 * 1024;
/// 한 글을 나눠 보내는 기기 수의 상한
pub const MAX_COPIES: usize = 16;
/// 서버가 글을 두는 기간이자, 쓴 지 이만큼 지난 글은 받지 않는 기간. 초
pub const KEEP_SECONDS: u64 = 30 * 24 * 60 * 60;
/// 두 컴퓨터의 시계가 이만큼까지 어긋나도 됨. 초
pub const CLOCK_SECONDS: u64 = 5 * 60;

wire_enum!(
    /// 글의 종류
    Kind {
        Question = "question",
        Answer = "answer",
        Cancel = "cancel",
    }
);

/// 기기의 공개 열쇠 둘. 32바이트를 base64로 적음
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// 서명을 확인하는 열쇠(Ed25519)
    pub sign: String,
    /// 이 기기에 봉하는 열쇠(X25519)
    pub seal: String,
}

/// 편지의 겉. 서버가 읽고, 보낸 기기의 서명과 봉투의 확인값에 함께 묶임
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub v: u32,
    /// 글 번호. 같은 글을 다시 보내도 같음
    pub id: String,
    pub question: String,
    pub kind: Kind,
    pub by: WrittenBy,
    pub from: String,
    pub from_device: String,
    pub to: String,
    pub to_device: String,
    /// 쓴 때. 1970년부터의 초
    pub at: u64,
}

/// 기기 하나에 가는 편지
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Letter {
    /// [`Head`]의 JSON. 서명한 글자를 그대로 지키려고 글로 나름
    pub head: String,
    /// 봉한 본문
    pub body: String,
    pub sig: String,
}

/// 봉투 안의 글. 서버는 보지 못함
#[derive(Debug, Serialize, Deserialize)]
pub struct Body {
    pub text: String,
    /// 질문이 어느 저장소의 것인지. 그 저장소의 첫 커밋 해시이며 이름이나 주소는 적지 않음
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Join {
    pub code: String,
    pub device: Device,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Joined {
    /// 관리자가 초대할 때 정한 이름
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub devices: Vec<Device>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct People {
    pub people: Vec<Person>,
}

#[derive(Serialize, Deserialize)]
pub struct Send {
    /// 글 하나를 받는 기기마다 봉한 것
    pub letters: Vec<Letter>,
}

#[derive(Serialize, Deserialize)]
pub struct Fetch {
    /// 이 번호 뒤의 편지를 줌. 처음은 0
    pub after: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Stored {
    pub seq: u64,
    pub letter: Letter,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Fetched {
    /// 비어 있으면 더 없음
    pub letters: Vec<Stored>,
}

#[derive(Serialize, Deserialize)]
pub struct Ack {
    /// 내 컴퓨터에 적은 글의 번호
    pub ids: Vec<String>,
}

wire_enum!(
    /// 서버가 거절한 까닭
    Refusal {
        /// 등록되지 않았거나 끊긴 기기, 틀린 서명, 다시 보낸 부탁
        Unauthorized = "unauthorized",
        /// 부탁한 기기의 시계가 서버와 어긋남
        Clock = "clock",
        /// 초대 코드가 없거나 썼거나 기한이 지남
        Invite = "invite",
        /// 모양이 틀렸거나 남의 이름으로 보냄
        Invalid = "invalid",
        /// 받는 기기가 등록돼 있지 않음. 팀원 목록을 다시 받아야 함
        Recipient = "recipient",
        /// 이 질문에 쓸 수 없음. 없거나, 남의 것이거나, 취소됨
        Question = "question",
        /// 하루 상한이나 이어지는 AI 글의 상한
        Limit = "limit",
        /// 크기 상한
        TooLarge = "too_large",
        /// 서버가 저장하지 못함
        Broken = "broken",
    }
);

#[derive(Debug, Serialize, Deserialize)]
pub struct Refused {
    pub error: Refusal,
    pub message: String,
}
