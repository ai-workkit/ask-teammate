//! 전자우편과 전화번호. 주소와 번호는 지어낸 것

mod common;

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
    "1735530000 10102345678900 0212345678",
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
        concat!("900101", "-"),
        concat!("900101", "-1234567 "),
        concat!("900101", "1"),
    ] {
        common::assert_linear(&r, part);
    }
}

/// 진짜로 보일 수 있는 번호를 적지 않으려고 조각을 이어 만듦
#[test]
fn resident_ids() {
    let r = Redactor::new::<&str>([]);
    let id = |parts: &[&str]| parts.concat();
    let birth = id(&["90", "01", "01"]);
    let tail = id(&["1", "234", "567"]);
    let stars = id(&["2", "******"]);
    let mark = "[가림:resident-id]";
    for (text, expected) in [
        (format!("{birth}-{tail}"), mark.to_owned()),
        (format!("{birth} - {tail}"), mark.to_owned()),
        (format!("{birth}–{tail}"), mark.to_owned()),
        (format!("{birth}{tail}"), mark.to_owned()),
        (format!("{birth}-{stars}"), mark.to_owned()),
        (format!("{birth}{stars}"), mark.to_owned()),
        (
            format!("번호는 {birth}-{tail}입니다"),
            format!("번호는 {mark}입니다"),
        ),
        (format!("id={birth}{tail},"), format!("id={mark},")),
        (format!("-{birth}-{tail}"), format!("-{mark}")),
        (
            format!("{birth}-{tail}/{birth}-{stars}"),
            format!("{mark}/{mark}"),
        ),
        (id(&["00", "02", "29", "-8", "000000"]), mark.to_owned()),
        // 2017~2033년 밀리초 시각과 겹치는 앞자리는 번호라고 적었을 때
        (
            id(&["주민번호 ", "18", "0101", "3", "000000"]),
            format!("주민번호 {mark}"),
        ),
        (id(&["18", "0101", "-3", "000000"]), mark.to_owned()),
    ] {
        let masked = r.text(&text);
        assert_eq!(masked, expected, "{text}");
        assert_eq!(r.text(&masked), masked, "{text}");
    }
    for text in [
        // 밀리초 시각, 주문 번호, ISBN, 날짜와 시각을 이은 번호
        id(&["created_at=", "18", "0105", "1234567"]),
        id(&["17", "0101", "3000000"]),
        id(&["order ", "20261230", "00123"]),
        "ISBN 9788968481475, 978-89-6848-147-5".to_owned(),
        "20261230-191245 202612301912 20261230191245123".to_owned(),
        // 해시와 긴 수의 일부, 소수
        id(&["a3f", &birth, &tail]),
        id(&[&birth, &tail, "9"]),
        id(&["9", &birth, "-", &tail]),
        id(&["0.", &birth, &tail]),
        // 없는 날짜, 첫 자리가 0이나 9
        id(&["90", "02", "30", "-", &tail]),
        id(&["90", "13", "01", "-", &tail]),
        id(&[&birth, "-9", "234567"]),
        id(&[&birth, "-0", "234567"]),
    ] {
        assert_eq!(r.text(&text), text);
    }
}

/// 번호 조각: 생년월일 여섯 자리와 일곱 자리
fn birth_and_tail() -> (String, String) {
    (["90", "01", "01"].concat(), ["1", "234", "567"].concat())
}

fn assert_masked(cases: &[(String, String)]) {
    let r = Redactor::new::<&str>([]);
    for (text, expected) in cases {
        let masked = r.text(text);
        assert_eq!(&masked, expected, "{text}");
        assert_eq!(&r.text(&masked), expected, "{text}");
    }
}

#[test]
fn resident_id_split_by_one_space() {
    let (birth, tail) = birth_and_tail();
    let mark = "[가림:resident-id]";
    assert_masked(&[
        (format!("{birth} {tail}"), mark.to_owned()),
        (
            format!("주민번호 {birth} {tail}"),
            format!("주민번호 {mark}"),
        ),
        (format!("{birth} 1******"), mark.to_owned()),
    ]);
}

