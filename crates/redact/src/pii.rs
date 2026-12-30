//! 모양이 정해진 개인 정보: 전자우편, 전화번호(`docs/06`의 범위)

use std::sync::LazyLock;

use regex::Regex;

use crate::shapes::{Span, re};

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?P<local>[A-Za-z0-9._%+-]+)(?:@|%40)(?P<domain>(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,24})")
});

/// 붙임표와 긴 줄표
const DASH: &str = "[-‐‑‒–—―－]";

/// 모양이 정해진 번호: 휴대전화, 지역 번호, 070·080·050x
static FIXED: LazyLock<Regex> = LazyLock::new(|| {
    // 지역 번호와 앞자리
    let code = r"(?:01[016789]|02|0[3-6][1-5]|0(?:70|80|50\d))";
    // 줄표(앞뒤 빈칸 하나까지), 또는 빈칸
    let cut = format!("(?: ?{DASH} ?| )");
    re(&[
        // `02)…`, `(010) …`
        format!(r"\(?{code}\) ?\d{{3,4}}{cut}\d{{4}}"),
        format!(r"{code}{cut}\d{{3,4}}{cut}\d{{4}}"),
        r"01[016789]\.\d{3,4}\.\d{4}|010\d{8}".to_owned(),
    ]
    .join("|"))
});

/// `+`로 시작하는 국제 표기. 숫자와 구분자의 덩어리를 통째로 봄. 뒤에 다른 번호가 붙어 있으면
/// 나누지 않고 함께 가림
static ABROAD: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"\+[1-9](?:(?: ?{DASH} ?|[ .])?(?:\(\d{{1,4}}\)|\d))+"
    ))
});

/// diff로 더한 줄의 날짜와 네 칸짜리 IP. 국제 번호가 아님
static DATE_OR_IP: LazyLock<Regex> = LazyLock::new(|| {
    let octet = r"(?:25[0-5]|2[0-4]\d|1?\d?\d)";
    re(&format!(
        r"^\+(?:20\d\d-\d\d-\d\d|{octet}(?:\.{octet}){{3}})(?: |$)"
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
    // 국제 표기가 끝난 자리. 차례로 담겨 있음
    let mut abroad = Vec::new();
    for found in ABROAD.find_iter(text) {
        let start = found.start();
        let data = at_line_start(text, start) && DATE_OR_IP.is_match(found.as_str());
        if !data && international(found.as_str()) && !glued_before(text, start) {
            abroad.push(found.end());
            spans.push((found.range(), Some("phone")));
        }
    }
    let mut last = None;
    phones(text, &FIXED, |start, end| {
        let listed = last == Some(start.wrapping_sub(1))
            || abroad.binary_search(&start.wrapping_sub(1)).is_ok();
        let stands = stands_alone(text, start, end, listed);
        if stands {
            last = Some(end);
            spans.push((start..end, Some("phone")));
        }
        stands
    });
}

/// 국제 번호는 숫자가 9개 이상. 점으로만 끊은 것은 소수와 가리려고 점이 셋 이상
fn international(number: &str) -> bool {
    let digits = number.bytes().filter(u8::is_ascii_digit).count();
    let dotted = number
        .bytes()
        .all(|b| b == b'+' || b == b'.' || b.is_ascii_digit())
        && number.contains('.');
    digits >= 9 && (!dotted || number.matches('.').count() >= 3)
}

fn at_line_start(text: &str, at: usize) -> bool {
    at == 0 || text[..at].ends_with('\n')
}

/// 낱말이나 수에 붙어 있음. 줄 맨 앞의 `+`, `-`는 diff 표시라 붙은 것이 아님
fn glued_before(text: &str, start: usize) -> bool {
    text[..start].chars().next_back().is_some_and(|c| {
        let diff = matches!(c, '+' | '-') && at_line_start(text, start - 1);
        !diff && (c.is_ascii_alphanumeric() || "_.-/+".contains(c))
    })
}

/// 맞는 자리를 차례로 봄. 받지 않은 자리는 통째로 넘기지 않고 바로 뒤에서 다시 찾음.
/// 번호의 길이에 끝이 있어 글 길이에 비례함
fn phones(text: &str, pattern: &Regex, mut take: impl FnMut(usize, usize) -> bool) {
    let mut from = 0;
    while let Some(found) = pattern.find_at(text, from) {
        from = if take(found.start(), found.end()) {
            found.end()
        } else {
            // 번호는 ASCII 글자로 시작함
            found.start() + 1
        };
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

/// 남기는 주소: 예약 도메인, noreply, `git@`, 코틀린의 `this@Name`, 안쪽 호스트의 기계 계정,
/// systemd의 `이름@값.service`, 패키지 `이름@버전`, `@2x.png` 같은 파일 이름
fn kept_address(local: &str, domain: &str) -> bool {
    static KEPT: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"(?i)^(?:(?:[a-z0-9-]+\.)*example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example",
            r"|(?:[a-z0-9-]+\.)*noreply\.(?:[a-z0-9-]+\.)*[a-z]+",
            r"|v?\d+\.\d+\..*|(?:[a-z0-9-]+\.)+(?:png|jpe?g|gif|svg|webp))$",
        ))
    });
    static INSIDE: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?i)^(?:(?:[a-z0-9-]+\.)+(?:internal|local|service)|(?:[a-z0-9-]+\.)*compute\.amazonaws\.com)$",
        )
    });
    let kotlin = matches!(local, "this" | "super") && domain.starts_with(char::is_uppercase);
    let unit = domain
        .strip_suffix(".service")
        .is_some_and(|name| !name.contains('.'));
    let local = local.to_ascii_lowercase();
    let machine = matches!(
        local.as_str(),
        "root"
            | "deploy"
            | "ubuntu"
            | "centos"
            | "ec2-user"
            | "admin"
            | "git"
            | "app"
            | "getty"
            | "postgres"
            | "postgresql"
            | "jenkins"
            | "kubernetes-admin"
    ) && INSIDE.is_match(domain);
    if kotlin || unit || machine {
        return true;
    }
    matches!(
        local.as_str(),
        "git" | "noreply" | "no-reply" | "donotreply" | "do-not-reply"
    ) || KEPT.is_match(domain)
}

/// 다른 낱말이나 수의 일부가 아님. `listed`는 바로 앞이 다른 전화번호
fn stands_alone(text: &str, start: usize, end: usize, listed: bool) -> bool {
    let number = &text[start..end];
    // `(`로 여는 것은 `TEL(02)…`처럼 붙여 적음
    if !number.starts_with('(') && glued_before(text, start) {
        // `T.010-…`, `홍길동/010-…`, `02-…/010-…`: `.`이나 `/` 앞이 수가 아니거나 다른 전화번호
        let mut back = text[..start].chars().rev();
        let mark = matches!(back.next(), Some('.' | '/'));
        let label = back.next().is_none_or(|c| !c.is_ascii_digit());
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
