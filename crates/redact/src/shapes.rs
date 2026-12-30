//! 모르는 비밀값을 모양으로 찾음. 규칙마다 원문을 한 번씩 훑어 구간을 모으고 한 번에 바꿈.

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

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
    /// 자리 표시도 `/`, `./`, `~/`로 시작하는 경로도 아님. 비밀번호는 `.c`로 끝나도 가림
    NotLocal,
    /// 글자와 숫자가 섞였고 경로가 아님. 코드의 타입 이름, 함수 이름을 남기려는 것
    Mixed,
    /// 글자에 숫자나 기호가 섞였고 경로가 아님. 대화에 적은 값
    Spoken,
    /// 뒤의 주소가 문서용 예시가 아님
    Url,
}

struct Rule {
    kind: &'static str,
    /// 이름과 `=`·`:`로 된 대입. 오른쪽이 코드면 값이 아니라고 봄
    assignment: bool,
    /// 이름 붙인 `v`가 있으면 그 부분만, 없으면 전부 가림
    pattern: Regex,
    check: Check,
}

/// 토큰 앞머리의 가장 긴 길이(`github_pat_`)보다 김
const PREFIX: usize = 12;
/// 줄 안의 빈칸. 파이썬 `\s`처럼 \x1c~\x1f도 봄
const SP: &str = r"[ \t\x0b\x0c\x1c-\x1f]";
/// 값의 한 글자. 셸의 `\$` 같은 이스케이프는 값에 넣고 `\"`에서는 멈춤
const C: &str = r#"(?:[^\s'"`\\,;&\x1c-\x1f]|\\[^\s'"`])"#;
/// 대입한 값의 한 글자. `,;&`도 값일 수 있음. `\"`와 글자 앞의 따옴표는 값에 넣고,
/// 빈칸과 닫는 따옴표에서 멈춤. 글자 그대로의 `\n`도 값으로 봄
const P: &str = r#"(?:\\ |\\[^\s]|[\x22'][A-Za-z0-9]|[^\s'"`\\\x1c-\x1f])"#;
/// 대화와 표에 적은 값의 한 글자(따옴표, 백틱, `|`, 한글에서 멈춤)
const T: &str = r"[\x21\x23-\x26\x28-\x5f\x61-\x7b\x7d\x7e]";
/// 비밀이 들었다고 보는 이름
const NAMED: &str = "(?:password|passwd|secret|token|api_?key|(?:access|api|secret|private|encryption|signing|app|master)_?key|_pass|_pw)";
/// 마크다운의 굵게, 백틱과 따옴표
const MARK: &str = r"[*_`\x22'\\]*";
/// 키와 값 사이. JSON 안의 JSON(`\"키\": \"값\"`)도 봄
fn assign() -> String {
    format!(r#"(?:\\*["'])?{SP}*(?:=>|:=|[:=]){SP}*(?:\$?\\*["'`])?"#)
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |kind, pattern: String, check| Rule {
        kind,
        assignment: false,
        pattern: re(&pattern),
        check,
    };
    let assigned = |kind, pattern, check| Rule {
        assignment: true,
        ..rule(kind, pattern, check)
    };
    let assign = assign();
    let secret_names =
        "(?:secret|token|apikey|api[_-]key|access[_-]?key|private[_-]?key|credential|passphrase)";
    // 대화에서 쓰는 이름. `PASS`는 시험 결과라 소문자 `pass`만
    let spoken = r"비밀\s?번호|비번|암호|토큰|비밀\s?키|시크릿|(?:api|secret|access)[ _-]?(?:key|token)|secret[ _-]access[ _-]key(?:[ \t]*\[[^\]\r\n]*\])?|password|passwd|\bpw\b|(?-i:\b[Pp]ass\b)";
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
        rule("api-key", r"(?:^|[^A-Za-z0-9_-]|\\[nrt])(?P<v>sk-[A-Za-z0-9_-]{20,})".into(), Check::Mixed),
        rule("api-key", r"(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}".into(), Check::None),
        rule("api-key", "AIza[0-9A-Za-z_-]{35}".into(), Check::None),
        rule("registry-token", r"(?:npm_|hf_)[A-Za-z0-9]{30,}".into(), Check::None),
        rule("slack-token", "(?:xox[abeposr]|xapp)-[A-Za-z0-9-]{10,}".into(), Check::None),
        rule(
            "slack-webhook",
            r"hooks\.slack\.com/services/(?P<v>[A-Za-z0-9_/]{20,})".into(),
            Check::None,
        ),
        // 앞머리가 공개된 키
        rule(
            "api-key",
            concat!(
                r"(?:GOCSPX-[A-Za-z0-9_-]{20,}|ya29\.[A-Za-z0-9_-]{20,}",
                r"|SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}|(?:gsk_|xai-|pplx-|ntn_|lin_api_)[A-Za-z0-9]{32,}",
                r"|r8_[A-Za-z0-9]{30,}|vcp_[A-Za-z0-9]{24,}|sbp_[a-f0-9]{32,}|dop_v1_[a-f0-9]{32,}",
                r"|whsec_[A-Za-z0-9+/=]{24,}|AGE-SECRET-KEY-1[0-9A-Z]{40,})"
            )
            .into(),
            Check::None,
        ),
        rule(
            "registry-token",
            r"(?:pypi-[A-Za-z0-9_-]{32,}|dckr_pat_[A-Za-z0-9_-]{20,})".into(),
            Check::None,
        ),
        rule(
            "secret",
            r"AccountKey=(?P<v>[A-Za-z0-9+/=]{20,})".into(),
            Check::None,
        ),
        rule(
            "discord-webhook",
            r"discord(?:app)?\.com/api/webhooks/\d+/(?P<v>[A-Za-z0-9_-]{20,})".into(),
            Check::None,
        ),
        rule(
            "telegram-token",
            r"(?:/bot\d{8,10}:(?P<v>[A-Za-z0-9_-]{30,})|\d{8,10}:AA[A-Za-z0-9_-]{30,})".into(),
            Check::None,
        ),
        rule("aws-access-key", "(?:AKIA|ASIA)[0-9A-Z]{16}".into(), Check::None),
        rule(
            "jwt",
            r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{4,}(?:\.[A-Za-z0-9_-]+)?".into(),
            Check::None,
        ),
        rule(
            "auth-header",
            format!(
                r"(?i)(?:authorization|x-api-key|x-auth-token|x-goog-api-key|private-token){assign}\[?(?:(?:bearer|basic|token|digest|apikey|bot){SP}+)?(?P<v>{C}{{6,}})"
            ),
            Check::Value,
        ),
        rule(
            "auth-header",
            format!(r"(?i)(?:\b|\\[nrt])(?:bearer|basic){SP}+(?P<v>[A-Za-z0-9._~+/=-]{{12,}})"),
            Check::Spoken,
        ),
        // 머리글. 따옴표로 묶은 조각(`a="x"`)은 지나가고 짝 없는 따옴표에서 멈춤
        rule(
            "cookie",
            format!(
                r#"(?i)\b(?:set-)?cookie{SP}*:{SP}*(?P<v>(?:[^\s'"=;,\\]+;{SP}*)*[^\s'"=;,\\]+=(?:"[^"\r\n\\]*"|[^'"\r\n\\])+)"#
            ),
            Check::Value,
        ),
        // JSON과 코드 안: `"Cookie": "a=b"`
        rule(
            "cookie",
            format!(
                r#"(?i)cookie\\*["']?{SP}*[:=,]{SP}*\\*["'`](?P<v>(?:[^\s'"`=;,\\]+;{SP}*)*[^\s'"`=;,\\]+=[^'"`\r\n\\]+)"#
            ),
            Check::Value,
        ),
        rule(
            "cookie",
            format!(
                r#"(?:^|\s)(?:-b|--cookie)(?:={SP}*|{SP}*)["']?(?P<v>(?:[^\s'"=;]+;{SP}*)*[^\s'"=;]+=[^\s'";]{{4,}}(?:;{SP}*[^\s'";=]+=[^\s'";]*)*)"#
            ),
            Check::Value,
        ),
        // 비밀번호는 글자와 숫자를 따지지 않음
        assigned(
            "password",
            format!(r"(?i)(?:password|passwd|pwd){assign}(?P<v>{P}{{8,}})"),
            Check::NotLocal,
        ),
        // 따옴표 안의 값은 빈칸이 있어도 닫는 따옴표까지
        rule(
            "password",
            format!(
                r#"(?i)(?:password|passwd|passphrase|secret|token|api[_-]?key)(?:[_-]?key)?{SP}*(?:\\*["'])?{SP}*(?:=>|:=|[:=]){SP}*"(?P<v>(?:\\.|[^"\\\r\n]){{8,}})""#
            ),
            Check::NotPath,
        ),
        // JSON 안의 JSON
        rule(
            "password",
            format!(
                r#"(?i)(?:password|passwd|passphrase|secret|token|api[_-]?key)(?:[_-]?key)?{SP}*(?:\\*["'])?{SP}*(?:=>|:=|[:=]){SP}*\\+"(?P<v>[^"\\\r\n]{{8,}})\\*""#
            ),
            Check::NotPath,
        ),
        rule(
            "password",
            format!(
                r"(?i)(?:password|passwd|passphrase|secret|token|api[_-]?key)(?:[_-]?key)?{SP}*(?:\\*[\x22'])?{SP}*[:=]{SP}*'(?P<v>(?:\\.|[^'\\\r\n]){{8,}})'"
            ),
            Check::NotPath,
        ),
        // 환경 변수. `PWD`는 지금 폴더라 앞에 `_`가 있을 때만
        assigned(
            "secret",
            format!(
                r"[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|_PWD|APIKEY|API_KEY|ACCESS_KEY|PRIVATE_KEY|CREDENTIAL)[A-Z0-9_]*{assign}(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        assigned(
            "secret",
            format!(r"(?i){secret_names}(?:[_-]?(?:key|value))?{assign}(?P<v>{P}{{8,}})"),
            Check::Mixed,
        ),
        rule(
            "secret",
            format!(
                r"(?i)--(?:password|passwd|token|secret|api-key|client-secret|access-token)(?:={SP}*|{SP}+)(?:\\*[\x22'])?(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        // 뒤에 붙는 이름만. `CACHE_KEY` 같은 것은 남김
        assigned(
            "secret",
            format!(
                r"[A-Z0-9_]*(?:_PASS|_PW|_AUTH|(?:ENCRYPTION|SIGNING|APP|MASTER)_KEY){assign}(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        // `-u`, `-su`, `-uadmin:…`, `--user=…`
        rule(
            "password",
            format!(
                r#"(?:^|\s|\\[nrt])(?:-[A-Za-z]{{0,4}}u|--user)(?:={SP}*|{SP}*)["']?[^\s:'"=]+:(?P<v>{P}{{6,}})"#
            ),
            Check::Value,
        ),
        rule(
            "password",
            format!(r#"(?:^|\s)(?:-u|--user)(?:={SP}*|{SP}*)["']?(?P<v>[^\s:'"=]{{12,}}):["']?(?:\s|$)"#),
            Check::Mixed,
        ),
        // 대화와 마크다운: `비밀번호는 …`, `**password**: …`
        assigned(
            "secret",
            format!(
                r"(?i)(?:{spoken}){MARK}(?:{SP}*(?:[:=]|：)|(?:는|은|이|가)(?:{SP}*[:=])?{SP}|{SP}+is{SP}){SP}*{MARK}\(?(?P<v>{T}{{6,}})"
            ),
            Check::Spoken,
        ),
        // 표의 칸
        assigned(
            "secret",
            format!(r"(?i)\|{SP}*{MARK}(?:{spoken}){MARK}{SP}*\|{SP}*{MARK}(?P<v>{T}{{6,}})"),
            Check::Spoken,
        ),
        // 한 줄이나 이어진 두 줄의 이름과 값
        rule(
            "secret",
            format!(
                r#"(?i)\\*"name\\*"\s*:\s*\\*"[\w.-]*{NAMED}[\w.-]*\\*"\s*,\s*\\*"value\\*"\s*:\s*\\*"(?P<v>[^"\r\n\\]{{4,}})"#
            ),
            Check::Value,
        ),
        rule(
            "secret",
            format!(
                r#"(?i)\bname:{SP}*["']?[\w.-]*{NAMED}[\w.-]*["']?{SP}*\r?\n{SP}*value:{SP}*["']?(?P<v>[^\s'"]{{4,}})"#
            ),
            Check::Value,
        ),
        rule(
            "secret",
            r#"\\*"auth\\*"\s*:\s*\\*"(?P<v>[A-Za-z0-9+/=]{8,})"#.into(),
            Check::None,
        ),
        rule(
            "private-key",
            format!(
                r#"(?:client-key-data|tls\.key)\\*["']?{SP}*:{SP}*\\*["']?(?P<v>[A-Za-z0-9+/=]{{16,}})"#
            ),
            Check::None,
        ),
        // 코드에 적은 기본값과 인자
        rule(
            "secret",
            format!(
                r#"(?i)(?:getenv|environ\.get)\(\s*["'][\w.-]*{NAMED}[\w.-]*["']\s*,\s*["'](?P<v>[^"'\r\n]{{4,}})["']"#
            ),
            Check::Value,
        ),
        rule(
            "secret",
            format!(
                r#"(?i)process\.env\.\w*{NAMED}\w*\s*(?:\|\||\?\?)\s*["'`](?P<v>[^"'`\r\n]{{4,}})["'`]"#
            ),
            Check::Value,
        ),
        rule(
            "secret",
            format!(
                r#"(?i){NAMED}\w*{SP}*[:=]{SP}*[A-Za-z_][\w.]*\({SP}*["'](?P<v>[^"'\r\n]{{8,}})["']"#
            ),
            Check::Mixed,
        ),
        // 도구마다 정해진 자리
        rule(
            "secret",
            r"(?i)aws_?secret_?access_?key[\x22']?[ \t]*[:=][ \t]*[\x22']?(?P<v>[A-Za-z0-9/+]{40})".into(),
            Check::None,
        ),
        rule(
            "secret",
            r"(?i)[?&](?:key|sig|signature|x-amz-signature|x-goog-signature)=(?P<v>[A-Za-z0-9%+/=_-]{12,})".into(),
            Check::None,
        ),
        rule(
            "password",
            concat!(
                r"(?:\bmysql\w*\b[^\r\n]{0,200}?\s-p|\bsshpass\s+-p\s*|\bredis-cli\b[^\r\n]{0,200}?\s-a\s+",
                r"|\bdocker\s+login\b[^\r\n]{0,200}?\s(?:-p|--password)(?:=|\s+)|\brequirepass\s+",
                r"|\blogin\s+\S{1,100}\s+password\s+|--from-literal=[\w.-]{1,100}=)",
                r"[\x22']?(?P<v>[^\s\x22'-][^\s\x22']{3,})"
            )
            .into(),
            Check::Value,
        ),
        rule(
            "auth-header",
            r#"(?i)\bdigest\b[^\r\n]{0,300}?response="(?P<v>[^"\r\n\\]{8,})""#.into(),
            Check::Value,
        ),
        rule(
            "password",
            r"(?i)(?:\bpassword|\bidentified\s+by)\s+'(?P<v>[^'\r\n]{4,})'".into(),
            Check::Value,
        ),
        rule(
            "password",
            r"(?:\bENV|\bset\s+-[A-Za-z]+)[ \t]+[A-Z0-9_]*(?:PASSWORD|SECRET|TOKEN|API_KEY)[A-Z0-9_]*[ \t]+(?P<v>[^\s\x22'=]{6,})".into(),
            Check::Value,
        ),
        rule(
            "url-password",
            r"(?:jdbc:oracle:[a-z]+:\w+/|\b\w+:)(?P<v>[^\s:@/\x22']{4,})@(?://|tcp\()".into(),
            Check::Value,
        ),
        rule(
            "url-password",
            r#"(?i)[a-z][a-z0-9+.-]*://[^\s/:@]*:(?P<v>[^\s/'"`]{3,})@"#.into(),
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

/// 자격 증명 뒤에 와도 넘기는 문서용 예시 도메인. 로컬 주소는 터널로 운영 값이 적힐 수 있어 가림
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example)(?:[^a-z0-9.-]|$)")
});

// 아래 셋은 값 전체가 그 꼴일 때만 넘김. 일부만 맞으면 가림

/// 자리 표시. 안에 숫자가 섞인 글은 비밀일 수 있어 넣지 않음
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:\$(?:env:)?(?:[A-Za-z_]+|[A-Z_][A-Z0-9_]*)(?:/[\w./-]*)?|\$\{[A-Za-z_][\w.]*\}(?:/[\w./-]*)?",
        r"|\$(?:\{\{?)?|\$\{\{[A-Za-z_ .]*\}\}|\$\([A-Za-z_ ./-]*\)?",
        r"|<[A-Za-z_ .:-]*>?|\{\{?[A-Za-z_ .]*\}?\}?|\[[A-Za-z_ .:가-힣-]*\]?|\*+",
        // `::`와 `==`는 코드의 경로와 비교
        r"|:[A-Za-z_]+(?:::\w+)*|=+[A-Za-z_.]*|(?i:bearer|basic|token|digest|apikey))$",
    ))
});

/// 따옴표 없이 적은 오른쪽의 코드. 호출의 인자는 비었거나 숫자 없는 짧은 이름, 세 자리까지의 수만.
/// 빈칸에서 잘려 닫는 괄호가 없는 것도 봄
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:process\.env(?:\.\w+|\[(?:\\*[\x22']?\w*(?:\\*[\x22'])?)?\]?)?(?:\|\||\?\?)?",
        r"|os\.(?:environ|getenv)(?:\.get)?(?:[\[(](?:\\*[\x22']?[A-Za-z_]\w*(?:\\*[\x22'])?)?[\])]?)?",
        r"|[A-Za-z_]+(?:\.[A-Za-z_]+)+(?:\((?:(?:[A-Za-z_]{1,24}=)?(?:\\*[\x22'])?(?:[A-Za-z_.]{1,24}|\d{1,3})(?:\\*[\x22'])?)?\)(?:\.[A-Za-z_]+)*)*",
        // 마지막 호출은 닫혔거나 인자까지만 적힌 것
        r"\((?:(?:[A-Za-z_]{1,24}=)?(?:\\*[\x22'])?(?:[A-Za-z_.]{1,24}|\d{1,3})(?:\\*[\x22'])?)?(?:\)(?:\.[A-Za-z_]+)*)?)$",
    ))
});

