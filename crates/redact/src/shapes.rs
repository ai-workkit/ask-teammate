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
    /// 글자에 숫자나 기호가 섞였고 경로가 아님
    Spoken,
    /// 대화에 적은 값. `Spoken`이면서 빈 괄호 호출, 커밋 해시, 오류 번호가 아님
    Talk,
    /// 조사 없이 빈칸만 두고 적은 값. `Talk`이면서 글자와 숫자가 섞임
    Bare,
    /// base64를 풀어도 해롭지 않은 낱말이 아님
    BasicAuth,
    /// 뒤의 주소가 문서용 예시가 아님
    Url,
    /// 설정 파일과 호출에 적은 값. 빈칸과 나중에 채우는 자리가 아니면 글자만이어도 가림
    Literal,
    /// `define`, `env` 기본값, `set…`에 넣은 값. `Literal`이면서 한글 문구도 가림
    Given,
    /// 그 밖의 호출에 넣은 값. 글자와 숫자나 기호가 섞였거나 길 때만
    LiteralMixed,
}

struct Rule {
    kind: &'static str,
    /// 이름과 `=`·`:`로 된 대입. 오른쪽이 코드면 값이 아니라고 봄
    assignment: bool,
    /// 이름 붙인 `v`가 있으면 그 부분만, 없으면 전부 가림
    pattern: Regex,
    check: Check,
    /// 같은 명령 줄에 `curl`이 있어야 함. 다른 도구의 `-b`, `-avu`를 남기려는 것
    curl: bool,
}

