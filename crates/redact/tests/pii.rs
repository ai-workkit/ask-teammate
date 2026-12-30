//! 전자우편과 전화번호. 주소와 번호는 지어낸 것

use std::time::{Duration, Instant};

use askt_redact::Redactor;

/// (가릴 글, 남으면 안 되는 조각, 결과)
const LEAKS: &[(&str, &str, &str)] = &[
    (
        "메일은 kim.minsu@corp.test 로",
        "kim.minsu",
        "메일은 [가림:email] 로",
    ),
    (
        "<Kim+dev_1@mail.corp.co.invalid>",
        "Kim+dev",
        "<[가림:email]>",
    ),
    ("mailto:lee@corp.test.", "lee@", "mailto:[가림:email]."),
    (
        "담당자 park@corp.test입니다",
        "park@",
        "담당자 [가림:email]입니다",
    ),
    ("_choi@163.test", "choi", "[가림:email]"),
    (
        "https://corp.test/u?email=jung@corp.test",
        "jung@",
        "https://corp.test/u?email=[가림:email]",
    ),
    ("\\nkang@corp.test\\n", "kang", "\\n[가림:email]\\n"),
    (
        "Co-authored-by: Han <han@corp.test>",
        "han@",
        "Co-authored-by: Han <[가림:email]>",
    ),
    ("010-2345-6789", "2345", "[가림:phone]"),
    ("연락처010.2345.6789로", "2345", "연락처[가림:phone]로"),
    ("tel:01023456789", "2345", "tel:[가림:phone]"),
    ("phone=010 2345 6789,", "2345", "phone=[가림:phone],"),
    ("011-345-6789", "6789", "[가림:phone]"),
    ("02-345-6789", "6789", "[가림:phone]"),
    ("031-2345-6789.", "2345", "[가림:phone]."),
    ("(02) 2345-6789", "2345", "[가림:phone]"),
    ("070-2345-6789", "2345", "[가림:phone]"),
    ("+82 10-2345-6789", "2345", "[가림:phone]"),
    ("+82-2-345-6789", "6789", "[가림:phone]"),
    ("+821023456789", "2345", "[가림:phone]"),
    ("+82 (0)10-2345-6789", "2345", "[가림:phone]"),
    ("+1 (555) 234-5678", "5678", "[가림:phone]"),
    ("+44 20 7946 0958", "7946", "[가림:phone]"),
    ("\\t010-2345-6789\\n", "2345", "\\t[가림:phone]\\n"),
    (
        "curl x \\\n -d phone=010-2345-6789",
        "2345",
        "curl x \\\n -d phone=[가림:phone]",
    ),
    ("02)2345-6789", "2345", "[가림:phone]"),
    ("031)234-5678", "5678", "[가림:phone]"),
    ("070)2345-6789", "2345", "[가림:phone]"),
    ("010)2345-6789", "2345", "[가림:phone]"),
    ("(010) 2345-6789", "2345", "[가림:phone]"),
    ("TEL(02)2345-6789", "2345", "TEL[가림:phone]"),
    ("0507-2345-6789", "2345", "[가림:phone]"),
    ("0505-234-2345", "2345", "[가림:phone]"),
    ("080-234-2345", "2345", "[가림:phone]"),
    ("T.010-2345-6789", "2345", "T.[가림:phone]"),
    ("M.010-2345-6789", "2345", "M.[가림:phone]"),
    ("H.P.010-2345-6789", "2345", "H.P.[가림:phone]"),
    ("홍길동/010-2345-6789", "2345", "홍길동/[가림:phone]"),
    (
        "02-999-1234/010-2345-6789",
        "2345",
        "[가림:phone]/[가림:phone]",
    ),
    ("010 - 2345 - 6789", "2345", "[가림:phone]"),
    ("010–2345–6789", "2345", "[가림:phone]"),
    ("02 — 345 — 6789", "6789", "[가림:phone]"),
    ("+82.10.2345.6789", "2345", "[가림:phone]"),
    ("q=kim%40corp.test", "kim%40", "q=[가림:email]"),
    (
        "https://corp.test,lee@corp.test",
        "lee@",
        "https://corp.test,[가림:email]",
    ),
    (
        "(https://corp.test)park@corp.test)",
        "park@",
        "(https://corp.test)[가림:email])",
    ),
    (
        "kim@corp.test,lee@corp.test",
        "lee@",
        "[가림:email],[가림:email]",
    ),
    // 안쪽 도메인이라도 사람의 주소는 가림
    ("kim.minsu@corp.local", "minsu", "[가림:email]"),
    ("lee@corp.internal", "lee@", "[가림:email]"),
    ("jung@api.corp.service", "jung@", "[가림:email]"),
    (
        "choi@ec2-1-2-3-4.compute.amazonaws.com",
        "choi@",
        "[가림:email]",
    ),
    ("this@corp.test", "this@", "[가림:email]"),
    ("super@corp.test", "super@", "[가림:email]"),
    // 두 번호가 붙어 있으면 함께 가림
    ("+82 10-2345-6789 - 010-1111-2222", "1111", "[가림:phone]"),
    ("+82 10-2345-6789 010-1111-2222", "1111", "[가림:phone]"),
    ("+82 10 - 2345 - 6789", "2345", "[가림:phone]"),
    ("+82 010-2345-6789", "2345", "[가림:phone]"),
    ("+1 415 - 555 - 2671", "2671", "[가림:phone]"),
    ("+1 (415) 555 - 2671", "2671", "[가림:phone]"),
    ("+49 151 1234 - 5678", "5678", "[가림:phone]"),
    ("+49 031 1234 56789", "1234", "[가림:phone]"),
    (
        "+82 10-2345-6789 +1 415 555 2671",
        "2671",
        "[가림:phone] [가림:phone]",
    ),
    (
        "+82-10-2345-6789/010-9876-5432",
        "9876",
        "[가림:phone]/[가림:phone]",
    ),
    ("+82 10 2345 6789abc", "2345", "[가림:phone]abc"),
    // diff로 더하거나 뺀 줄
    ("+010-2345-6789,홍길동", "2345", "+[가림:phone],홍길동"),
    ("+01023456789,홍길동", "2345", "+[가림:phone],홍길동"),
    ("-010-2345-6789", "2345", "-[가림:phone]"),
    ("a\n-010-2345-6789\nb", "2345", "a\n-[가림:phone]\nb"),
    ("a\n+02-345-6789", "6789", "a\n+[가림:phone]"),
    ("-+82 10-2345-6789", "2345", "-[가림:phone]"),
    ("a\n+82.10.2345.6789", "2345", "a\n[가림:phone]"),
    (r"a\n+010-2345-6789\n", "2345", r"a\n+[가림:phone]\n"),
    (
        "+2026-12-30 010-2345-6789",
        "2345",
        "+2026-12-30 [가림:phone]",
    ),
    // 비밀값 규칙과 겹치면 비밀값의 종류를 남김
    (
        "password: kim.minsu@corp.test",
        "minsu",
        "password: [가림:password]",
    ),
    (
        "DB_PASSWORD=010-2345-6789",
        "2345",
        "DB_PASSWORD=[가림:password]",
    ),
    (
        "postgres://app:Zx9qLm2V@db.corp.test/x",
        "Zx9q",
        "postgres://app:[가림:url-password]@db.corp.test/x",
    ),
];

