//! 모르는 비밀값을 모양으로 찾음. 규칙마다 원문을 한 번씩 훑어 구간을 모으고 한 번에 바꿈.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

pub(crate) fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("정규식 {pattern}: {e}"))
}

/// 값이 비밀로 보이는지 더 확인하는 방법
#[derive(Clone, Copy)]
enum Check {
    /// 모양만으로 충분함
    None,
    /// 자리 표시(`$VAR`, `<token>`)가 아님
    Value,
    /// 자리 표시도 파일 경로도 아님
    NotPath,
    /// 글자와 숫자가 섞였고 경로가 아님. 코드의 타입 이름, 함수 이름을 남기려는 것
    Mixed,
    /// 뒤의 주소가 문서용 예시가 아님
    Url,
}

struct Rule {
    kind: &'static str,
    /// 이름 붙인 `v`가 있으면 그 부분만, 없으면 전부 가림
    pattern: Regex,
    check: Check,
}

/// 토큰 앞머리의 가장 긴 길이(`github_pat_`)보다 김
const PREFIX: usize = 12;
/// 줄 안의 빈칸. 파이썬 `\s`처럼 \x1c~\x1f도 봄
const SP: &str = r"[ \t\x0b\x0c\x1c-\x1f]";
/// 값의 한 글자. 셸의 `\$` 같은 이스케이프는 값에 넣고 JSON의 `\"`, `\n`에서는 멈춤
const C: &str = r#"(?:[^\s'"`\\,;&\x1c-\x1f]|\\[^\s'"`nrt\\])"#;
/// 비밀번호 값의 한 글자. `,;&` 같은 것도 값일 수 있어 빈칸과 따옴표에서만 멈춤
const P: &str = r#"(?:\\ |[^\s'"`\x1c-\x1f])"#;
/// 키와 값 사이. JSON 안의 JSON(`\"키\": \"값\"`)도 봄
fn assign() -> String {
    format!(r#"(?:\\*["'])?{SP}*(?:=>|:=|[:=]){SP}*(?:\\*["'`])?"#)
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |kind, pattern: String, check| Rule {
        kind,
        pattern: re(&pattern),
        check,
    };
    let assign = assign();
    let secret_names =
        "(?:secret|token|apikey|api[_-]key|access[_-]?key|private[_-]?key|credential|passphrase)";
    vec![
        rule(
            "private-key",
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)".into(),
            Check::None,
        ),
        rule("github-token", "gh[pousr]_[A-Za-z0-9]{36,}".into(), Check::None),
        rule("github-token", "github_pat_[A-Za-z0-9_]{22,}".into(), Check::None),
        rule("gitlab-token", "glpat-[A-Za-z0-9_-]{20,}".into(), Check::None),
        rule("api-key", "sk-(?:ant|proj|svcacct)-[A-Za-z0-9_-]{20,}".into(), Check::None),
        rule("api-key", r"(?:^|[^A-Za-z0-9_-])(?P<v>sk-[A-Za-z0-9_-]{20,})".into(), Check::None),
        rule("api-key", r"(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}".into(), Check::None),
        rule("api-key", "AIza[0-9A-Za-z_-]{35}".into(), Check::None),
        rule("registry-token", r"(?:npm_|hf_)[A-Za-z0-9]{30,}".into(), Check::None),
        rule("slack-token", "(?:xox[abposr]|xapp)-[A-Za-z0-9-]{10,}".into(), Check::None),
        rule(
            "slack-webhook",
            r"hooks\.slack\.com/services/(?P<v>[A-Za-z0-9_/]{20,})".into(),
            Check::None,
        ),
        rule("aws-access-key", "(?:AKIA|ASIA)[0-9A-Z]{16}".into(), Check::None),
        rule(
            "jwt",
            r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}".into(),
            Check::None,
        ),
        rule(
            "auth-header",
            format!(
                r"(?i)(?:authorization|x-api-key|x-auth-token|x-goog-api-key|private-token){assign}(?:(?:bearer|basic|token|digest|apikey|bot){SP}+)?(?P<v>{C}{{6,}})"
            ),
            Check::Value,
        ),
        rule(
            "auth-header",
            format!(r"(?i)\bbearer{SP}+(?P<v>[A-Za-z0-9._~+/=-]{{16,}})"),
            Check::Mixed,
        ),
        rule(
            "cookie",
            format!(r#"(?i)\b(?:set-)?cookie{SP}*:{SP}*(?P<v>[^\r\n'"\\=]+=[^\r\n'"\\]+)"#),
            Check::Value,
        ),
        // 비밀번호는 모양을 따지지 않음
        rule(
            "password",
            format!(r"(?i)(?:password|passwd|pwd){assign}(?P<v>[^\s'`$<{{\[*:=/~.\x22\\\x1c-\x1f]{P}{{7,}})"),
            Check::None,
        ),
        // 따옴표 안의 값은 빈칸이 있어도 닫는 따옴표까지
        rule(
            "password",
            format!(
                r#"(?i)(?:password|passwd|passphrase|secret|token|api[_-]?key){SP}*(?:\\*["'])?{SP}*(?:=>|:=|[:=]){SP}*\\*"(?P<v>[^"\\\r\n$<{{][^"\\\r\n]{{7,}})\\*""#
            ),
            Check::NotPath,
        ),
        rule(
            "password",
            format!(
                r"(?i)(?:password|passwd|passphrase|secret){SP}*[:=]{SP}*'(?P<v>[^'\\\r\n$<{{][^'\r\n]{{7,}})'"
            ),
            Check::NotPath,
        ),
        // 환경 변수. `PWD`는 지금 폴더라 앞에 `_`가 있을 때만
        rule(
            "secret",
            format!(
                r"[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|_PWD|APIKEY|API_KEY|ACCESS_KEY|PRIVATE_KEY|CREDENTIAL)[A-Z0-9_]*{assign}(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        rule(
            "secret",
            format!(r"(?i){secret_names}(?:[_-]?(?:key|value))?{assign}(?P<v>{C}{{8,}})"),
            Check::Mixed,
        ),
        rule(
            "secret",
            format!(
                r"(?i)--(?:password|passwd|token|secret|api-key|client-secret|access-token)(?:={SP}*|{SP}+)(?:\\*[\x22'])?(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        rule(
            "password",
            format!(r"(?:^|\s)(?:-u|--user){SP}+[\x22']?[^\s:'\x22]+:(?P<v>{P}{{6,}})"),
            Check::Value,
        ),
        rule(
            "url-password",
            r#"(?i)[a-z][a-z0-9+.-]*://[^\s/:@'"`]*:(?P<v>[^\s/'"`$<{*\[][^\s/'"`]{2,})@"#.into(),
            Check::Url,
        ),
        // 사용자 자리에 토큰만 적은 주소
        rule(
            "url-password",
            r"(?i)https?://(?P<v>[a-z0-9_-]{20,})@".into(),
            Check::None,
        ),
    ]
});

/// 자격 증명 뒤에 와도 넘기는 문서용 예시 도메인과 로컬 주소
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example|localhost|127\.0\.0\.1)(?:[^a-z0-9.-]|$)",
    )
});