/// 토큰 앞머리의 가장 긴 길이(`github_pat_`)보다 김
const PREFIX: usize = 12;
/// 줄 안의 빈칸. 파이썬 `\s`처럼 \x1c~\x1f도 봄. 문서에서 옮긴 빈칸(U+00A0, U+3000, U+202F,
/// U+2009, U+2007)도
const SP: &str = r"[ \t\x0b\x0c\x1c-\x1f\u{a0}\u{3000}\u{202f}\u{2009}\u{2007}]";
/// 값의 한 글자. 셸의 `\$` 같은 이스케이프는 값에 넣고 `\"`에서는 멈춤
const C: &str = r#"(?:[^\s'"`\\,;&\x1c-\x1f]|\\[^\s'"`])"#;
/// 대입한 값의 한 글자. `,;&`도 값일 수 있음. `\"`와 글자 앞의 따옴표는 값에 넣고,
/// 빈칸과 닫는 따옴표에서 멈춤. 글자 그대로의 `\n`도 값으로 봄
const P: &str = r#"(?:\\ |\\[^\s]|[\x22'][A-Za-z0-9]|[^\s'"`\\\x1c-\x1f])"#;
/// 대화와 표에 적은 값의 한 글자(따옴표, 백틱, `|`, 한글에서 멈춤)
const T: &str = r"[\x21\x23-\x26\x28-\x5f\x61-\x7b\x7d\x7e]";
/// 비밀이 들었다고 보는 이름
const NAMED: &str = "(?:password|passwd|secret|token|api_?key|(?:access|api|secret|private|encryption|signing|app|master)_?key|_pass|_pw)";
/// 설정 파일의 요소, 속성, 호출에서 비밀값을 담는 이름의 끝. `password-policy` 같은 것은 아님
const HOLDS: &str = concat!(
    "(?:password|passwd|passphrase|pwd|secret|token|credentials?|api[_.-]?key",
    "|(?:access|secret|private|encryption|signing|app|master|auth)[_.-]?key",
    "|(?:auth|logged_in|nonce)[_-](?:key|salt)|[_.-](?:pass|pw)|(?-i:[a-z](?:Pass|Pw)))",
);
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
        curl: false,
    };
    let in_curl = |kind, pattern: String, check| Rule {
        curl: true,
        ..rule(kind, pattern, check)
    };
    let assigned = |kind, pattern, check| Rule {
        assignment: true,
        ..rule(kind, pattern, check)
    };
    let assign = assign();
    let secret_names =
        "(?:secret|token|apikey|api[_-]key|access[_-]?key|private[_-]?key|credential|passphrase)";
    // 대화에서 쓰는 이름. `PASS`는 시험 결과라 소문자 `pass`만
    let spoken = r"비밀\s?번호|비번|패스워드|암호|(?:API|액세스|시크릿|인증)\s?키|토큰|비밀\s?키|시크릿|(?:api|secret|access)[ _-]?(?:key|token)|secret[ _-]access[ _-]key(?:[ \t\u{a0}\u{3000}\u{202f}\u{2009}\u{2007}]*\[[^\]\r\n]*\])?|password|passwd|(?-u:\b)pw(?-u:\b)|(?-i:(?-u:\b)[Pp]ass(?-u:\b))|client[ _-]secret";
    // 설정 파일과 호출. 값 자리가 정해진 곳이라 글자만인 값도 가림(`literal`).
    // 화면 문구나 다른 뜻으로도 흔한 자리는 글자와 숫자가 섞인 값만(`mixed`)
    // 요소의 본문. 다음 줄, CDATA도 봄
    let body = r"\s*(?:<!\[CDATA\[\s*)?(?P<v>[^<\s][^<\r\n]*?)\s*(?:\]\]>)?\s*</";
    // 닫는 태그도 비밀 이름이어야 함. `Promise<Token> … </b>` 같은 코드를 남김
    let closed = format!(r"[\w.:-]*?{HOLDS}\s*>");
    // 이름을 담은 속성. `android:name`처럼 접두어가 붙어도 됨
    let named = format!(r#"(?-u:\b)(?:[\w-]+:)?(?:name|key)\s*=\s*\\*["'][\w.:-]*?{HOLDS}\\*["']"#);
    let mut literal = vec![
        // `<password>…</password>`
        format!(r"(?i)<[\w.:-]*?{HOLDS}(?:\s[^<>]*)?>{body}{closed}"),
        // `<property name="password">…`, `<setting name="ApiKey"><value>…`
        format!(
            r"(?i)<(?:property|prop|entry|setting|item|arg)\s[^<>]*?{named}[^<>]*>(?:\s*<value>)?{body}"
        ),
        // `<key>API_KEY</key><string>…`, `<param-name>`·`<param-value>`, `<name>`·`<value>`
        format!(
            r"(?i)<(?:key|name|param-name|env-entry-name)>\s*[\w.:/-]*?{HOLDS}\s*</[\w-]+>\s*(?:<env-entry-type>[^<]*</env-entry-type>\s*)?<(?:string|value|param-value|env-entry-value)>{body}"
        ),
    ];
    let mut mixed = vec![format!(r"(?i)<string\s[^<>]*?{named}[^<>]*>{body}")];
    // 기본값이나 값을 넣는 호출
    let takes = r"(?:define|env(?:\.str)?|getenv\w*|envor|getproperty|getordefault|environ\.get|config|fetch|set(?:property|env|default|environmentvariable|header)?)";
    // 값을 넣는 것이 분명한 이름
    let adds = r"(?:put|append|add|addheader|setrequestheader|header|queryparam|param|field)";
    let mut given = Vec::new();
    for q in ['"', '\''] {
        let value = format!(r"\\*{q}(?P<v>[^{q}\r\n]*?[^{q}\\\r\n])\\*{q}");
        let key = format!(r#"\\*["'][\w.-]*?{HOLDS}\\*["']"#);
        let others = r#"(?:[\w:-]+\s*=\s*\\*["'][^"'<>\r\n]*["']\s+)*?"#;
        // 속성 짝(순서 무관)
        literal.push(format!(
            r"(?i){named}\s+{others}(?:[\w-]+:)?value\s*=\s*{value}"
        ));
        literal.push(format!(
            r"(?i)(?-u:\b)value\s*=\s*{value}\s+{others}{named}"
        ));
        // `define('DB_PASSWORD', '…')`, `config('SECRET_KEY', default='…')`
        given.push(format!(
            r"(?i)(?-u:\b){takes}\(\s*{key}\s*,\s*(?:default\s*=\s*)?{value}"
        ));
        literal.push(format!(r"(?i)(?-u:\b){adds}\(\s*{key}\s*,\s*{value}"));
        // `env('X') ?: '…'`, `$_ENV['X'] ?? '…'`, `os.environ['X'] = '…'`, `ENV.fetch("X") {{ "…" }}`
        given.push(format!(
            r"(?i)(?:(?:env|getenv|environ\.get|config|fetch)\(\s*{key}\s*\)|(?:env|environ)\[\s*{key}\s*\])\s*(?:\?:|\?\?|\|\||or(?-u:\b)|=|\{{)\s*{value}"
        ));
        given.push(format!(r"(?i)(?-u:\b)set\w*?{HOLDS}\(\s*{value}"));
        // 그 밖의 두 인자 호출
        mixed.push(format!(r"(?i)\w\(\s*{key}\s*,\s*{value}"));
    }
    // `토큰값`, `비밀번호(운영)`
    let suffix = r"(?:값)?(?:\([^()\r\n]{0,16}\))?";
    let mut rules = vec![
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
            format!(r"(?i)(?:(?-u:\b)|\\[nrt])(?:bearer|basic){SP}+(?P<v>[A-Za-z0-9._~+/=-]{{12,}})"),
            Check::Spoken,
        ),
        // 머리글. 따옴표로 묶은 조각(`a="x"`)은 지나가고 짝 없는 따옴표에서 멈춤
        rule(
            "cookie",
            format!(
                r#"(?i)(?-u:\b)(?:set-)?cookie{SP}*:{SP}*(?P<v>(?:[^\s'"=;,\\]+;{SP}*)*[^\s'"=;,\\]+=(?:"[^"\r\n\\]*"|[^'"\r\n\\])+)"#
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
        // 따옴표로 연 것은 닫는 따옴표까지
        in_curl(
            "cookie",
            format!(
                r#"(?:^|\s)(?:-b|--cookie)(?:={SP}*|{SP}*)\\*'(?P<v>[^'\r\n=]*=[^'\r\n]*)"#
            ),
            Check::Value,
        ),
        in_curl(
            "cookie",
            format!(
                r#"(?:^|\s)(?:-b|--cookie)(?:={SP}*|{SP}*)[\\^]*"(?P<v>(?:\\.|[^"\\\r\n=])*=(?:\\.|[^"\\\r\n])*)"#
            ),
            Check::Value,
        ),
        in_curl(
            "cookie",
            format!(
                r#"(?:^|\s)(?:-b|--cookie)(?:={SP}*|{SP}*)(?P<v>(?:[^\s'"=;]+;{SP}*)*[^\s'"=;]+=[^\s'";]{{4,}}(?:;{SP}*[^\s'";=]+=[^\s'";]*)*)"#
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
                r"[A-Z0-9_]*(?:_PASS|_PW|_AUTH|(?:ENCRYPTION|SIGNING|APP|MASTER|JWT|AUTH|SERVICE|ROLE)_KEY){assign}(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        // 소문자와 카멜 꼴: `db_pass`, `dbPass`, `encryptionKey`
        assigned(
            "secret",
            format!(
                r"(?:[A-Za-z0-9]_(?i:pass|pw)|[a-z](?:Pass|Pw)|(?i:(?:encryption|signing|app|master|jwt|auth|service|role)[_-]?key))(?i:[_-]?value)?{assign}(?P<v>{P}{{8,}})"
            ),
            Check::Mixed,
        ),
        // 서명에 쓰는 비밀은 글자만 적은 것도 가림
        assigned(
            "secret",
            format!(
                r"(?i)(?:jwt[._-]secret|signing)(?:[._-]?(?:key|secret))*{assign}(?P<v>{P}{{8,}})"
            ),
            Check::NotPath,
        ),
        // `-u`, `-uadmin:…`. `date -u '+%H:%M'`처럼 `+%`로 시작하는 형식 글은 이름이 아님
        rule(
            "password",
            format!(
                r#"(?:^|\s|\\[nrt])-u(?:={SP}*|{SP}*)[\\^]*["']?(?:[^\s:'"=+]|\+[^\s:'"=%])[^\s:'"=]*:(?P<v>{P}{{6,}})"#
            ),
            Check::Value,
        ),
        rule(
            "password",
            format!(
                r#"(?:^|\s|\\[nrt])--user(?:={SP}*|{SP}*)[\\^]*["']?[^\s:'"=]+:(?P<v>{P}{{6,}})"#
            ),
            Check::Value,
        ),
        // `curl`이 있으면 묶어 적은 `-su`까지, 이름은 무엇이든
        in_curl(
            "password",
            format!(
                r#"(?:^|\s|\\[nrt])-[A-Za-z]{{0,4}}u(?:={SP}*|{SP}*)[\\^]*["']?[^\s:'"=]+:(?P<v>{P}{{6,}})"#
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
                r"(?i)(?:{spoken}){suffix}{MARK}(?:{SP}*(?:[:=]|：)|(?:는요|은요|는|은|이|가|를|을)(?:{SP}*[:=])?{SP}|{SP}+is{SP}){SP}*{MARK}\(?(?P<v>{T}{{6,}})"
            ),
            Check::Talk,
        ),
        // 조사 없이 적은 것: `admin 비번 …`
        assigned(
            "secret",
            format!(
                r"(?i)(?:비밀\s?번호|비번|패스워드|암호|토큰|(?:API|액세스|시크릿|인증|비밀)\s?키|시크릿){suffix}{MARK}(?:를|을)?{SP}+{MARK}(?P<v>{T}{{8,}})"
            ),
            Check::Bare,
        ),
        // 영어로 흔히 적는 꼴: `password is: …`, `password -> …`, `use password …`
        assigned(
            "secret",
            format!(
                r"(?i)(?-u:\b)(?:password|passwd){MARK}(?:{SP}+is{SP}*:|{SP}*->|{SP}){SP}*{MARK}(?P<v>{T}{{8,}})"
            ),
            Check::Bare,
        ),
        // 표의 칸
        assigned(
            "secret",
            format!(r"(?i)\|{SP}*{MARK}(?:{spoken}){suffix}{MARK}{SP}*\|{SP}*{MARK}(?P<v>{T}{{6,}})"),
            Check::Talk,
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
                r#"(?i)(?-u:\b)name:{SP}*["']?[\w.-]*{NAMED}[\w.-]*["']?{SP}*\r?\n{SP}*value:{SP}*["']?(?P<v>[^\s'"]{{4,}})"#
            ),
            Check::Value,
        ),
        rule(
            "secret",
            r#"\\*"auth\\*"\s*:\s*\\*"(?P<v>[A-Za-z0-9+/=]{8,})"#.into(),
            Check::BasicAuth,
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
        rule(
            "secret",
            format!(
                r#"(?i)(?:getenv\(|environ(?:\.get\(|\[))\s*["'][\w.-]*{NAMED}[\w.-]*["']\s*[\])]\s*(?-u:\b)or\s+["'](?P<v>[^"'\r\n]{{4,}})["']"#
            ),
            Check::Value,
        ),
        // 도구마다 정해진 자리
        // `aws configure`의 물음과 답
        rule(
            "secret",
            format!(
                r"(?i)aws{SP}+secret{SP}+access{SP}+key{SP}*\[[^\]\r\n]*\]:{SP}*(?P<v>[A-Za-z0-9/+]{{40}})"
            ),
            Check::None,
        ),
        rule(
            "secret",
            format!(r"(?i)aws_?secret_?access_?key[\x22']?{SP}*[:=]{SP}*[\x22']?(?P<v>[A-Za-z0-9/+]{{40}})"),
            Check::None,
        ),
        // 위 두 자리의 값이 40자보다 길면 붙은 글자까지 끝까지. 위 규칙을 늘리면 긴 값이 삼킨
        // 다음 이름을 놓칠 수 있어 따로 둠
        rule(
            "secret",
            format!(
                r"(?i)aws(?:{SP}+secret{SP}+access{SP}+key{SP}*\[[^\]\r\n]*\]:|_?secret_?access_?key[\x22']?{SP}*[:=]){SP}*[\x22']?(?P<v>[A-Za-z0-9/+]{{41,}}{C}*)"
            ),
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
                r"(?:(?-u:\b)mysql\w*(?-u:\b)[^\r\n]{0,200}?\s-p|(?-u:\b)sshpass\s+-p\s*|(?-u:\b)redis-cli(?-u:\b)[^\r\n]{0,200}?\s-a\s+",
                r"|(?-u:\b)docker\s+login(?-u:\b)[^\r\n]{0,200}?\s(?:-p|--password)(?:=|\s+)|(?-u:\b)requirepass\s+",
                r"|(?-u:\b)login\s+\S{1,100}\s+password\s+|--from-literal=[\w.-]{1,100}=)",
                r"[\x22']?(?P<v>[^\s\x22'-][^\s\x22']{3,})"
            )
            .into(),
            Check::Value,
        ),
        rule(
            "auth-header",
            r#"(?i)(?-u:\b)digest(?-u:\b)[^\r\n]{0,300}?response="(?P<v>[^"\r\n\\]{8,})""#.into(),
            Check::Value,
        ),
        rule(
            "password",
            r"(?i)(?:(?-u:\b)password|(?-u:\b)identified\s+by)\s+'(?P<v>[^'\r\n]{4,})'".into(),
            Check::Value,
        ),
        rule(
            "password",
            format!(r"(?:(?-u:\b)ENV|(?-u:\b)set\s+-[A-Za-z]+){SP}+[A-Z0-9_]*(?:PASSWORD|SECRET|TOKEN|API_KEY)[A-Z0-9_]*{SP}+(?P<v>[^\s\x22'=]{{6,}})"),
            Check::Value,
        ),
        rule(
            "url-password",
            r"(?:jdbc:oracle:[a-z]+:\w+/|(?-u:\b)\w+:)(?P<v>[^\s:@/\x22']{4,})@(?://|tcp\()".into(),
            Check::Value,
        ),
        rule(
            "url-password",
            r#"(?i)[a-z][a-z0-9+.-]*://[^\s/:]*:(?P<v>[^\s/'"`]{3,})@"#.into(),
            Check::Url,
        ),
        // 사용자 자리에 토큰만 적은 주소
        rule(
            "url-password",
            r"(?i)https?://(?P<v>[a-z0-9_-]{20,})@".into(),
            Check::None,
        ),
    ];
    let literal = literal.into_iter().map(|p| (p, Check::Literal));
    let given = given.into_iter().map(|p| (p, Check::Given));
    let mixed = mixed.into_iter().map(|p| (p, Check::LiteralMixed));
    rules.extend(
        literal
            .chain(given)
            .chain(mixed)
            .map(|(pattern, check)| rule("secret", pattern, check)),
    );
    rules
});

/// 자격 증명 뒤에 와도 넘기는 문서용 예시 도메인. 로컬 주소는 터널로 운영 값이 적힐 수 있어 가림
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example)(?:[^a-z0-9.-]|$)")
});