static FILE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:(?:\.{0,2}|~)/[\w./@~+%${}-]*",
        r"|[\w./@~+-]*\.(?:rs|go|py|js|jsx|ts|tsx|java|kt|rb|php|swift|c|h|cpp|sh|sql|md|txt|json|yaml|yml|toml|lock|env|pem|key)",
        r"|[\w./-]*(?:::\w*)+[\w:<>]*)(?::(?:\d+|ro|rw))*$",
    ))
});

/// 글자 그대로의 `\n`, `\r`, `\t`
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| re(r"\\+[nrt]"));

/// 넘길지 보는 부분. 글자 그대로의 줄바꿈이 있으면 그 앞까지고, 뒤는 나눈 글에서 다시 훑음
fn judged(value: &str) -> &str {
    ESCAPE
        .find(value)
        .map_or(value, |found| &value[..found.start()])
}

/// 끝의 문장 부호를 뗀 것까지 `form` 전체에 맞는지 봄. 긴 값은 넘기지 않음
fn whole(form: &Regex, value: &str) -> bool {
    const LONGEST: usize = 256;
    const TRAILING: &[char] = &[
        '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '`', '\\',
    ];
    if value.len() > LONGEST {
        return false;
    }
    let mut rest = value;
    loop {
        if form.is_match(rest) {
            return true;
        }
        let Some(shorter) = rest.strip_suffix(TRAILING) else {
            return false;
        };
        rest = shorter;
    }
}

static COUNTED: LazyLock<Regex> = LazyLock::new(|| re("(?i)tokens|expir"));

fn accepts(check: Check, value: &str, after: &str) -> bool {
    let value = judged(value);
    let placeholder = whole(&PLACEHOLDER, value);
    let path = || whole(&FILE_PATH, value);
    match check {
        Check::None => true,
        Check::Value => !placeholder,
        Check::NotPath => !placeholder && !path(),
        Check::NotLocal => !placeholder && !(value.starts_with(['/', '.', '~']) && path()),
        Check::Mixed => {
            !placeholder
                && !path()
                && value.bytes().any(|b| b.is_ascii_digit())
                && value.bytes().any(|b| b.is_ascii_alphabetic())
        }
        Check::Spoken => {
            !placeholder
                && !path()
                && value.bytes().any(|b| b.is_ascii_alphabetic())
                && value
                    .bytes()
                    .any(|b| b.is_ascii_digit() || b"!@#$%^&*+=?~".contains(&b))
        }
        // 호스트가 여럿이면 모두 예시일 때만 넘김
        Check::Url => {
            let hosts = after.split(['/', '?', '#', ' ', '\t', '\r', '\n', '"', '\'', '`']);
            let hosts = hosts.into_iter().next().unwrap_or_default();
            !placeholder && !hosts.split(',').all(|host| EXAMPLE_HOST.is_match(host))
        }
    }
}

