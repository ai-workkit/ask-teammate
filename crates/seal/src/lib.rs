//! 기기 열쇠, 편지의 봉인과 서명, 서버에 하는 부탁의 서명.
//!
//! 봉인은 RFC 9180(HPKE)의 기본 방식 그대로임. 부품 묶음은 DHKEM(X25519, HKDF-SHA256),
//! HKDF-SHA256, ChaCha20-Poly1305. 서명은 Ed25519. 고른 까닭은 docs/decisions.md의 D-015

mod hpke;

use askt_proto::relay::{Device, Head, Letter};
use aws_lc_rs::digest::{Context, SHA256};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::{Engine, engine::general_purpose::STANDARD};

/// 서명마다 다른 머리말. 한쪽의 서명을 다른 쪽에 쓰지 못함
const LETTER: &[u8] = b"askt-letter-v1\0";
const REQUEST: &[u8] = b"askt-request-v1\0";
const DEVICE: &[u8] = b"askt-device-v1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 운영체제에서 난수를 받지 못함
    Random,
    /// 열쇠의 모양이 틀림
    Key,
    /// 편지의 모양이 틀림
    Shape,
    /// 서명이 맞지 않음
    Signature,
    /// 다른 기기에 온 편지
    NotForMe,
    /// 봉투가 이 기기의 열쇠나 겉과 맞지 않음
    Sealed,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Random => "운영체제에서 난수를 받지 못함",
            Self::Key => "열쇠의 모양이 틀림",
            Self::Shape => "글의 모양이 틀림",
            Self::Signature => "서명이 맞지 않음",
            Self::NotForMe => "다른 기기에 온 글임",
            Self::Sealed => "봉투를 열지 못함",
        })
    }
}

impl std::error::Error for Error {}

pub fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut out = [0; N];
    aws_lc_rs::rand::fill(&mut out).map_err(|_| Error::Random)?;
    Ok(out)
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Context::new(&SHA256);
    for part in parts {
        hash.update(part);
    }
    hash.finish()
        .as_ref()
        .try_into()
        .expect("SHA-256은 32바이트")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 기기의 비밀 열쇠 둘. 새어 나가지 않게 `Debug`를 구현하지 않음
pub struct Keys {
    sign: Ed25519KeyPair,
    /// 저장하는 모양 그대로. 앞의 32바이트는 서명 열쇠의 씨앗
    sign_seed: [u8; 32],
    seal: [u8; 32],
    seal_public: [u8; 32],
}

impl Keys {
    pub fn generate() -> Result<Self, Error> {
        Self::from_bytes(&random::<64>()?)
    }

    /// 앞의 32바이트는 서명, 뒤의 32바이트는 봉인 열쇠
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let bytes: &[u8; 64] = bytes.try_into().map_err(|_| Error::Key)?;
        let sign_seed: [u8; 32] = bytes[..32].try_into().expect("64 - 32");
        let seal: [u8; 32] = bytes[32..].try_into().expect("64 - 32");
        Ok(Self {
            // 공개 열쇠를 씨앗에서 만들므로 견줄 것이 따로 없음
            sign: Ed25519KeyPair::from_seed_unchecked(&sign_seed).map_err(|_| Error::Key)?,
            sign_seed,
            seal_public: hpke::public_of(&seal)?,
            seal,
        })
    }

    pub fn to_bytes(&self) -> [u8; 64] {
        let mut out = [0; 64];
        out[..32].copy_from_slice(&self.sign_seed);
        out[32..].copy_from_slice(&self.seal);
        out
    }

    pub fn public(&self) -> Public {
        Public {
            sign: (self.sign.public_key().as_ref())
                .try_into()
                .expect("Ed25519의 공개 열쇠는 32바이트"),
            seal: self.seal_public,
        }
    }
}

/// 기기의 공개 열쇠 둘
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Public {
    pub sign: [u8; 32],
    pub seal: [u8; 32],
}

impl Public {
    /// 길이만 봄. 곡선 위에 없는 서명 열쇠는 여기서 걸리지 않고 어떤 서명과도 맞지 않음
    pub fn from_wire(device: &Device) -> Result<Self, Error> {
        let key = |s: &str| {
            STANDARD
                .decode(s)
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or(Error::Key)
        };
        Ok(Self {
            sign: key(&device.sign)?,
            seal: key(&device.seal)?,
        })
    }

    pub fn wire(&self) -> Device {
        Device {
            sign: STANDARD.encode(self.sign),
            seal: STANDARD.encode(self.seal),
        }
    }

    /// 기기의 이름. 두 열쇠의 해시라서 열쇠를 하나만 바꿔도 다른 기기가 됨
    pub fn id(&self) -> String {
        hex(&sha256(&[DEVICE, &self.sign, &self.seal]))
    }

    /// 사람이 견줄 지문. [`Self::id`]의 앞 128비트를 네 글자씩 나눈 것
    pub fn fingerprint(&self) -> String {
        let id = self.id();
        let groups: Vec<&str> = (0..32).step_by(4).map(|at| &id[at..at + 4]).collect();
        groups.join("-")
    }