// 아래 꼴은 값 전체가 맞을 때만 넘김. 넘기는 까닭은 `docs/10-가림.md`의 표

/// 자리 표시. 여는 괄호가 있으면 닫는 괄호도 있어야 함
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:\$(?:env:)?(?:[A-Z_][A-Z0-9_]*|[a-z_]+)(?:/[\w./-]*)?|\$\{[A-Za-z_][\w.]*\}(?:/[\w./-]*)?",
        // 빈칸에서 잘린 `${{ … }}`, `$(cat …)`
        r"|\$(?:\{\{?)?|\$\((?:cat|echo|pass|op|gh|aws|az|gcloud|vault|openssl|kubectl|security)?",
        r"|\$\{\{[A-Za-z_ .]*\}\}",
        r"|<[A-Za-z_ .:-]*>|\{[A-Za-z_ .]*\}|\{\{[A-Za-z_ .]*\}\}|\[[A-Za-z_ .:가-힣-]*\]|\*+",
        // `::`와 `==`는 코드의 경로와 비교
        r"|:[A-Za-z_]+(?:::[A-Za-z_]+)*|=+[A-Za-z_.]*|(?i:bearer|basic|token|digest|apikey))$",
    ))
});

/// 접속 주소의 비밀번호 자리. 맨 `$…`는 비밀번호일 수 있어 넣지 않음
static URL_PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\$\{[A-Za-z_][\w.]*\}|<[A-Za-z_ .:-]*>|\{\{[A-Za-z_ .]*\}\}|\*+)$"));

