//! 봉인과 서명이 무엇을 묶는지 시험함. 열쇠는 그때마다 새로 만듦

use askt_proto::WrittenBy;
use askt_proto::relay::{Head, Kind, Letter};
use askt_seal::{Error, Keys, Public, open, read_request, seal, sign_request, signed_head};
use base64::{Engine, engine::general_purpose::STANDARD};

const TEXT: &str = "재시도는 왜 3번이야?";

fn head(from: &Keys, to: &Keys) -> Head {
    Head {
        v: 1,
        id: "0f".repeat(16),
        question: "q-0123456789".into(),
        kind: Kind::Answer,
        by: WrittenBy::Person,
        from: "민지".into(),
        from_device: from.public().id(),
        to: "준호".into(),
        to_device: to.public().id(),
        at: 1_800_000_000,
    }
}

fn pair() -> (Keys, Keys) {
    (Keys::generate().unwrap(), Keys::generate().unwrap())
}

#[test]
fn the_recipient_reads_what_was_written_and_nobody_else_does() {
    let (a, b) = pair();
    let other = Keys::generate().unwrap();
    let letter = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    assert!(!letter.body.contains(TEXT) && !letter.head.contains(TEXT));

    let (read, text) = open(&b, &letter, &a.public()).unwrap();
    assert_eq!((read, text.as_str()), (head(&a, &b), TEXT));
    assert_eq!(open(&other, &letter, &a.public()), Err(Error::NotForMe));
    assert_eq!(open(&a, &letter, &a.public()), Err(Error::NotForMe));
}

#[test]
fn the_same_text_sealed_twice_looks_different() {
    let (a, b) = pair();
    let one = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    let two = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    assert_ne!(one.body, two.body);
}

/// 겉의 항목 하나만 바꿔도 서명이 맞지 않음. 항목이 서명에서 빠지면 여기서 걸림
#[test]
fn every_field_of_the_head_is_signed() {
    let (a, b) = pair();
    let good = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    let fields: [fn(&mut Head); 9] = [
        |h| h.v = 2,
        |h| h.id = "0e".repeat(16),
        |h| h.question = "q-9876543210".into(),
        |h| h.kind = Kind::Question,
        |h| h.by = WrittenBy::Ai,
        |h| h.from = "서연".into(),
        |h| h.to = "서연".into(),
        |h| h.at += 1,
        |h| h.to_device = "0".repeat(64),
    ];
    for (n, change) in fields.iter().enumerate() {
        let mut changed = head(&a, &b);
        change(&mut changed);
        let forged = Letter {
            head: serde_json::to_string(&changed).unwrap(),
            ..good.clone()
        };
        assert_eq!(
            signed_head(&forged, &a.public()),
            Err(Error::Signature),
            "{n}"
        );
        assert_eq!(
            open(&b, &forged, &a.public()).unwrap_err(),
            Error::Signature,
            "{n}"
        );
    }
}

#[test]
fn a_changed_body_or_signature_is_refused() {
    let (a, b) = pair();
    let good = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    let other = seal(&a, &head(&a, &b), &b.public(), "다른 글").unwrap();
    for forged in [
        Letter {
            body: other.body.clone(),
            ..good.clone()
        },
        Letter {
            sig: other.sig.clone(),
            ..good.clone()
        },
        Letter {
            sig: String::new(),
            ..good.clone()
        },
    ] {
        assert_eq!(open(&b, &forged, &a.public()), Err(Error::Signature));
    }
}

/// 남의 편지에 제 서명을 붙여 제가 쓴 것처럼 보내지 못함. 봉투가 처음 쓴 기기에 묶여 있음
#[test]
fn a_letter_cannot_be_signed_again_by_someone_else() {
    let (a, b) = pair();
    let thief = Keys::generate().unwrap();
    let taken = seal(&a, &head(&a, &b), &b.public(), TEXT).unwrap();
    let mut mine = head(&thief, &b);
    mine.from = "도둑".into();
    let resigned = askt_seal::sign_letter(
        &thief,
        serde_json::to_string(&mine).unwrap(),
        taken.body.clone(),
    );
    assert!(signed_head(&resigned, &thief.public()).is_ok());
    assert_eq!(open(&b, &resigned, &thief.public()), Err(Error::Sealed));
    // 겉을 그대로 두고 서명만 바꿔도 안 됨
    let resigned = askt_seal::sign_letter(&thief, taken.head, taken.body);
    assert_eq!(open(&b, &resigned, &thief.public()), Err(Error::Signature));
}

