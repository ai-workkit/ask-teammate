//! 모양이 정해진 개인 정보: 전자우편, 전화번호(`docs/06`의 범위), 주민등록번호, 외국인등록번호

use std::sync::LazyLock;

use regex::Regex;

use crate::shapes::{Span, re};

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?P<local>[A-Za-z0-9._%+-]+)(?:@|%40)(?P<domain>(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,24})")
});

/// 붙임표, 긴 줄표, 빼기 기호(U+2212)
const DASH: &str = "[-‐‑‒–—―－\u{2212}]";

/// 번호를 띄우는 빈칸: 보통 빈칸, 탭, 줄바꿈 없는 빈칸(U+00A0, U+202F, U+2007), 전각 빈칸(U+3000),
/// 좁은 빈칸(U+2009)
const BLANK: &str = "[ \t\u{a0}\u{3000}\u{202f}\u{2009}\u{2007}]";

/// 모양이 정해진 번호: 휴대전화, 지역 번호, 070·080·050x
static FIXED: LazyLock<Regex> = LazyLock::new(|| {
    // 지역 번호와 앞자리
    let code = r"(?:01[016789]|02|0[3-6][1-5]|0(?:70|80|50\d))";
    // 줄표(앞뒤 빈칸 하나까지), 또는 빈칸
    let cut = format!("(?:{BLANK}?{DASH}{BLANK}?|{BLANK})");
    re(&[
        // `02)…`, `(010) …`
        format!(r"\(?{code}\){BLANK}?\d{{3,4}}{cut}\d{{4}}"),
        format!(r"{code}{cut}\d{{3,4}}{cut}\d{{4}}"),
        r"01[016789]\.\d{3,4}\.\d{4}|010\d{8}".to_owned(),
    ]
    .join("|"))
});

/// `+`로 시작하는 국제 표기. 숫자와 구분자의 덩어리를 통째로 봄. 뒤에 다른 번호가 붙어 있으면
/// 나누지 않고 함께 가림
static ABROAD: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"\+[1-9](?:(?:{BLANK}?{DASH}{BLANK}?|{BLANK}|\.)?(?:\(\d{{1,4}}\)|\d))+"
    ))
});

/// diff로 더한 줄 맨 앞의 날짜나 네 칸짜리 IP. 그것만 국제 번호가 아니고 뒤의 숫자는 따로 봄
static DATE_OR_IP: LazyLock<Regex> = LazyLock::new(|| {
    let octet = r"(?:25[0-5]|2[0-4]\d|1?\d?\d)";
    re(&format!(
        r"^\+(?:(?:19|20)\d\d-\d\d-\d\d|{octet}(?:\.{octet}){{3}})(?:{BLANK}|$)"
    ))
});

/// 주민등록번호, 외국인등록번호: 생년월일 여섯 자리와 1~8로 시작하는 일곱 자리. 사이는 붙임표나
/// 빈칸 하나. 뒤를 가린 것(첫 자리만 남기거나 모두 가림)도 생년월일이 남음. 길이가 정해져 있음
static RESIDENT: LazyLock<Regex> = LazyLock::new(|| {
    let hide = "[*＊●○•xX#]";
    re(&format!(
        r"(?P<birth>[0-9]{{6}})(?P<cut>{BLANK}?{DASH}{BLANK}?|{BLANK})?(?:[1-8](?:[0-9]{{6}}|{hide}{{6}})|{hide}{{7}})"
    ))
});