/// 설정 파일과 호출의 값 자리에서 값이 아닌 것
static FILLED_LATER: LazyLock<Regex> = LazyLock::new(|| {
    // 변수 이름 꼴: 대문자 상수이거나 글자로만 된 낱말
    let name = r"(?:[A-Z_][A-Z0-9_]*|[A-Za-z]+(?:[._-][A-Za-z]+)*)";
    // 안에 값을 적지 않은 식: 이름, 점, 이름을 넣은 대괄호, 빈 괄호 호출
    let path = r#"\s*\.?[A-Za-z_]\w*(?:\.[A-Za-z_]\w*|\[\s*\\*["']?[A-Za-z_][\w.]*\\*["']?\s*\]|\(\))*\s*"#;
    re(&[
        r"^(?:(?i:true|false|null|none)|\*+".to_owned(),
        // `${X}`, `${env:X}`, `${X:-}`, `$NAME`(대문자만)
        r"\$\{(?:env:)?[A-Za-z_][\w.]*(?::-)?\}|\$[A-Z_][A-Z0-9_]*".to_owned(),
        // `%X%`, `%env(X)%`, `@x@`, `__X__`
        format!(r"%(?:env\([\w.:]+\)|{name})%|@{name}@|__{name}__"),
        // `#{…}`, `{{ … }}`, `{x}`
        format!(r"#\{{{path}\}}#?|\{{\{{{path}\}}\}}|\{{[A-Za-z_.]+\}})?$"),
    ]
    .join("|"))
});