#[test]
fn resident_id_hidden_tail() {
    let (birth, _) = birth_and_tail();
    let mark = "[가림:resident-id]";
    let mut cases = Vec::new();
    for hide in ["*", "＊", "●", "○", "•", "x", "X", "#"] {
        cases.push((format!("{birth}-1{}", hide.repeat(6)), mark.to_owned()));
        cases.push((format!("{birth}-{}", hide.repeat(7)), mark.to_owned()));
    }
    assert_masked(&cases);
}

/// 붙여 쓴 13자리의 예외는 `17`, `18`뿐
#[test]
fn resident_id_plain_exception_is_narrow() {
    let tail = ["3", "234", "567"].concat();
    let mark = "[가림:resident-id]";
    let mut cases = Vec::new();
    for year in ["15", "16", "19"] {
        cases.push((format!("{year}{}{tail}", "0315"), mark.to_owned()));
    }
    for year in ["17", "18"] {
        let plain = format!("{year}{}{tail}", "0315");
        cases.push((plain.clone(), plain));
    }
    assert_masked(&cases);
}

#[test]
fn resident_id_labels() {
    let plain = ["17", "0315", "3", "234567"].concat();
    let mark = "[가림:resident-id]";
    let cases: Vec<(String, String)> = [
        "residentNumber=",
        "\"residentRegistrationNumber\":\"",
        "resident_no=",
        "residentId: ",
        "jumin=",
        "juminNo ",
        "외국인번호 ",
        "외국인 번호: ",
        "foreignerNumber=",
    ]
    .iter()
    .map(|label| (format!("{label}{plain}"), format!("{label}{mark}")))
    .collect();
    assert_masked(&cases);
    // 미국의 번호 이름은 이름표로 치지 않음
    let other = format!("ssn={plain}");
    assert_masked(&[(other.clone(), other)]);
}

/// 문서 도구가 붙임표 자리에 넣는 빼기 기호(U+2212)
#[test]
fn minus_sign_splits_numbers() {
    let (birth, tail) = birth_and_tail();
    assert_masked(&[
        (
            format!("{birth}\u{2212}{tail}"),
            "[가림:resident-id]".to_owned(),
        ),
        (
            format!("{birth} \u{2212} {tail}"),
            "[가림:resident-id]".to_owned(),
        ),
        (
            "010\u{2212}2345\u{2212}6789".to_owned(),
            "[가림:phone]".to_owned(),
        ),
        (
            "+82 10\u{2212}2345\u{2212}6789".to_owned(),
            "[가림:phone]".to_owned(),
        ),
    ]);
    // 수식의 뺄셈은 남음
    for text in [
        "y = 1000 \u{2212} 234 \u{2212} 5678",
        "f(x) = x^2 \u{2212} 4x \u{2212} 12",
        "합계 1234567 \u{2212} 234567 = 1000000",
        "v = 2026 \u{2212} 1990, d = +1 \u{2212} 2",
        "-3.5 \u{2212} 0.25",
    ] {
        let same = text.to_owned();
        assert_masked(&[(same.clone(), same)]);
    }
}

/// 붙여 쓴 `17` 번호는 이름표가 있어야 가려지므로 이름표마다 따로 지켜짐
#[test]
fn each_resident_label_counts() {
    let plain = ["17", "0315", "3", "234567"].concat();
    let cases: Vec<(String, String)> =
        ["외국인등록 ", "외국인 등록 ", "rrn=", "RRN: ", "Resident "]
            .iter()
            .map(|label| {
                (
                    format!("{label}{plain}"),
                    format!("{label}[가림:resident-id]"),
                )
            })
            .collect();
    assert_masked(&cases);
}

#[test]
fn thirty_first_of_a_short_month_is_not_a_date() {
    let tail = ["1", "234", "567"].concat();
    let mut cases = Vec::new();
    for month in ["04", "06", "09", "11"] {
        let text = format!("90{month}31-{tail}");
        cases.push((text.clone(), text));
        cases.push((
            format!("90{month}30-{tail}"),
            "[가림:resident-id]".to_owned(),
        ));
    }
    assert_masked(&cases);
}

