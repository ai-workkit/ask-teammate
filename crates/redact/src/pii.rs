//! 모양이 정해진 개인 정보: 전자우편, 전화번호(`docs/06`의 범위)

use std::sync::LazyLock;

use regex::Regex;

use crate::shapes::{Span, re};

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?P<local>[A-Za-z0-9._%+-]+)@(?P<domain>(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,24})")
});

/// 휴대전화, 070, 지역 번호, `+`로 시작하는 국제 표기
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"01[016789](?:-\d{3,4}-|\.\d{3,4}\.| \d{3,4} )\d{4}|010\d{8}",
        r"|(?:\((?:02|0[3-6][1-5]|070)\) ?|(?:02|0[3-6][1-5]|070)[- ])\d{3,4}[- ]\d{4}",
        r"|\+[1-9]\d{0,2}(?:[- ]?\(\d{1,4}\))?(?:[- ]?\d{1,4}){2,5}",
    ))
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
    for found in PHONE.find_iter(text) {
        if stands_alone(text, found.start(), found.end()) && long_enough(found.as_str()) {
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
        .rsplit(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .next()
        .unwrap_or_default();
    token
        .rfind("://")
        .is_some_and(|at| !token[at + 3..].contains(['/', '?', '#']))
}

/// 남기는 주소: 예약 도메인, noreply, `git@`, 패키지 `이름@버전`, `@2x.png` 같은 파일 이름
fn kept_address(local: &str, domain: &str) -> bool {
    static KEPT: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?i)^(?:(?:[a-z0-9-]+\.)*example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example",
            r"|(?:[a-z0-9-]+\.)*noreply\.(?:[a-z0-9-]+\.)*[a-z]+",
            r"|v?\d+\.\d+\..*|(?:[a-z0-9-]+\.)+(?:png|jpe?g|gif|svg|webp))$",
        ))
    });
    let local = local.to_ascii_lowercase();
    matches!(
        local.as_str(),
        "git" | "noreply" | "no-reply" | "donotreply" | "do-not-reply"
    ) || KEPT.is_match(domain)
}

/// 다른 낱말이나 수의 일부가 아님
fn stands_alone(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let glued = |c: char| c.is_ascii_alphanumeric() || "_.-/+".contains(c);
    if before.is_some_and(glued) {
        return false;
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