/// 화면 문구: 한글, 빈칸, 기본 문장부호로만 된 값
static PROSE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^[\s.,?!…·()\[\]]*[가-힣][가-힣\s.,?!…·()\[\]]*$"));

/// 따옴표 없이 적은 오른쪽의 코드. 닫힌 것만 넘기고, 호출의 인자는 비었거나 숫자 없는 짧은 이름과
/// 세 자리까지의 수만
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:process\.env(?:\.[A-Za-z_]\w*|\[\\*[\x22']?[A-Za-z_]\w*\\*[\x22']?\])?(?:\|\||\?\?)?",
        r"|os\.environ(?:\[\\*[\x22'][A-Za-z_]\w*\\*[\x22']\]",
        r"|(?:\.get)?\(\\*[\x22'][A-Za-z_]\w*\\*[\x22']\))?",
        r"|os\.getenv\(\\*[\x22'][A-Za-z_]\w*\\*[\x22']\)",
        r"|[A-Za-z_]+(?:\.[A-Za-z_]+)+(?:\((?:(?:[A-Za-z_.]{1,24}|\d{1,3})",
        r"(?:, ?(?:[A-Za-z_.]{1,24}|\d{1,3})){0,3})?\)(?:\.[A-Za-z_]+)*)+)$",
    ))
});