    fn verify(&self, signature: &[u8], message: &[u8]) -> bool {
        UnparsedPublicKey::new(&ED25519, self.sign)
            .verify(message, signature)
            .is_ok()
    }
}

/// 겉과 글을 받는 기기에 봉하고 서명함. 겉은 봉투의 확인값에도 들어가, 남이 겉을 바꾸거나
/// 제 편지로 다시 서명하면 열리지 않음
pub fn seal(keys: &Keys, head: &Head, to: &Public, text: &str) -> Result<Letter, Error> {
    let head = serde_json::to_string(head).map_err(|_| Error::Shape)?;
    let body = hpke::seal(&to.seal, LETTER, head.as_bytes(), text.as_bytes())?;
    Ok(sign_letter(keys, head, STANDARD.encode(body)))
}

/// 이미 봉한 글에 서명만 붙임
pub fn sign_letter(keys: &Keys, head: String, body: String) -> Letter {
    let signature = keys.sign.sign(&signed_bytes(&head, &body).concat());
    Letter {
        sig: STANDARD.encode(signature),
        head,
        body,
    }
}

/// 겉의 길이를 앞에 적어, 겉의 끝과 본문의 앞을 옮겨 나눌 수 없게 함
fn signed_bytes<'a>(head: &'a str, body: &'a str) -> [std::borrow::Cow<'a, [u8]>; 4] {
    [
        LETTER.into(),
        (head.len() as u64).to_be_bytes().to_vec().into(),
        head.as_bytes().into(),
        body.as_bytes().into(),
    ]
}

/// 서명을 확인하고 겉을 읽음. 본문을 열지 못하는 서버도 씀
pub fn signed_head(letter: &Letter, from: &Public) -> Result<Head, Error> {
    let signature = STANDARD.decode(&letter.sig).map_err(|_| Error::Signature)?;
    let signed = signed_bytes(&letter.head, &letter.body).concat();
    if !from.verify(&signature, &signed) {
        return Err(Error::Signature);
    }
    let head: Head = serde_json::from_str(&letter.head).map_err(|_| Error::Shape)?;
    if head.from_device != from.id() {
        return Err(Error::Signature);
    }
    Ok(head)
}

/// 서명을 확인하고 이 기기에 온 글이면 엶
pub fn open(keys: &Keys, letter: &Letter, from: &Public) -> Result<(Head, String), Error> {
    let head = signed_head(letter, from)?;
    if head.to_device != keys.public().id() {
        return Err(Error::NotForMe);
    }
    let body = STANDARD.decode(&letter.body).map_err(|_| Error::Shape)?;
    let text = hpke::open(
        &keys.seal,
        &keys.seal_public,
        LETTER,
        letter.head.as_bytes(),
        &body,
    )?;
    Ok((head, String::from_utf8(text).map_err(|_| Error::Shape)?))
}

/// 서버에 하는 부탁의 `Authorization` 값. 부탁마다 난수가 달라 같은 값을 두 번 쓰지 못함
pub fn sign_request(keys: &Keys, path: &str, body: &[u8], now: u64) -> Result<String, Error> {
    let device = keys.public().id();
    let nonce = hex(&random::<16>()?);
    let signature = keys
        .sign
        .sign(&request_bytes(&device, now, &nonce, path, body));
    Ok(format!(
        "Askt {device} {now} {nonce} {}",
        STANDARD.encode(signature)
    ))
}

/// 빈칸과 줄바꿈이 든 값은 [`read_request`]가 나누지 못하므로 이어 붙여도 경계가 분명함
fn request_bytes(device: &str, time: u64, nonce: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let line = format!("{device} {time} {nonce} {path} {}", hex(&sha256(&[body])));
    [REQUEST, line.as_bytes()].concat()
}

/// 나눈 `Authorization` 값. 서명은 아직 확인하지 않았음
pub struct Request {
    pub device: String,
    pub time: u64,
    pub nonce: String,
    signature: Vec<u8>,
}

/// `Authorization` 값을 나눔. 서명은 기기의 열쇠를 찾은 뒤 [`Request::by`]로 확인함
pub fn read_request(value: &str) -> Option<Request> {
    let parts: Vec<&str> = value.split(' ').collect();
    let ["Askt", device, time, nonce, signature] = parts[..] else {
        return None;
    };
    if nonce.len() != 32 {
        return None;
    }
    Some(Request {
        device: device.to_owned(),
        time: time.parse().ok()?,
        nonce: nonce.to_owned(),
        signature: STANDARD.decode(signature).ok()?,
    })
}

impl Request {
    /// 이 기기가 바로 이 경로와 본문으로 한 부탁인지. 적힌 기기 번호도 서명에 들어 있음
    pub fn by(&self, device: &Public, path: &str, body: &[u8]) -> bool {
        device.verify(
            &self.signature,
            &request_bytes(&self.device, self.time, &self.nonce, path, body),
        )
    }
}