/// 날짜나 IP 뒤에 이어진 날짜. 번호의 숫자로 세지 않음. 예외라서 ASCII 숫자로 적은 것만(D-010)
static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"(?:19|20)[0-9]{2}-[0-9]{2}-[0-9]{2}"));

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
    scan(text, &RESIDENT, |start, end| {
        let stands = resident(text, start, end);
        if stands {
            spans.push((start..end, Some("resident-id")));
        }
        stands
    });
    // 국제 표기가 끝난 자리. 차례로 담겨 있음
    let mut abroad = Vec::new();
    for found in ABROAD.find_iter(text) {
        let start = found.start();
        let data = DATE_OR_IP
            .find(found.as_str())
            .filter(|_| at_line_start(text, start));
        // 날짜나 IP 뒤에 가장 짧은 번호(7자리)만큼의 숫자가 남으면 그 부분을 가림
        let (from, number) = match data {
            Some(data) => {
                let digits = digits_beside_dates(text, start + data.end(), found.end());
                (start + data.end(), digits >= 7)
            }
            None => (
                start,
                international(found.as_str()) && !glued_before(text, start),
            ),
        };
        if number {
            abroad.push(found.end());
            spans.push((from..found.end(), Some("phone")));
        }
    }
    let mut last = None;
    scan(text, &FIXED, |start, end| {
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

/// 날짜가 맞고, 다른 수의 일부가 아님. 검증 번호는 2020년 10월 뒤의 발급분에 맞지 않아 보지 않음
fn resident(text: &str, start: usize, end: usize) -> bool {
    let number = &text[start..end];
    let two = |at: usize| number[at..at + 2].parse::<u8>().unwrap_or_default();
    let last = match two(2) {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    if !(1..=last).contains(&two(4)) {
        return false;
    }
    let before = text[..start].chars().next_back();
    let mut after = text[end..].chars();
    let next = after.next();
    // 붙임표 없이 적은 것은 낱말, 수, 소수의 일부가 아닐 때만
    let plain = number.bytes().all(|b| b.is_ascii_digit());
    if plain {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let decimal = before == Some('.')
            && text[..start - 1].ends_with(|c: char| c.is_ascii_digit())
            || next == Some('.') && after.next().is_some_and(|c| c.is_ascii_digit());
        if before.is_some_and(word) || next.is_some_and(word) || decimal {
            return false;
        }
        // `17`(2023~2024년), `18`(2027년 1~6월)의 밀리초 시각. 번호라고 적혀 있으면 가림
        return !matches!(&number[..2], "17" | "18") || labelled(text, start);
    }
    !before.is_some_and(|c| c.is_ascii_digit()) && !next.is_some_and(|c| c.is_ascii_digit())
}

/// 바로 앞에 주민등록번호나 외국인등록번호라고 적음
fn labelled(text: &str, at: usize) -> bool {
    let mut from = at.saturating_sub(40);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let head = text[from..at].to_ascii_lowercase();
    [
        "주민",
        "외국인등록",
        "외국인 등록",
        "외국인번호",
        "외국인 번호",
        "rrn",
        "resident",
        "jumin",
        "foreigner",
    ]
    .iter()
    .any(|word| head.contains(word))
}

/// 그 구간에서 따로 적힌 날짜를 뺀 숫자의 수. 전각 같은 다른 숫자도 셈.
/// 날짜 앞뒤에 숫자나 붙임표가 붙으면 번호의 일부로 봄
fn digits_beside_dates(text: &str, from: usize, to: usize) -> usize {
    static JOINED: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"^(?:\d|{DASH})")));
    static JOINED_BEFORE: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?:\d|{DASH})$")));
    // 이 덩어리의 숫자 아닌 글자는 구분자뿐
    let count = |part: &str| part.chars().filter(|c| c.is_numeric()).count();
    let (mut digits, mut counted) = (0, from);
    for date in DATE.find_iter(&text[from..to]) {
        let (start, end) = (from + date.start(), from + date.end());
        let mut head = start.saturating_sub(4);
        while !text.is_char_boundary(head) {
            head += 1;
        }
        if !JOINED_BEFORE.is_match(&text[head..start]) && !JOINED.is_match(&text[end..]) {
            digits += count(&text[counted..start]);
            counted = end;
        }
    }
    digits + count(&text[counted..to])
}

/// 국제 번호는 숫자가 9개 이상. 전각 같은 다른 숫자도 셈. 점으로만 끊은 것은 소수와 가리려고 점이 셋 이상
fn international(number: &str) -> bool {
    let digits = number.chars().filter(|c| c.is_numeric()).count();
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
fn scan(text: &str, pattern: &Regex, mut take: impl FnMut(usize, usize) -> bool) {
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