/// 빈칸이나 따옴표에서 잘린 코드의 나머지. 같은 줄에서 첫 닫는 괄호까지
static CLOSING: LazyLock<Regex> = LazyLock::new(|| re(r"^[^()\[\]\r\n]{0,48}[)\]]"));

static FILE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:(?:\.{0,2}|~)/[\w./@~+%${}-]*",
        r"|[\w./@~+-]*\.(?:rs|go|py|js|jsx|ts|tsx|java|kt|rb|php|swift|c|h|cpp|sh|sql|md|txt|json|yaml|yml|toml|lock|env|pem|key)",
        r"|[\w./-]*(?:::\w*)+[\w:<>]*)(?::(?:\d+|ro|rw))*$",
    ))
});

/// 글자 그대로의 `\n`, `\r`, `\t`
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| re(r"\\+[nrt]"));

/// 넘길지 보는 부분. 글자 그대로의 줄바꿈이 있으면 그 앞까지고, 뒤는 나눈 글에서 다시 훑음.
/// 앞부분이 비었으면 값 전체
fn judged(value: &str) -> &str {
    ESCAPE
        .find(value)
        .filter(|found| found.start() > 0)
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

/// 값 전체가 이것이면 비밀이 아님: 알고리즘 이름, 타입 선언
static KNOWN: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?i:(?:argon2(?:id|i|d)?|bcrypt(?:[_-]?\d{1,2})?|scrypt|pbkdf2(?:[_-]?sha-?\d{3})?",
        r"|(?:hmac-?)?sha-?(?:1|256|384|512)|sha3-(?:256|512)|md5|ed25519|chacha20(?:-poly1305)?",
        r"|aes[_-]?(?:128|192|256)(?:[_-]?(?:gcm|cbc))?|(?:hs|rs|es|ps)(?:256|384|512)",
        r"|jwt\((?:hs|rs|es|ps)(?:256|384|512)\))(?:-(?:signed|based|encrypted|hashed))?",
        r"|(?:n?var)?char\(\d{1,5}\)|(?:var)?binary\(\d{1,5}\)|string\(\d{1,5}\)|(?:min|max)_?length=\d{1,4}",
        r"|secretstr(?:ing)?|option<(?:string|str)>|mapped\[(?:str|optional\[str\])\]",
        r"|(?:bcrypt|scrypt|argon2(?:id|i|d)?|bcryptpasswordencoder)\((?:(?:cost|rounds|n|r|p|m|t)=)?\d{1,6}\)",
        r"|base(?:32|58|64)(?:url)?(?:-encoded)?|uuid(?:v[1-8])?|oauth-?[12](?:\.0)?",
        r"|jwt[/-](?:hs|rs|es|ps)(?:256|384|512)|(?:rsa|ecdsa|dsa)[-_]?\d{3,4}|hmac_sha(?:1|256|384|512)",
        r"|tls(?:v?1(?:\.[0-3])?)?|(?:ttl|exp|expires_?in|max_?age|min|max|cost|rounds)=\d{1,9}(?:ms|s|m|h|d)?",
        r"|\d{1,6}(?:ms|s|m|h|d|bit|byte)s?(?:/\d{1,6}(?:ms|s|m|h|d))?)$",
    ))
});

/// 대화에서 빈 괄호로 적은 호출과 오류 번호
static MENTION: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:[A-Za-z_][\w.]*\(\)|ERR(?:OR)?_\d{3,5})$"));

/// 커밋 해시와 그 뒤에 오는 말
static HASH: LazyLock<Regex> = LazyLock::new(|| re("^[0-9a-f]{7,40}$"));
static COMMIT: LazyLock<Regex> = LazyLock::new(|| re(r"^[`'\x22]?[ \t]*(?:커밋|commit(?-u:\b))"));

/// base64를 풀면 `:`도 숫자도 없는 읽히는 글인지. 그렇지 않으면 자격 증명으로 보고 가림
fn decodes_to_plain_word(value: &str) -> bool {
    let (mut bits, mut held) = (0u32, 0);
    let bytes = value.bytes().filter_map(|b| {
        let six = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(six)) & 0xffff;
        held += 6;
        if held < 8 {
            return None;
        }
        held -= 8;
        u8::try_from((bits >> held) & 0xff).ok()
    });
    let plain = |c: char| !c.is_control() && !c.is_ascii_digit() && c != ':';
    String::from_utf8(bytes.collect()).is_ok_and(|text| !text.is_empty() && text.chars().all(plain))
}