static FILE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:\.{0,2}/|~/)|::|\.(?:rs|go|py|js|jsx|ts|tsx|java|kt|rb|php|swift|c|h|cpp|sh|sql|md|txt|json|yaml|yml|toml|lock|env|pem|key)(?::\d+)*[.)\]]?$",
    )
});

fn accepts(check: Check, value: &str, after: &str) -> bool {
    // `::`와 `==`는 코드의 경로와 비교
    let placeholder = value.starts_with(['$', '<', '{', '*', '[', ':', '='])
        || ["bearer", "basic", "token", "digest", "apikey"]
            .iter()
            .any(|word| value.eq_ignore_ascii_case(word));
    match check {
        Check::None => true,
        Check::Value => !placeholder,
        Check::NotPath => !placeholder && !FILE_PATH.is_match(value),
        Check::Mixed => {
            !placeholder
                && !FILE_PATH.is_match(value)
                && value.bytes().any(|b| b.is_ascii_digit())
                && value.bytes().any(|b| b.is_ascii_alphabetic())
        }
        Check::Url => !EXAMPLE_HOST.is_match(after),
    }
}

/// 가릴 자리와 종류. 아는 값은 종류가 없음
pub(crate) type Span = (Range<usize>, Option<&'static str>);

pub(crate) fn find(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    for rule in RULES.iter() {
        let mut from = 0;
        while let Some(found) = rule.pattern.captures_at(text, from) {
            let Some(all) = found.get(0) else { break };
            let value = found.name("v").unwrap_or(all);
            if accepts(rule.check, value.as_str(), &text[all.end()..]) {
                spans.push((value.range(), Some(rule.kind)));
            }
            // 붙어 있는 다음 토큰의 앞머리를 이번 값이 삼켰을 수 있어 조금 앞에서 다시 찾음
            from = all.end().saturating_sub(PREFIX).max(all.start() + 1);
            while !text.is_char_boundary(from) {
                from += 1;
            }
            if from >= text.len() {
                break;
            }
        }
    }
    spans
}

/// 겹치는 구간은 합치고 앞선 것의 종류를 남김
pub(crate) fn replace(text: &str, mut spans: Vec<Span>) -> String {
    spans.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for (range, kind) in spans {
        match merged.last_mut() {
            Some((last, _)) if range.start < last.end => last.end = last.end.max(range.end),
            _ => merged.push((range, kind)),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, kind) in merged {
        out.push_str(&text[at..range.start]);
        match kind {
            Some(kind) => {
                out.push_str("[가림:");
                out.push_str(kind);
                out.push(']');
            }
            None => out.push_str(crate::REDACTED),
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}