#[test]
fn split_number_followed_by_a_digit_stays() {
    let (birth, tail) = birth_and_tail();
    let cases: Vec<(String, String)> = ["-", " "]
        .iter()
        .map(|cut| {
            let text = format!("{birth}{cut}{tail}8");
            (text.clone(), text)
        })
        .collect();
    assert_masked(&cases);
}

#[test]
fn other_blanks_split_numbers() {
    let (birth, tail) = birth_and_tail();
    let id = "[가림:resident-id]".to_owned();
    let phone = "[가림:phone]".to_owned();
    let mut cases = Vec::new();
    for blank in [
        "\t", "\u{a0}", "\u{3000}", "\u{202f}", "\u{2009}", "\u{2007}",
    ] {
        cases.push((format!("{birth}{blank}{tail}"), id.clone()));
        cases.push((format!("{birth}{blank}-{blank}{tail}"), id.clone()));
        cases.push((format!("010{blank}2345{blank}6789"), phone.clone()));
        cases.push((format!("010{blank}-{blank}2345-6789"), phone.clone()));
        cases.push((format!("(02){blank}345-6789"), phone.clone()));
        cases.push((format!("+82{blank}10{blank}2345{blank}6789"), phone.clone()));
        cases.push((format!("+1 415{blank}-{blank}555-2671"), phone.clone()));
    }
    // diff로 더한 날짜와 IP는 뒤의 빈칸이 달라도 남음
    for text in ["+2026-12-30\u{a0}10:20:30", "+192.168.100.200\u{3000}8080"] {
        cases.push((text.to_owned(), text.to_owned()));
    }
    assert_masked(&cases);
}

/// diff로 더한 줄의 날짜는 남음
#[test]
fn added_date_columns_stay() {
    let cases: Vec<(String, String)> = [
        "+1969-12-29\t1",
        "+1969-12-29 1",
        "a\n+2026-12-30\t12\t345\n",
        "+2026-12-30\t2026-12-31\t1",
        "+192.168.100.200\t8080\t1",
    ]
    .iter()
    .map(|text| ((*text).to_owned(), (*text).to_owned()))
    .collect();
    assert_masked(&cases);
}

/// 날짜나 IP 뒤 칸의 번호는 가림
#[test]
fn a_number_after_an_added_date_is_masked() {
    let cases: Vec<(String, String)> = ["+1969-12-29\t", "+2026-12-30 ", "a\n+192.168.100.200\t"]
        .iter()
        .flat_map(|head| {
            ["82-10-2345-6789", "82\t10\t2345\t6789", "345-6789"]
                .iter()
                .map(move |number| (format!("{head}{number}"), format!("{head}[가림:phone]")))
        })
        .collect();
    assert_masked(&cases);
}

/// 탭으로 띄워도 전화번호 꼴이면 가림. 정수 열과 구분되지 않으면 가리는 쪽
#[test]
fn tabbed_international_numbers_are_masked() {
    let phone = "[가림:phone]";
    assert_masked(&[
        ("+82\t10-2345-6789".to_owned(), phone.to_owned()),
        ("+82\t10\t2345\t6789".to_owned(), phone.to_owned()),
        ("a\n+82\t10\t2345\t6789".to_owned(), format!("a\n{phone}")),
        ("+33\t1\t23\t45\t67\t89".to_owned(), phone.to_owned()),
        ("+1\t234\t567\t890".to_owned(), phone.to_owned()),
        (
            "이름\t+82\t10\t2345\t6789".to_owned(),
            format!("이름\t{phone}"),
        ),
        // 번호 뒤에 한 자리 칸이 이어지는 꼴. 정수 열도 국제 번호와 구분되지 않아 가림
        ("+12345676789\t0\t8".to_owned(), phone.to_owned()),
        ("+82\t10\t2345\t6789\t0\t8".to_owned(), phone.to_owned()),
        ("+1\t0\t3\t4500\t12000".to_owned(), phone.to_owned()),
        ("x +12345676789\t0\t8".to_owned(), format!("x {phone}")),
        // 줄 가운데의 날짜 꼴은 예외가 아님
        ("x +1969-12-29 1".to_owned(), format!("x {phone}")),
    ]);
}

