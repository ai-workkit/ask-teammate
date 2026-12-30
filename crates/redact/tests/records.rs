//! 사람과 AI의 글, 명령, 경로에서 가릴 것과 남길 것.

use std::time::{Duration, Instant};

use askt_redact::Redactor;

/// 검사기에 걸리지 않게 이어 붙여 만드는 가짜 값
fn fake() -> String {
    ["Zx9", "qLm2", "Vt7b"].concat()
}

#[test]
fn secrets_in_commands_headers_and_json() {
    let v = fake();
    let jwt = format!("{}.{}.{}", "eyJhbGciOiJI", "eyJzdWIiOiIx", "c2lnbmF0dXJl");
    let cases = [
        format!("curl -H 'Authorization: Bearer {v}' https://api.internal/x"),
        format!("curl -H \"Authorization: Basic {v}==\" x"),
        format!("authorization: token {v}"),
        format!("Proxy-Authorization={v}"),
        format!("X-Api-Key: {v}"),
        format!("헤더는 Bearer {v}{v} 였음"),
        format!("Cookie: session={v}; theme=dark"),
        format!("{{\"client_secret\":\"{v}\"}}"),
        format!("{{\"output\":\"{{\\\"api_key\\\": \\\"{v}\\\"}}\"}}"),
        format!("{{\"token\": \"{v}\", \"n\": 1}}"),
        format!("password = \"{v} with spaces\""),
        format!("DB_PASSWORD='{v}' ./run.sh"),
        format!("export SERVICE_TOKEN={v}"),
        format!("AWS_SECRET_ACCESS_KEY=ab/{v}+cd"),
        format!("MY_API_KEY: {v}"),
        format!("password=!{v}"),
        format!("password=ab,{v};x&y"),
        format!("DB_PASSWORD=ab&{v}"),
        format!("app --password ab;{v}"),
        format!("postgres://u:ab?cd#{v}@db.internal/x"),
        format!("password={v}\\$more"),
        format!("app --token {v} --verbose"),
        format!("app --password={v}"),
        format!("curl -u admin:{v} http://db.internal"),
        format!("redis://:{v}@cache.internal:6379/0"),
        format!("mysql://root:{v}@10.0.0.3/shop"),
        format!("amqp://u:{v}@{v}@mq.internal"),
        format!("GET /cb?access_token={v}&state=1"),
        format!("secret: {v}"),
        format!("jwt {jwt} 끝"),
        format!("AIza{}", "a1B2c3".repeat(6).get(..35).unwrap()),
        format!("sk_live_{v}{v}"),
        format!("glpat-{v}{v}"),
        format!("hf_{}", v.repeat(3)),
        format!("https://hooks.slack.com/services/T000/B000/{v}{v}"),
    ];
    let r = Redactor::new::<&str>([]);
    for case in cases {
        let masked = r.text(&case);
        assert!(masked.contains("[가림:"), "{case} -> {masked}");
        for part in ["Zx9qLm2", "eyJzdWIiOiIx", "a1B2c3a1"] {
            assert!(!masked.contains(part), "{case} -> {masked}");
        }
        assert_eq!(r.text(&masked), masked);
    }
}

#[test]
fn secrets_split_by_shell_line_continuation() {
    let v = fake();
    let token = format!("ghp_{}", "a1".repeat(18));
    let (head, tail) = token.split_at(12);
    let r = Redactor::new([v.clone()]);
    for (doc, want) in [
        (
            format!("x {head}\\\n{tail} y\n"),
            "x [가림:github-token] y\n",
        ),
        (format!("x {head}\\\r\n{tail} y"), "x [가림:github-token] y"),
        (format!("a \\\n{}\\\n{} b", &v[..4], &v[4..]), "a \\\n*** b"),
    ] {
        assert_eq!(r.text(&doc), want, "{doc:?}");
    }
}

#[test]
fn known_values_in_escaped_forms() {
    let v = "p@ss w$rd'\"x";
    let r = Redactor::new([v]);
    for text in [
        r#"p@ss\ w\$rd\'\"x"#,
        r#"p@ss w\$rd'\"x"#,
        r#"p@ss w$rd'\''"x"#,
        "p%40ss%20w%24rd%27%22x",
        r#"p@ss w$rd'\\\"x"#,
    ] {
        assert_eq!(r.text(&format!("[{text}]")), "[***]", "{text}");
    }
}

