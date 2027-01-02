//! 2027-01-03에 graviola 0.4.6으로 만든 값을 지금 라이브러리가 그대로 읽는지 시험함. 이미 나간 글과
//! 저장한 열쇠를 읽지 못하게 되는 변경을 막음. 값을 새로 만들어 맞추지 않음.
//! 열쇠는 시험에만 쓰는 이어진 수

use askt_proto::relay::Letter;
use askt_seal::{Error, Keys, Public, open, read_request, sign_letter};

/// 서명 열쇠, 봉인 열쇠, 기기 이름, 지문
type Device = [&'static str; 4];
const A: Device = [
    "A6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=",
    "NYBy1jZYgNGu6jKa35EhODhR7SGijjt16WXQ0s0WYlQ=",
    "4c3ed70a9f0cfd78877cbca08cdc245a9296a8767fbc34410d705d638f456df1",
    "4c3e-d70a-9f0c-fd78-877c-bca0-8cdc-245a",
];
const B: Device = [
    "C7w0aldmfDgBIL2cf9flHSxf3+o3zS9b9AWyxr9vLXg=",
    "EMJPls42o7VEQQE7VPwCBzYpDi0HhTujUiijW8QYrS8=",
    "67d76bbb6634bac6ac429624fdb098ea2bc472357782a758084828c3e735b22a",
    "67d7-6bbb-6634-bac6-ac42-9624-fdb0-98ea",
];
const HEAD: &str = r#"{"v":1,"id":"0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f","question":"q-0123456789","kind":"answer","by":"person","from":"민지","from_device":"4c3ed70a9f0cfd78877cbca08cdc245a9296a8767fbc34410d705d638f456df1","to":"준호","to_device":"67d76bbb6634bac6ac429624fdb098ea2bc472357782a758084828c3e735b22a","at":1800000000}"#;
const BODY: &str = "Df4tfIQMQ52Q7VirPcpaEaCN9uOgqGVCydXIUji4lzbIXEKSzMA7AN4yDi1VmJ9FrK0Ad86rOnjuXuPN940IWNrjmE74dALjXtaxDw==";
const SIGNATURE: &str =
    "MZG3bYcCWaKuuEh5FH0DWxQUS46BqKIL5PGsDxkRPm5WLTo5ILOd9ocPAyazdJvUPhO5bpGvSe6T3K2Ci3zDAw==";
const REQUEST: &str = "Askt 4c3ed70a9f0cfd78877cbca08cdc245a9296a8767fbc34410d705d638f456df1 1800000000 52c61fdb56ebedd7a7e4d1a983775bd4 reMyuFr/g+TIsUfVXwIf0ktfoG9dmo4LRt/6UBbhKyQJMiVx/J+BoxNpWZ507PqM6jlJhWBDQWje5MqIQFfqBw==";

fn keys(first: u8) -> Keys {
    let bytes: Vec<u8> = (first..first + 64).collect();
    Keys::from_bytes(&bytes).unwrap()
}

fn letter() -> Letter {
    Letter {
        head: HEAD.into(),
        body: BODY.into(),
        sig: SIGNATURE.into(),
    }
}

#[test]
fn stored_keys_give_the_same_public_keys_and_names() {
    for (first, want) in [(0, A), (100, B)] {
        let public = keys(first).public();
        let wire = public.wire();
        assert_eq!(
            [&wire.sign, &wire.seal, &public.id(), &public.fingerprint()],
            want
        );
        assert_eq!(Public::from_wire(&wire), Ok(public));
    }
}

#[test]
fn a_letter_sealed_before_still_opens() {
    let (a, b) = (keys(0), keys(100));
    let (head, text) = open(&b, &letter(), &a.public()).unwrap();
    assert_eq!(text, "재시도는 왜 3번이야?");
    assert_eq!(head.from_device, a.public().id());
    let forged = Letter {
        body: BODY.replacen('D', "E", 1),
        ..letter()
    };
    assert_eq!(open(&b, &forged, &a.public()), Err(Error::Signature));
}

/// Ed25519의 서명은 난수를 쓰지 않아 어느 라이브러리로 만들어도 같음
#[test]
fn the_same_letter_gets_the_same_signature() {
    assert_eq!(sign_letter(&keys(0), HEAD.into(), BODY.into()), letter());
}

#[test]
fn a_request_signed_before_is_still_accepted() {
    let request = read_request(REQUEST).unwrap();
    assert!(request.by(&keys(0).public(), "/v1/send", b"{}"));
    assert!(!request.by(&keys(100).public(), "/v1/send", b"{}"));
}