/// `curl`, `cURL`, `curl.exe`
static CURL: LazyLock<Regex> = LazyLock::new(|| re("(?i)curl"));

/// `::`로 이어진 snake_case 이름
static RUST_PATH: LazyLock<Regex> =
    LazyLock::new(|| re(r"^:[a-z_][a-z0-9_]*(?:::[a-z_][a-z0-9_]*)*$"));

static COUNTED: LazyLock<Regex> = LazyLock::new(|| re("(?i)tokens|expir"));

/// 찾은 값을 가릴지. 비밀값다운지는 잡은 값 전체로 보고, 넘길지는 [`skipped`] 한 곳에서 정함
fn is_secret(rule: &Rule, text: &str, all: Range<usize>, value: Range<usize>) -> bool {
    matches!(rule.check, Check::None)
        || (looks_secret(rule.check, &text[value.clone()]) && !skipped(rule, text, all, value))
}

fn looks_secret(check: Check, value: &str) -> bool {
    let digit = value.bytes().any(|b| b.is_ascii_digit());
    let alpha = value.bytes().any(|b| b.is_ascii_alphabetic());
    let symbol = value.bytes().any(|b| b"!@#$%^&*+=?~".contains(&b));
    match check {
        Check::Mixed | Check::Bare => digit && alpha,
        // `.`, `_`, `-`는 이름에도 쓰여 기호로 치지 않음
        Check::LiteralMixed => {
            let symbol = |b: u8| b.is_ascii_punctuation() && !b"._-".contains(&b);
            // 빈칸이 든 것은 화면 문구
            let word = !value.contains(char::is_whitespace);
            (digit && alpha) || (word && (value.bytes().any(symbol) || value.len() >= 20))
        }
        Check::Spoken | Check::Talk => alpha && (digit || symbol),
        Check::BasicAuth => !decodes_to_plain_word(value),
        Check::None
        | Check::Value
        | Check::NotPath
        | Check::NotLocal
        | Check::Url
        | Check::Literal
        | Check::Given => true,
    }
}

/// 넘기는 예외 전부. 값의 일부만 맞으면 넘기지 않음
fn skipped(rule: &Rule, text: &str, all: Range<usize>, value: Range<usize>) -> bool {
    let check = rule.check;
    if matches!(check, Check::Literal | Check::Given | Check::LiteralMixed) {
        // 값 전체로 봄. 나중에 채우는 자리, 참·거짓, 한글로 적은 화면 문구만 넘김
        let value = text[value].trim();
        let prose = !matches!(check, Check::Given) && PROSE.is_match(value);
        return prose || FILLED_LATER.is_match(value);
    }
    let quoted = text[..value.start].ends_with(['"', '\'', '`']);
    // 글자 그대로의 줄바꿈이 있으면 그 앞부분으로 봄
    let head = judged(&text[value.clone()]);
    if matches!(check, Check::BasicAuth) {
        return false;
    }
    let placeholder = if matches!(check, Check::Url) {
        &URL_PLACEHOLDER
    } else {
        &PLACEHOLDER
    };
    if whole(&KNOWN, head) || whole(placeholder, head) {
        return true;
    }
    // `token::refresh_token2`처럼 정말 `::`로 이어진 것. 머리글, `-u`, 비밀번호에는 쓰지 않음
    if rule.kind == "secret" && text[..value.start].ends_with(':') && whole(&RUST_PATH, head) {
        return true;
    }
    let path = match check {
        Check::NotPath | Check::Mixed | Check::Spoken | Check::Talk | Check::Bare => true,
        Check::NotLocal => head.starts_with(['/', '.', '~']),
        Check::None
        | Check::Value
        | Check::Url
        | Check::BasicAuth
        | Check::Literal
        | Check::Given
        | Check::LiteralMixed => false,
    };
    // `/`로 시작해도 `+`가 있으면 base64로 적은 비밀값
    let base64 = head.starts_with('/') && head.contains('+');
    if path && !base64 && whole(&FILE_PATH, head) {
        return true;
    }
    if rule.assignment && !quoted && is_code(head, &text[value.start + head.len()..]) {
        return true;
    }
    // `MAX_TOKENS=200000000` 같은 수
    let digits = head.trim_end_matches([',', ';', '.', ')']);
    if rule.kind == "secret"
        && digits.bytes().all(|b| b.is_ascii_digit())
        && COUNTED.is_match(&text[all.start..value.start])
    {
        return true;
    }
    if matches!(check, Check::Talk | Check::Bare) {
        let commit = whole(&HASH, head) && COMMIT.is_match(&text[value.end..]);
        return commit || whole(&MENTION, head);
    }
    // 호스트가 여럿이면 모두 예시일 때만
    matches!(check, Check::Url) && {
        let hosts = text[all.end..].split(['/', '?', '#', ' ', '\t', '\r', '\n', '"', '\'', '`']);
        let hosts = hosts.into_iter().next().unwrap_or_default();
        hosts.split(',').all(|host| EXAMPLE_HOST.is_match(host))
    }
}