const KEEP: &[&str] = &[
    "+2026-12-30 10:20:30",
    "a\n+2026-12-30\n+192.168.100.200\n",
    "+192.168.100.200 8080",
    "postgres@db.corp.internal postgresql@db.corp.local centos@node1.local",
    "jenkins@ci.corp.internal kubernetes-admin@cluster.local",
    "user@example.com, a@mail.example.org, b@shop.example",
    "noreply@corp.test no-reply@corp.test",
    "12345+someone@users.noreply.github.com",
    "return this@MainActivity.lifecycleScope; super@Outer.toString()",
    "deploy@db.corp.internal root@node1.local ec2-user@ip-10-0-0-1.ap-northeast-2.compute.amazonaws.com",
    "deploy@prod.corp.internal getty@tty1.service this@MainActivity.finish()",
    "app@redis.default.svc.cluster.local git@api.payments.service",
    "대표 번호 1588-1234, 1566 5678",
    "+3.14159265358 +1.000.000",
    "2.010-2345-6789 build/2026/010-2345",
    "git@github.com:ai-workkit/ask-teammate.git",
    "ssh://git@corp.test:22/x.git",
    "https://deploy@git.corp.test/x",
    "react@18.2.0 lodash@4.17.21 @types/node@20.1.0",
    "golang.org/x/net@v0.17.0 pkg@1.0.0-beta.rc",
    "uses: actions/checkout@v4 image@sha256:9f86d081884c7d65",
    "assets/icon@2x.png",
    "@kim 님, @ai-workkit/reviewers 확인",
    "@app.route(\"/x\")\n@pytest.mark.parametrize\n@org.junit.jupiter.api.Test",
    "2026-12-30 2026.12.30 30/12/2026 09:41:07 +09:00 2026-12-30T09:41:07+09:00",
    "v1.2.3 0.10.2 버전 010.2.3",
    "#25 PR #1234 issues/74",
    "localhost:8080 127.0.0.1:5432 :3000",
    "커밋 0101234567a 01012345678abc a01012345678 9f86d081884c7d65",
    "src/a.rs:120-135 L10-L20 120:135",
    "550e8400-e29b-0101-2345-446655440000",
    "@@ -10,7 +10,8 @@ +1234 -5678",
    "1735530000 1010234567890 0212345678",
    "02-2026-1231-1 100-2345-6789",
];

#[test]
fn masks_addresses_and_numbers() {
    let r = Redactor::new::<&str>([]);
    for (text, part, want) in LEAKS {
        let masked = r.text(text);
        assert!(!masked.contains(part), "{text:?} -> {masked:?}");
        assert_eq!(masked, *want, "{text:?}");
        assert_eq!(r.text(&masked), masked, "두 번 가려도 같음 {text:?}");
    }
}

#[test]
fn leaves_look_alikes() {
    let r = Redactor::new::<&str>([]);
    for text in KEEP {
        assert_eq!(r.text(text), *text);
    }
}

#[test]
fn takes_time_in_proportion_to_size() {
    let r = Redactor::new::<&str>([]);
    for part in [
        "a",
        "a@",
        "a@a.",
        "a@bb.c.",
        "x://a@",
        "a@b.co ",
        "010-",
        "010-2345-6789 ",
        "+1 ",
        "+82(1)",
        "02) ",
        "010 - ",
        "+82 10-2345-6789 010-1111-2222 ",
        "010-2345-6789-",
        "+1 23-",
        "(02) 345-6789-",
        "010-2345-6789/",
        "a%40",
        "+1.1",
    ] {
        let time = |bytes: usize| {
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