/// 가릴 자리와 종류. 아는 값은 종류가 없음
pub(crate) type Span = (Range<usize>, Option<&'static str>);

pub(crate) fn find(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    scan(text, &mut spans);
    // 글자 그대로의 줄바꿈을 같은 길이의 줄바꿈으로 바꾼 글. 위치가 같아 구간을 그대로 씀
    if ESCAPE.is_match(text) {
        let split = ESCAPE.replace_all(text, |found: &Captures<'_>| "\n".repeat(found[0].len()));
        scan(&split, &mut spans);
    }
    spans
}

fn scan(text: &str, spans: &mut Vec<Span>) {
    for rule in RULES.iter() {
        let mut from = 0;
        while let Some(found) = rule.pattern.captures_at(text, from) {
            let Some(all) = found.get(0) else { break };
            let value = found.name("v").unwrap_or(all);
            let quoted = text[..value.start()].ends_with(['"', '\'', '`']);
            let code = rule.assignment && !quoted && whole(&CODE, judged(value.as_str()));
            // `MAX_TOKENS=200000000` 같은 수는 비밀이 아님
            let number = rule.kind == "secret"
                && judged(value.as_str())
                    .trim_end_matches([',', ';', '.', ')'])
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                && COUNTED.is_match(&text[all.start()..value.start()]);
            if !code && !number && accepts(rule.check, value.as_str(), &text[all.end()..]) {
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
}

static MARKER: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*\*|\[가림:[a-z-]+\]"));

/// 다시 찾은 구간이 이미 가린 자리를 반만 자르지 않게 맞춤. 가린 자리 안의 것은 버림
pub(crate) fn around_markers(text: &str, spans: Vec<Span>) -> Vec<Span> {
    let markers: Vec<Range<usize>> = MARKER.find_iter(text).map(|m| m.range()).collect();
    let touching = |at: usize| {
        let i = markers.partition_point(|m| m.end <= at);
        markers.get(i).filter(|m| m.start <= at)
    };
    spans
        .into_iter()
        .filter_map(|(mut range, kind)| {
            let first = touching(range.start);
            // 가린 자리에서 시작해 따옴표로 이어지면 가린 값 뒤에 붙은 다른 글임
            let glued =
                |m: &Range<usize>| m.start == range.start && text[m.end..].starts_with(['"', '\'']);
            if first.is_some_and(|m| range.end <= m.end || glued(m)) {
                return None;
            }
            if let Some(m) = first {
                range.start = m.start;
            }
            if let Some(m) = touching(range.end - 1) {
                range.end = m.end;
            }
            Some((range, kind))
        })
        .collect()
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