/// 날짜 뒤에 남은 숫자가 6자리까지는 남고 7자리부터 가림
#[test]
fn short_rest_after_an_added_date_stays() {
    let six = "+2026-12-30 123456".to_owned();
    assert_masked(&[
        (six.clone(), six),
        (
            "+2026-12-30 1234567".to_owned(),
            "+2026-12-30 [가림:phone]".to_owned(),
        ),
    ]);
}

/// 번호의 일부가 날짜로 읽혀도 숫자나 붙임표가 붙어 있으면 날짜로 빼지 않음
#[test]
fn digits_that_only_look_like_a_date_count() {
    let date = ["1999", "-12-", "31"].concat();
    let head = "+2026-12-30 ";
    let cases: Vec<(String, String)> = [
        format!("82-{date}"),
        format!("82\u{2212}{date}"),
        format!("{date}-82"),
        format!("82{date}"),
        format!("{date}82"),
    ]
    .iter()
    .map(|rest| (format!("{head}{rest}"), format!("{head}[가림:phone]")))
    .collect();
    assert_masked(&cases);
}

/// 전각 숫자
fn wide(ascii: &str) -> String {
    ascii
        .chars()
        .map(|c| match c.to_digit(10) {
            Some(d) => char::from_u32('０' as u32 + d).unwrap_or(c),
            None => c,
        })
        .collect()
}

#[test]
fn wide_digits_after_an_added_date_count() {
    let head = "+2026-12-30 ";
    // 해의 앞 두 자리만 보통 숫자인 날짜
    let date = format!("20{}", wide("26-12-31"));
    let number = ["010", "1234", "5678"].join(" ");
    let masked = |rest: String| (format!("{head}{rest}"), format!("{head}[가림:phone]"));
    assert_masked(&[
        masked(date.clone()),
        masked(format!("{date} {number}")),
        masked(format!("{date} 1234567")),
        masked(wide(&number)),
        masked(wide("1234567")),
        masked(format!("82{}", wide("1234567"))),
    ]);
    let short = format!("{head}{}", wide("123456"));
    assert_masked(&[(short.clone(), short)]);
}

/// 국제 번호도 날짜 뒤의 번호처럼 전각 숫자를 셈
#[test]
fn wide_digits_in_an_international_number_count() {
    let phone = "[가림:phone]";
    let rest = ["10", "2345", "6789"];
    let dashed = rest.map(wide).join("-");
    assert_masked(&[
        (format!("+82-{dashed}"), phone.to_owned()),
        (
            format!("+82 {}", rest.map(wide).join(" ")),
            phone.to_owned(),
        ),
        (format!("+82{}", wide(&rest.concat())), phone.to_owned()),
        // 뒤 네 자리만 전각
        (format!("+82-10-2345-{}", wide("6789")), phone.to_owned()),
        (format!("전화 +82-{dashed} 끝"), format!("전화 {phone} 끝")),
    ]);
    // 여덟 자리까지는 보통 숫자처럼 남음
    let short = format!("+8{}", wide("2345678"));
    assert_masked(&[(short.clone(), short)]);
}

/// 날짜 앞의 붙은 글자를 볼 때 여러 바이트 글자의 가운데를 자르지 않음
#[test]
fn a_date_after_wide_characters_is_read_whole() {
    let head = "+2026-12-30";
    for blank in ["\u{3000}", "\u{a0}", "\u{202f}"] {
        // 날짜 두 개뿐이면 남음
        let dates = format!("{head}{blank}{}{blank}2026-12-31", wide("1"));
        // 날짜 밖의 숫자가 일곱 개면 가림
        let number = format!("{head}{blank}{}{blank}2026-12-31", wide("1234567"));
        assert_masked(&[
            (dates.clone(), dates),
            (number, format!("{head}{blank}{}", "[가림:phone]")),
        ]);
    }
}