/// 값이 코드이거나, 잘린 값에 같은 줄의 닫는 괄호까지를 이으면 코드인지
fn is_code(head: &str, after: &str) -> bool {
    if whole(&CODE, head) {
        return true;
    }
    head.contains(['(', '[']) && {
        let mut end = after.len().min(64);
        while !after.is_char_boundary(end) {
            end -= 1;
        }
        CLOSING.find(&after[..end]).is_some_and(|tail| {
            let joined = format!("{head}{}", tail.as_str());
            joined.len() <= 256 && CODE.is_match(&joined)
        })
    }
}

/// 가릴 자리와 종류. 아는 값은 종류가 없음
pub(crate) type Span = (Range<usize>, Option<&'static str>);

pub(crate) fn find(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    scan(text, &mut spans);
    // 글자 그대로의 줄바꿈을 진짜 빈칸 글자로 바꾼 글. 길이가 같아 구간을 그대로 씀
    if ESCAPE.is_match(text) {
        let split = ESCAPE.replace_all(text, |found: &Captures<'_>| unescaped(&found[0]));
        scan(&split, &mut spans);
        // 개인 정보는 나눈 글에서만 찾음. 원래 글에서는 `\n`의 `n`이 주소에 붙음
        crate::pii::find(&split, &mut spans);
    } else {
        crate::pii::find(text, &mut spans);
    }
    spans
}

/// `at`이 든 명령 줄(줄 잇기 포함)에서 그 앞에 `curl`이 있는지 보는 표
struct Commands {
    ends: Vec<usize>,
    curls: Vec<usize>,
}

impl Commands {
    fn new(text: &str) -> Commands {
        let ends = text.match_indices('\n').map(|(at, _)| at).filter(|&at| {
            // 셸의 `\`, cmd의 `^`, PowerShell의 백틱
            !text[..at]
                .trim_end_matches('\r')
                .ends_with(['\\', '^', '`'])
        });
        Commands {
            ends: ends.collect(),
            curls: CURL.find_iter(text).map(|found| found.start()).collect(),
        }
    }

    fn has_curl(&self, at: usize) -> bool {
        let line = self.ends.partition_point(|&end| end < at);
        let start = line.checked_sub(1).map_or(0, |i| self.ends[i] + 1);
        let first = self.curls.partition_point(|&curl| curl < start);
        self.curls.get(first).is_some_and(|&curl| curl < at)
    }
}

/// 글자 그대로의 `\n`은 줄바꿈 하나로 끝나게, `\r`, `\t`은 줄을 바꾸지 않는 빈칸으로 바꿈.
/// 앞에 역슬래시가 더 있으면(`\\\n`) 줄 잇기라 줄을 바꾸지 않음
fn unescaped(escape: &str) -> String {
    let len = escape.len();
    if escape.ends_with('t') {
        " ".repeat(len)
    } else if escape.ends_with('r') || len > 2 {
        "\r".repeat(len)
    } else {
        format!("{}\n", "\r".repeat(len - 1))
    }
}

fn scan(text: &str, spans: &mut Vec<Span>) {
    let commands = Commands::new(text);
    for rule in RULES.iter() {
        let mut from = 0;
        while let Some(found) = rule.pattern.captures_at(text, from) {
            let Some(all) = found.get(0) else { break };
            let value = found.name("v").unwrap_or(all);
            let other = rule.curl && !commands.has_curl(value.start());
            if !other && is_secret(rule, text, all.range(), value.range()) {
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

/// 겹치는 구간은 합치고 앞선 것의 종류를 남김. 바꿀 자리와 넣을 글을 앞에서부터 돌려줌
pub(crate) fn edits(mut spans: Vec<Span>) -> Vec<(Range<usize>, String)> {
    spans.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for (range, kind) in spans {
        match merged.last_mut() {
            Some((last, _)) if range.start < last.end => last.end = last.end.max(range.end),
            _ => merged.push((range, kind)),
        }
    }
    merged
        .into_iter()
        .map(|(range, kind)| match kind {
            Some(kind) => (range, format!("[가림:{kind}]")),
            None => (range, crate::REDACTED.to_owned()),
        })
        .collect()
}
