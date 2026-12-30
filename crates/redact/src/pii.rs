//! 모양이 정해진 개인 정보: 전자우편, 전화번호(`docs/06`의 범위)

use std::sync::LazyLock;

use regex::Regex;

use crate::shapes::{Span, re};

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?P<local>[A-Za-z0-9._%+-]+)(?:@|%40)(?P<domain>(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,24})")
});

/// 휴대전화, 지역 번호, 070·080·050x, `+`로 시작하는 국제 표기
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    // 지역 번호와 앞자리
    let code = r"(?:01[016789]|02|0[3-6][1-5]|0(?:70|80|50\d))";
    // 붙임표와 긴 줄표(앞뒤 빈칸 하나까지), 또는 빈칸
    let cut = r"(?: ?[-‐‑‒–—―－] ?| )";
    re(&[
        // `02)…`, `(010) …`
        format!(r"\(?{code}\) ?\d{{3,4}}{cut}\d{{4}}"),
        format!(r"{code}{cut}\d{{3,4}}{cut}\d{{4}}"),
        r"01[016789]\.\d{3,4}\.\d{4}|010\d{8}".to_owned(),
        format!(r"\+[1-9]\d{{0,2}}(?:{cut}?\(\d{{1,4}}\))?(?:{cut}?\d{{1,4}}){{2,5}}"),
        // 점으로 끊은 국제 표기. 소수와 가리려고 점이 셋 이상
        r"\+[1-9]\d{0,2}(?:\.\d{1,4}){3,5}".to_owned(),
    ]
    .join("|"))
});

pub(crate) fn find(text: &str, spans: &mut Vec<Span>) {
    for found in EMAIL.captures_iter(text) {
        let (Some(all), Some(local), Some(domain)) =
            (found.get(0), found.name("local"), found.name("domain"))
        else {
            continue;
        };
        if !in_userinfo(&text[..all.start()]) && !kept_address(local.as_str(), domain.as_str()) {
            spans.push((all.range(), Some("email")));
        }
    }
    let mut last = None;
    for found in PHONE.find_iter(text) {
        if stands_alone(text, found.start(), found.end(), last) && long_enough(found.as_str()) {
            last = Some(found.end());
            spans.push((found.range(), Some("phone")));
        }
    }
}

/// 접속 주소의 `사용자@호스트` 자리. 전자우편이 아니고 호스트는 근거일 수 있음
fn in_userinfo(before: &str) -> bool {
    let mut from = before.len().saturating_sub(200);
    while !before.is_char_boundary(from) {
        from += 1;
    }
    let token = before[from..]
        // 주소 뒤에 `,`나 `)`로 붙은 것은 다른 글
        .rsplit(|c: char| c.is_whitespace() || "\"',)(<>`".contains(c))
        .next()
        .unwrap_or_default();
    token
        .rfind("://")
        .is_some_and(|at| !token[at + 3..].contains(['/', '?', '#']))
}

/// 남기는 주소: 예약 도메인, 안쪽 호스트 이름, noreply, `git@`, 코틀린의 `this@`, 패키지 `이름@버전`,
/// `@2x.png` 같은 파일 이름
fn kept_address(local: &str, domain: &str) -> bool {
    static KEPT: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?i)^(?:(?:[a-z0-9-]+\.)*example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example",
            r"|(?:[a-z0-9-]+\.)+(?:internal|local|service)|(?:[a-z0-9-]+\.)*compute\.amazonaws\.com",
            r"|(?:[a-z0-9-]+\.)*noreply\.(?:[a-z0-9-]+\.)*[a-z]+",
            r"|v?\d+\.\d+\..*|(?:[a-z0-9-]+\.)+(?:png|jpe?g|gif|svg|webp))$",
        ))
    });
    let local = local.to_ascii_lowercase();
    matches!(
        local.as_str(),
        "git" | "this" | "super" | "noreply" | "no-reply" | "donotreply" | "do-not-reply"
    ) || KEPT.is_match(domain)
}

/// 다른 낱말이나 수의 일부가 아님. `last`는 앞서 찾은 전화번호가 끝난 자리
fn stands_alone(text: &str, start: usize, end: usize, last: Option<usize>) -> bool {
    let number = &text[start..end];
    let mut back = text[..start].chars().rev();
    let before = back.next();
    let glued = |c: char| c.is_ascii_alphanumeric() || "_.-/+".contains(c);
    // `(`로 여는 것은 `TEL(02)…`처럼 붙여 적음
    if !number.starts_with('(') && before.is_some_and(glued) {
        // `T.010-…`, `홍길동/010-…`, `02-…/010-…`: `.`이나 `/` 앞이 수가 아니거나 다른 전화번호
        let mark = matches!(before, Some('.' | '/'));
        let label = back.next().is_none_or(|c| !c.is_ascii_digit());
        let listed = last == Some(start - 1);
        if !(mark && (label || listed) && number.contains(['-', ')'])) {
            return false;
        }
    }
    let mut after = text[end..].chars();
    match after.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => false,
        Some('-' | '.' | ':') => !after.next().is_some_and(|c| c.is_ascii_digit()),
        _ => true,
    }
}

/// 국제 표기는 숫자가 9~15개
fn long_enough(number: &str) -> bool {
    let digits = number.bytes().filter(u8::is_ascii_digit).count();
    !number.starts_with('+') || (9..=15).contains(&digits)
}
