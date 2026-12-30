//! software-factory의 가림 시험을 옮겨 온 것. `testdata`의 두 파일은 원본 그대로임.
//! 토큰 꼴의 글은 저장소에 적지 않고 이어 붙여 만듦.

use askt_redact::Redactor;
use serde_json::Value;

fn load(json: &str) -> Vec<Value> {
    serde_json::from_str(json).unwrap()
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap()
}

fn secrets(row: &Value) -> impl Iterator<Item = &str> {
    let all = row["secrets"].as_array().into_iter().flatten();
    all.map(|s| s.as_str().unwrap())
}

fn no_values() -> Redactor {
    Redactor::new::<&str>([])
}

#[test]
fn known_value_cases() {
    let cases = load(include_str!("../testdata/cases.json"));
    assert_eq!(cases.len(), 46);
    for row in &cases {
        let redactor = Redactor::new(secrets(row));
        assert_eq!(redactor.text(text(row, "text")), text(row, "want"), "{row}");
    }
}

#[test]
fn values_only_cases() {
    for (json, want) in [
        (include_str!("../testdata/cases.json"), "want"),
        (include_str!("../testdata/mask.json"), "masked"),
    ] {
        for row in &load(json) {
            let redactor = Redactor::values_only(secrets(row));
            assert_eq!(redactor.text(text(row, "text")), text(row, want), "{row}");
        }
    }
}

/// (심은 글, 가린 글, 남으면 안 되는 조각)
fn shapes() -> Vec<(String, &'static str, String)> {
    let a = |n: usize| "a1".repeat(n / 2);
    let key =
        |label: &str| format!("-----BEGIN {label}-----\nbody-one\nbody-two\n-----END {label}-----");
    let token = |prefix: &str, body: String, kind| (format!("{prefix}{body}"), kind, body);
    let mut shapes = vec![
        token("ghp_", a(36), "[가림:github-token]"),
        token("ghs_", a(40), "[가림:github-token]"),
        token("github_pat_", a(22), "[가림:github-token]"),
        token("sk-ant-", a(20), "[가림:api-key]"),
        token("xoxb-", a(12), "[가림:slack-token]"),
        token("AKIA", "A1".repeat(8), "[가림:aws-access-key]"),
        token("ASIA", "A1".repeat(8), "[가림:aws-access-key]"),
    ];
    for label in ["PRIVATE KEY", "RSA PRIVATE KEY", "PGP PRIVATE KEY BLOCK"] {
        shapes.push((key(label), "[가림:private-key]", "body-".to_owned()));
    }
    shapes.push((
        format!("password={}", a(8)),
        "password=[가림:password]",
        a(8),
    ));
    shapes.push((
        format!("\"PassWd\" : \"{}\"", a(8)),
        "\"PassWd\" : \"[가림:password]\"",
        a(8),
    ));
    shapes.push((
        format!("pwd\u{1f}=`{}`", a(8)),
        "pwd\u{1f}=`[가림:password]`",
        a(8),
    ));
    shapes.push((
        format!("postgres://u:{}@db.internal/x", a(8)),
        "postgres://u:[가림:url-password]@db.internal/x",
        a(8),
    ));
    shapes
}

#[test]
fn masks_every_shape_and_neighbors() {
    let r = no_values();
    let shapes = shapes();
    for (planted, want, _) in &shapes {
        let doc = format!("앞\n키 {planted} 뒤\n끝");
        assert_eq!(r.text(&doc), format!("앞\n키 {want} 뒤\n끝"), "{planted}");
    }
    // 앞 토큰에 붙은 `sk-` 키는 앞을 가린 뒤에야 낱말의 시작이 됨
    let doc = format!("AKIA{}sk-{}", "A1".repeat(8), "b2".repeat(12));
    assert_eq!(r.text(&doc), "[가림:aws-access-key][가림:api-key]");
    // 붙어 있어도 어느 쪽의 값도 남지 않음
    for (first, _, one) in &shapes {
        for (second, _, two) in &shapes {
            for gap in ["", " ", "_", "-", "\n"] {
                let doc = format!("{first}{gap}{second}{gap}{first}");
                let masked = r.text(&doc);
                assert!(
                    !masked.contains(one) && !masked.contains(two),
                    "{doc:?} -> {masked:?}"
                );
                assert_eq!(r.text(&masked), masked, "두 번 가려도 같음");
            }
        }
    }
}

#[test]
fn leaves_documentation_and_placeholders() {
    let r = no_values();
    for s in [
        "password=$VAR",
        "password: 짧음",
        "password=short",
        "password:\nnext-line-word",
        "postgres://u:abcdefgh1@example.com/db",
        "https://github.com/ai-workkit/software-factory/issues/74",
        "risk-assessment-of-the-whole-pipeline",
        "-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----",
        "줄 끝\r\n빈 줄\n\n",
    ] {
        assert_eq!(r.text(s), s);
    }
}

/// 원 시험은 로컬 주소의 비밀번호를 남겼음. 여기서는 글이 다른 사람에게 나가고, 터널로 연
/// 운영 비밀번호가 `localhost`에 적힐 수 있어 가림
#[test]
fn local_addresses_are_not_an_exception() {
    let r = no_values();
    for host in ["localhost:5432", "127.0.0.1", "example.com,db.internal"] {
        let got = r.text(&format!("postgres://u:abcdefgh1@{host}/db"));
        assert_eq!(got, format!("postgres://u:[가림:url-password]@{host}/db"));
    }
}

#[test]
fn private_key_is_masked_to_its_end_line() {
    let r = no_values();
    let label = "RSA PRIVATE KEY";
    for cut in ["", "\n-----END RSA PRIV", "\n-----END CERTIFICATE-----\n뒤"] {
        let doc = format!("앞 -----BEGIN {label}-----\nbody{cut}");
        assert_eq!(r.text(&doc), "앞 [가림:private-key]", "{cut:?}");
    }
    let key = format!("-----BEGIN {label}-----\nbody\n-----END {label}-----");
    assert_eq!(
        r.text(&format!("{key}\n사이 글\n{key}\n뒤")),
        "[가림:private-key]\n사이 글\n[가림:private-key]\n뒤"
    );
}

#[test]
fn masks_one_line_forms() {
    let r = Redactor::new(["first-line-1\n  \"quoted\" line-2\nshort\n"]);
    for text in [
        "x first-line-1 \"quoted\" line-2 short y",
        r#"x first-line-1 \"quoted\" line-2 short y"#,
    ] {
        assert_eq!(r.text(text), "x *** y", "{text}");
    }
}

#[test]
fn values_shorter_than_eight_bytes_are_ignored() {
    assert_eq!(Redactor::new(["abcdefg", ""]).text("abcdefg"), "abcdefg");
    assert_eq!(Redactor::new(["abcdefgh"]).text("abcdefgh"), "***");
}

#[test]
fn known_pem_does_not_hide_the_head_of_another_key() {
    let key = |body: &str| {
        let label = "PRIVATE KEY";
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    };
    let r = Redactor::new([key("known-body-line")]);
    assert_eq!(r.text(&key("other-body-line")), "[가림:private-key]\n");
}

#[test]
fn known_values_are_masked_before_shapes() {
    let url = "postgres://u:abcdefgh1@db.internal/x?token=tail-part";
    assert_eq!(Redactor::new([url]).text(url), "***");
}

#[test]
fn very_long_lines_are_masked() {
    let line = format!(
        "{}a.b://{} password=abcdefgh1",
        "a.b-".repeat(50_000),
        "x".repeat(200_000)
    );
    assert!(
        no_values()
            .text(&line)
            .ends_with(" password=[가림:password]")
    );
}