#[test]
fn the_device_name_covers_both_keys() {
    let (a, b) = pair();
    let mixed = Public {
        seal: b.public().seal,
        ..a.public()
    };
    assert_ne!(mixed.id(), a.public().id());
    let mixed = Public {
        sign: b.public().sign,
        ..a.public()
    };
    assert_ne!(mixed.id(), a.public().id());
    assert_eq!(a.public().id().len(), 64);
    assert_eq!(
        a.public().fingerprint().replace('-', ""),
        a.public().id()[..32]
    );
}

#[test]
fn keys_survive_writing_down() {
    let keys = Keys::generate().unwrap();
    let again = Keys::from_bytes(&keys.to_bytes()).unwrap();
    assert_eq!(again.public(), keys.public());
    assert_eq!(Keys::from_bytes(&[1; 63]).err(), Some(Error::Key));
    let wire = keys.public().wire();
    assert_eq!(Public::from_wire(&wire).unwrap(), keys.public());
}

/// 부탁의 서명은 경로, 본문, 시각, 기기에 묶임
#[test]
fn a_request_signature_covers_path_body_time_and_device() {
    let (a, b) = pair();
    let value = sign_request(&a, "/v1/send", b"{}", 1_800_000_000).unwrap();
    let request = read_request(&value).unwrap();
    assert_eq!(request.device, a.public().id());
    assert_eq!(request.time, 1_800_000_000);
    assert!(request.by(&a.public(), "/v1/send", b"{}"));
    assert!(!request.by(&a.public(), "/v1/ack", b"{}"));
    assert!(!request.by(&a.public(), "/v1/send", b"{ }"));
    assert!(!request.by(&b.public(), "/v1/send", b"{}"));

    let parts: Vec<&str> = value.split(' ').collect();
    for (at, with) in [(2, "1800000001"), (3, &*"0".repeat(32))] {
        let mut parts = parts.clone();
        parts[at] = with;
        let moved = read_request(&parts.join(" ")).unwrap();
        assert!(!moved.by(&a.public(), "/v1/send", b"{}"), "{at}");
    }
    let again = sign_request(&a, "/v1/send", b"{}", 1_800_000_000).unwrap();
    assert_ne!(read_request(&again).unwrap().nonce, request.nonce);
    for bad in ["", "Askt", "Bearer x", &format!("{value} x")] {
        assert!(read_request(bad).is_none(), "{bad}");
    }
}

/// 곡선 위에 없거나 정해진 모양이 아닌 열쇠. 라이브러리가 열쇠를 읽을 때 걸러 주지 않음.
/// 서명은 작은 위수의 점으로 꾸민 것이라, 열쇠를 대충 읽으면 맞다고 나올 수 있음
#[test]
fn a_key_off_the_curve_matches_no_signature() {
    let (a, _) = pair();
    let mut forged = [0; 64];
    forged[0] = 1;
    let key = |first: u8, middle: u8, last: u8| {
        let mut key = [middle; 32];
        (key[0], key[31]) = (first, last);
        key
    };
    for sign in [
        key(2, 0, 0),
        key(7, 0, 0),
        key(1, 0, 0x80),
        key(0xed, 0xff, 0x7f),
        key(0xee, 0xff, 0x7f),
        [0xff; 32],
    ] {
        let device = Public { sign, ..a.public() };
        let nonce = "0".repeat(32);
        let signature = STANDARD.encode(forged);
        let value = format!("Askt {} 1 {nonce} {signature}", device.id());
        let request = read_request(&value).unwrap();
        assert!(!request.by(&device, "/v1/join", b"{}"), "{sign:?}");
    }
}