/// 근거로 쓰는 값은 그대로 둠
#[test]
fn evidence_is_not_masked() {
    let r = Redactor::new::<&str>([]);
    for text in [
        "커밋 a91f03c9d8e7b6a5f4e3d2c1b0a9f8e7d6c5b4a3 에서 token 갱신을 고침",
        "git show a91f03c",
        "src/auth/token.rs:42 와 src/password.rs",
        "tests::refresh_token_expires_after_1_hour ... ok",
        "cargo test auth::token::refresh_token2",
        "test_password::rejects_empty",
        "token: src/auth/token.rs:42",
        "secret: ./config/secrets.yaml",
        "TOKEN_FILE=/etc/app/token.txt",
        "fn check_secret(token: &str) -> bool",
        "let token: Option<String> = None;",
        "token = lexer.next_token()",
        "max_tokens: 200000000",
        "tokenizer = \"cl100k_base\"",
        "PWD=/Users/someone/repo",
        "SECRET_KEY=$SECRET_KEY",
        "Authorization: Bearer <token>",
        "Authorization: Bearer $TOKEN",
        "bearer authentication is described",
        "docker run -u 1000:1000 image",
        "git@github.com:org/repo.git",
        "https://github.com/org/repo/commit/a91f03c9d8e7b6a5f4e3",
        "550e8400-e29b-41d4-a716-446655440000",
        "task-manager-integration-tests-pass",
    ] {
        assert_eq!(r.text(text), text);
    }
}

/// 글이 여덟 배가 될 때 시간이 제곱으로 늘지 않음
/// 크기에 비례하는 시간을 볼 조각
const PARTS: &[&str] = &[
    "password=abcdefgh1 ",
    "-----BEGIN PRIVATE KEY----- ",
    "x://a:",
    "sk-",
    "eyJaaaaaaaa.",
    "token=",
    "a \\\n",
    "Cookie: a=b ",
    "secretsecretsecret",
    "mysql ",
    "docker login ",
    "redis-cli x ",
    "digest ",
    "\"name\":\"",
    "name: x\n",
    "login x ",
    "-u a:",
    "cookie: a=",
    "password: ",
    "비밀번호는 ",
    "| password ",
    "bearer ",
    "a.b.",
    "secret=a.",
    "eyJaaaaaaaa.eyJaaaa.",
    "://a:b,",
    "github_pat_",
    "tokens=1 ",
    "A_TOKEN",
    "<property name=\"password\">",
    "<name>password</name> ",
    "<password>\n",
    "<password><![CDATA[a",
    "env('password') ?: ",
    "<string name=\"password\" ",
    "x://a@",
    "x://a@b:c",
    "<password>",
    "<a.password ",
    "name=\"password\" ",
    "value=\"a\" ",
    "a(\"password\", \"",
    "setPassword(\"",
    // 넘기는 꼴이 글자 그대로의 줄바꿈으로 길게 이어지는 모양
    "API_KEY=${X}\\n",
    "password=$X\\n",
    "token=a.b().",
    "cookie: a=${X}\\n",
    "\\n",
    "\\\\\\\\",
    concat!("AKIA", "A1A1A1A1A1A1A1A1"),
    "curl -b 'a=b; ",
    "curl x -su a:",
    "비밀번호 ",
    "\"auth\": \"aaaaaaaa\" ",
    "signing",
    "db_pass=a1",
    "a91f03c 커밋 ",
    "password=a.b(",
    "os.getenv(",
];

/// `PARTS`를 넷으로 나눈 한 몫. 시험 넷이 함께 돎
fn takes_linear_time(share: usize) {
    let r = Redactor::new(["first-secret-line\nsecond-secret-line"]);
    for part in PARTS.iter().skip(share).step_by(4) {
        let time = |bytes: usize| -> Duration {
            let doc = part.repeat(bytes / part.len());
            let once = || {
                let start = Instant::now();
                std::hint::black_box(r.text(&doc));
                start.elapsed()
            };
            (0..3).map(|_| once()).min().unwrap_or_default()
        };
        let (small, large) = (time(10_000), time(80_000));
        // 선형이면 8배, 제곱이면 64배
        assert!(
            large < small * 24 + Duration::from_millis(50),
            "{part:?}: {small:?}에서 {large:?}로 늘어남"
        );
    }
}

#[test]
fn takes_time_in_proportion_to_size_0() {
    takes_linear_time(0);
}

#[test]
fn takes_time_in_proportion_to_size_1() {
    takes_linear_time(1);
}

#[test]
fn takes_time_in_proportion_to_size_2() {
    takes_linear_time(2);
}

#[test]
fn takes_time_in_proportion_to_size_3() {
    takes_linear_time(3);
}
