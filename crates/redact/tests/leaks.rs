//! 새는 것 0건을 지키는 표와, 남아야 하는 글의 표.
//! 검사기에 걸리지 않게 값은 `{V}` 같은 자리에 넣어 만듦.

use askt_redact::Redactor;

/// 자리를 지어낸 값으로 채움. 둘째 값은 남으면 안 되는 조각
fn fill(template: &str) -> (String, Vec<String>) {
    let mixed = ["Zx9", "qLm2", "Vt7b", "R4kW"].concat();
    let long = "aB3dE5gH7jK9mN1pQ3sT5vW7xY9z".repeat(3);
    let letters = "qwertyuiopas".to_owned();
    let hex = "9f86d081884c7d65".repeat(4);
    let aws = ["wJalrXUtnFEMI/K7MDENG", "/bPxRfiCYzz8Qv1LmNp"].concat();
    let slots = [
        ("{V}", mixed.clone(), mixed[..8].to_owned()),
        ("{A}", long.clone(), long[4..20].to_owned()),
        ("{L}", letters.clone(), letters),
        ("{H}", hex.clone(), hex[..16].to_owned()),
        (
            "{W}",
            aws.clone(),
            aws[aws.len() - 12..aws.len() - 1].to_owned(),
        ),
    ];
    let mut text = template.replace("{PEM}", &["-----BEGIN ", "PRIVATE KEY-----"].concat());
    let mut parts = Vec::new();
    for (slot, value, part) in slots {
        if text.contains(slot) {
            text = text.replace(slot, &value);
            parts.push(part);
        }
    }
    (text, parts)
}

/// 줄 수를 지키는 가림의 결과. 줄바꿈을 빼면 `text`와 같고 줄 수는 원문과 같은지도 봄
fn mask(r: &Redactor, text: &str) -> String {
    let kept = r.text_keeping_lines(text);
    assert_eq!(
        kept.replace('\n', ""),
        r.text(text).replace('\n', ""),
        "{text}"
    );
    assert_eq!(
        kept.matches('\n').count(),
        text.matches('\n').count(),
        "{text}"
    );
    kept
}

const LEAKS: &[&str] = &[
    // 대화와 마크다운
    "비밀번호: {V}",
    "비밀번호는 {V} 이야",
    "password는 {V}야",
    "비번 = {V}",
    "토큰: {V}",
    "id: admin / pw: {V}",
    "pass: {V}",
    "\"pass\": \"{V}\"",
    "password is {V}",
    "**password**: `{V}`",
    "`password`: `{V}`",
    "- API Key: `{V}`",
    "API key: {V}",
    "Secret key: {V}",
    "access token: {V}",
    "| password | {V} |",
    "| 비밀번호 | `{V}` |",
    "AWS Secret Access Key [None]: {W}",
    // 환경 변수
    "DB_PASS={V}",
    "DB_PW={V}",
    "MYSQL_PWD={V}",
    "REDIS_AUTH={V}",
    "ENCRYPTION_KEY={V}",
    "SIGNING_KEY={V}",
    "MASTER_KEY={V}",
    "APP_KEY=base64:{A}=",
    "DB_PASSWORD=*{V}",
    "DB_PASSWORD={V}.c",
    "DB_PASSWORD=\"my secret {V} pass\"",
    "MY_SERVICE_TOKEN={L}",
    "SECRET_FOR_DEPLOY={L}",
    "export DB_PASSWORD=$'{V}'",
    "export DB_PASSWORD=ab\\&{V}\\!x",
    "DB_PASSWORD={L}\\ {V}",
    "aws_secret_access_key = /{W}",
    "AWS_SECRET_ACCESS_KEY=/{W}",
    "ENV DB_PASSWORD {V}",
    "set -x DB_PASSWORD {V}",
    "$env:GH_TOKEN = \"{V}\"",
    // 따옴표
    "connect(host=\"h\", password=\"{V}\")",
    "const token = '{L}{L}'",
    "const JWT_SECRET = '{L}'",
    "clientSecret: \"{L}\"",
    "clientSecret: '{L}'",
    "secret_key = \"{L}\"",
    "\"password\": \"ab\\\"{V}\"",
    "\"password\": \"ab\\\\{V}\"",
    "\"secret\": \"a1b2c3d4\\\"{V}\"",
    "{\\\"password\\\":\\\"{V}\\\"}",
    "password: \"@{V}\"",
    // 구분자 뒤
    "secret=ab12cd34,{V}",
    "token=a1b2c3d4;{V}",
    "API_KEY=a1b2&{V}",
    "password=ab'{V}",
    "password=ab,{V};x&y",
    "Authorization: a1b2\\{V}",
    // curl과 쿠키
    "curl -u admin:{V} https://x",
    "curl -uadmin:{V} https://x",
    "curl -su admin:{V} https://x",
    "curl --user=admin:{V} https://x",
    "curl -u {V}: https://x",
    "\"\\ncurl\\t-u admin:{V}\"",
    "curl -b 'session={V}' https://x",
    "curl --cookie \"session={V}\" https://x",
    "Cookie: JSESSIONID={H}; theme=dark",
    "Cookie: a=\"x\"; sid={V}",
    "{\"Cookie\":\"sid={V}\"}",
    "{\"cookie\": \"a=1; sid={V}\"}",
    "'Cookie': 'sid={V}'",
    "document.cookie = \"sid={V}\"",
    // 설정 JSON과 base64
    "{\"name\":\"DB_PASSWORD\",\"value\":\"{V}\"}",
    "{\n \"name\": \"API_KEY\",\n \"value\": \"{V}\"\n}",
    "    - name: DB_PASSWORD\n      value: {V}",
    "    client-key-data: {A}==",
    "  tls.key: {A}",
    // 앞머리가 정해진 키
    "ghp_{A}",
    "github_pat_{A}",
    "sk-ant-api03-{A}",
    "키는sk-{A}임",
    "{\"stdout\":\"a\\nsk-{A}\\nb\"}",
    "GOCSPX-{A}",
    "ya29.{A}",
    "SG.{A}.{A}",
    "pypi-{A}",
    "dckr_pat_{A}",
    "dop_v1_{H}",
    "whsec_{A}",
    "gsk_{A}",
    "xai-{A}",
    "pplx-{A}",
    "r8_{A}",
    "ntn_{A}",
    "lin_api_{A}",
    "sbp_{H}",
    "vcp_{A}",
    "AccountName=x;AccountKey={A}==;EndpointSuffix=core",
    "https://discord.com/api/webhooks/123456789012345678/{A}",
    "https://api.telegram.org/bot123456789:{A}/getMe",
    "123456789:AA{A}",
    "AGE-SECRET-KEY-1QQPZRY9X8GF2TVDW0S3JN54KHCE6MUA7LQPZRY9X8{V}",
    "jwt eyJhbGciOiJIUzI1NiJ9.eyJ{A}",
    "{PEM}\\n{A}",
    // 머리글과 주소
    "Authorization: Bearer {V}",
    "Authorization:[Basic {V}==]",
    "헤더가 Basic {V}== 였어",
    "\"\\nBearer {V}\"",
    "Authorization: Digest username=\"a\", response=\"{H}\"",
    "https://b.example/k?X-Amz-Signature={H}",
    "https://x.blob.core.windows.net/c?sv=2024&sig={A}%3D",
    "https://maps.internal/api?key={V}",
    "https://{A}@github.com/o/r",
    "https://{L}{L}@github.com/o/r",
    "SENTRY_DSN=https://{H}@o1.ingest.sentry.io/2",
    "postgres://app:{V}@localhost:5432/app",
    "postgres://a'p:{V}@db/app",
    "postgres://\"app\":{V}@db/app",
    "postgres://app:{V}@127.0.0.1:5432/app",
    "redis://:{V}@0.0.0.0:6379",
    "mongodb://u:{V}@localhost,db.prod:27017/x",
    "postgres://app:$x{V}@db/app",
    "jdbc:oracle:thin:scott/{V}@//h:1521/x",
    "root:{V}@tcp(127.0.0.1:3306)/app",
    "machine github.com login me password {V}",
    // 도구마다의 자리와 코드 안
    "mysql -uroot -p{V} app",
    "sshpass -p '{V}' ssh h",
    "redis-cli -a {V} ping",
    "docker login -u me -p {V} reg.io",
    "requirepass {V}",
    "kubectl create secret generic x --from-literal=key={V}",
    "CREATE USER a WITH PASSWORD '{V}';",
    "ALTER USER 'a'@'%' IDENTIFIED BY '{V}';",
    "os.getenv(\"DB_PASSWORD\", \"{V}\")",
    "const k = process.env.API_KEY || '{V}'",
    "password = decrypt.value(\"{V}\")",
    "password=\"process.env.{V}\"",
    // 코드처럼 생긴 비밀
    "eyJhbGciOiJIUzI1NiJ9.eyJ{A}(x)",
    "ya29.{A}(",
    "DB_PASSWORD=Zx9q.Lm2V({V}",
    "DB_PASSWORD=Zx9q.Lm2V({V})",
    "password=ab.cd({V}",
    "postgres://app:Zx9q.Lm2V[{V}@db/app",
    "Authorization: abc.def({V})",
    // 글자 그대로의 역슬래시 뒤
    "app --password Zx\\n{V}",
    "curl -u admin:Zx\\t{V} https://x",
    "CLIENT_SECRET=Zx\\r{V}",
    "password=Zx9qLm2V\\n{V}",
    "Authorization: Bearer Zx9qLm2V\\n{V}",
    // 넘기는 꼴 뒤에 붙은 비밀
    "API_KEY=${X}\\nCLIENT_SECRET={V}",
    "API_KEY={V}\\nmain.rs",
    "API_KEY={V}\\nfoo::bar",
    "password=ab.cd({V})",
    "DB_PASSWORD=ab.cd({V})",
    "password=ab.cd(x),{V}",
    "X-Api-Key:$API_KEY\\nAuthorization:{V}",
    // 넘기는 판단은 앞부분, 비밀값다운지는 값 전체
    "client_secret=Zx\\r{V}",
    "token:\\n{V}",
    "SECRET_TOKENS=\\n{V}",
    "api_key=abcdefgh\\t{V}",
    // 주소의 맨 `$`
    "postgres://app:${L}@db/app",
    "postgres://app:$ABC123{V}@db/app",
    // 닫히지 않은 호출과 괄호
    "DB_PASSWORD=ab.cd({L}",
    "password=ab.cd({L}",
    "password=os.getenv(\"{V}",
    "password={L}.env(x",
    "password=<{L}",
    "password=[{L}",
    "password=$({L}",
    "API_KEY=$x{V}",
    // curl의 따옴표 쿠키
    "curl x -b 'theme=1; sid={V}'",
    "curl x -b 'theme=dark; consent; sid={V}'",
    "curl x -b 'theme=\"dark\"; sid={V}'",
    "curl x -b 'a=b c; sid={V}'",
    "curl x -b \"a=1; consent; sid={V}\"",
    "curl 'https://x' \\\n  -H 'accept: */*' \\\n  -b 'theme=1; sid={V}' \\\n  -H 'x: y'",
    "curl \\\n -H \"Authorization: {V}\" x",
    // 한국어
    "패스워드: {V}",
    "패스워드는 {V}",
    "API 키: {V}",
    "api키는 {V}",
    "액세스 키: {V}",
    "시크릿 키: {V}",
    "인증키: {V}",
    "비밀번호 {V} 로 접속해",
    "비밀번호를 {V}로 바꿔줘",
    "admin 비번 {V}",
    "비밀번호는요 {V}",
    // 영어로 흔히 적는 꼴
    "the password is: {V}",
    "pass: {V}",
    "password -> {V}",
    "use password {V}",
    // docker의 `auth`
    "{\"auths\":{\"ghcr.io\":{\"auth\":\"{V}==\"}}}",
    // 셸마다의 줄 잇기와 `curl` 이름
    "curl \"https://x\" ^\n  -H \"accept: */*\" ^\n  -b ^\"theme=1; sid={V}^\" ^\n  -H \"x: y\"",
    "curl \"https://x\" ^\r\n  -b ^\"theme=1; sid={V}^\"",
    "curl \"https://x\" ^\r\n  -u ^\"admin:{V}^\"",
    "curl.exe 'https://x' `\n  -b 'theme=1; sid={V}'",
    "curl 'https://x' `\r\n  -su admin:{V}",
    "cURL x -b 'a=1; sid={V}'",
    "CURL.EXE x -su admin:{V}",
    "curl 'https://x' \\\\\\n  -b 'theme=1; sid={V}'",
    "curl 'https://x' \\\\\\r\\n  -b 'theme=1; sid={V}'",
    "{\"cmd\":\"curl \\\"https://x\\\" ^\\r\\n  -b ^\\\"a=1; sid={V}^\\\"\"}",
    "{\"cmd\":\"curl x `\\n  -su admin:{V}\"}",
    // `:`로 시작하는 값
    "token=:abc{V}",
    "password::abc{V}",
    "DB_PASSWORD::abc{V}",
    "Authorization::abc{V}",
    "-u admin::abc{V}",
    "token::{V}",
    // `+`, `%`로 시작하는 사용자 이름
    "-u +admin:{V}",
    "-u %admin:{V}",
    "curl -u +%admin:{V}",
    "curl -su +%admin:{V}",
    "http --user +%admin:{V}",
    "curl x \\\\\\n-b 'theme=1; sid={V}'",
    "token=:abc{H}",
    "Authorization::abc{H}",
    "pw는 {V}",
    "PW는 {V}",
    "DB pass는 {V}",
    "client secret은 {V}",
    "client secret: {V}",
    "비밀번호(운영): {V}",
    "토큰값: {V}",
    "비밀번호값은 {V}",
    "값은Bearer {V}",
    "DB_PASSWORD=/{V}+abc",
    "password: /{V}+abc.go",
    // 접속 주소의 사용자 자리에 `@`가 든 것
    "postgres://name@corp.test:{V}@db.corp.kr/x",
    "mysql://admin@tenant:{L}@db/x",
    // 설정 파일의 XML 요소와 속성 짝
    "<server><username>ci</username><password>{V}</password></server>",
    "<db><password>{L}</password></db>",
    "<clientSecret>{L}</clientSecret>",
    "<api-key>{V}</api-key>",
    "<db.password encrypted=\"false\">{V}</db.password>",
    "<password><![CDATA[{V}]]></password>",
    "<property name=\"password\" value=\"{V}\"/>",
    "<property name=\"password\" value=\"{L}\" />",
    "<add key=\"ApiKey\" value=\"{V}\"/>",
    "<add value=\"{V}\" key=\"ApiKey\"/>",
    "<property value='{L}' name='db.password'/>",
    "<property name=\"jdbc.password\"\n          value=\"{V}\"/>",
    "<add key=\\\"ApiKey\\\" value=\\\"{V}\\\"/>",
    // 이름과 값이 차례로 오는 호출
    "define('DB_PASSWORD', '{V}');",
    "define('DB_PASSWORD', '{L}');",
    "define('AUTH_KEY', '{V}|{V}');",
    "define( 'SECURE_AUTH_SALT', '{L}' );",
    "define(\"NONCE_KEY\", \"{V}\");",
    "return ['password' => env('DB_PASSWORD', '{L}')];",
    "env(\"API_KEY\", \"{V}\")",
    "ds.setPassword(\"{V}\");",
    "ds.setPassword(\"{L}\");",
    "client.setApiKey('{V}')",
    "cfg.SetClientSecret(\"{L}\")",
    // 이름은 속성, 값은 본문
    "<property name=\"hibernate.connection.password\">{V}</property>",
    "<prop key=\"mail.smtp.password\">{L}</prop>",
    "<entry key=\"db.password\">{V}</entry>",
    "<property name=\"password\">\n  <value>{L}</value>\n</property>",
    "<setting name=\"ApiKey\" serializeAs=\"String\"><value>{V}</value></setting>",
    "<string name=\"api_key\">{V}</string>",
    // 나란한 두 요소
    "<key>API_KEY</key>\n  <string>{V}</string>",
    "<param-name>dbPassword</param-name><param-value>{V}</param-value>",
    "<env-entry-name>db/password</env-entry-name><env-entry-type>java.lang.String</env-entry-type><env-entry-value>{L}</env-entry-value>",
    "<name>DB_PASSWORD</name>\n<value>{V}</value>",
    // 접두어가 붙은 속성
    "<meta-data android:name=\"com.x.API_KEY\" android:value=\"{V}\"/>",
    "<meta-data android:value=\"{L}\"\n android:name=\"com.x.API_KEY\"/>",
    // 값이 다음 줄
    "<password>\n    {L}\n</password>",
    "<password>\n<![CDATA[\n{V}\n]]>\n</password>",
    // 대신 쓰는 값과 키워드 기본값
    "'password' => env('DB_PASSWORD') ?: '{L}',",
    "'password' => getenv('DB_PASSWORD') ?: '{V}',",
    "'password' => $_ENV['DB_PASSWORD'] ?? '{L}',",
    "process.env['DB_PASSWORD'] || '{L}'",
    "os.environ['DB_PASSWORD'] = '{L}'",
    "ENV.fetch(\"DB_PASSWORD\") { \"{L}\" }",
    "config('SECRET_KEY', default='{L}')",
    "os.getenv('DB_PASSWORD', default='{L}')",
    "System.getenv().getOrDefault(\"DB_PASSWORD\", \"{L}\")",
    "props.setProperty(\"password\", \"{L}\");",
    "map.put(\"api_key\", \"{L}\");",
    "env('DB_PASSWORD') or '{L}'",
    "env('DB_PASSWORD') ?? '{L}'",
    "env('DB_PASSWORD') || '{L}'",
    // 대문자가 아닌 `$…`, 이름 꼴이 아닌 `%…%`·`@…@`·`__…__`는 값
    "<password>$uper{V}</password>",
    "<password>%{V}%</password>",
    "<property name=\"password\" value=\"@{V}@\"/>",
    "<password>__{V}__</password>",
    // 한글이 섞여도 영문이나 기호가 있으면 값
    "<password>{L}비밀</password>",
    "define('DB_PASSWORD', '비밀{L}');",
    // 괄호 안에 값이 직접 적힘
    "<password>{{ password | default('{V}') }}</password>",
    "<password>#{ENV['X'] || '{L}'}</password>",
    // 값을 넣는 것이 분명한 이름은 글자만이어도
    "formData.append(\"password\", \"{L}\")",
    "credentials.add(\"password\", \"{L}\")",
    "conn.setRequestHeader(\"X-Api-Key\", \"{L}\")",
    "builder.queryParam(\"api_key\", \"{L}\")",
    "request.param(\"password\", \"{L}\")",
    // 그 밖의 호출은 섞였거나 긴 값
    "login(\"password\", \"{L}!{L}\")",
    "login(\"password\", \"{L}{L}\")",
    "credentials.add(\"password\", \"{V}\")",
    // 소문자와 카멜 꼴
    "db_pass={V}",
    "db_pass: {V}",
    "\"db_pass\": \"{V}\"",
    "dbPass={V}",
    "dbPw={V}",
    "encryption_key: {V}",
    "encryptionKey: \"{V}\"",
    "JWT_KEY={V}",
    "AUTH_KEY={V}",
    "SERVICE_KEY={V}",
    "SUPABASE_SERVICE_ROLE_KEY={V}",
    // 그 밖
    "API_KEY = os.getenv(\"API_KEY\") or \"{V}\"",
    "API_KEY = os.environ[\"API_KEY\"] or \"{V}\"",
    "jwt.secret={L}",
    "JWT_SIGNING_KEY={L}",
    "signing-secret: {L}",
    // 값 없는 조각으로 시작하는 쿠키
    "Cookie: consent; sid={V}",
    "{\"cookie\": \"consent; theme; sid={V}\"}",
    "curl -b 'consent; sid={V}' https://x",
];

#[test]
fn nothing_leaks() {
    let r = Redactor::new::<&str>([]);
    let mut leaked = Vec::new();
    for template in LEAKS {
        let (text, parts) = fill(template);
        assert!(!parts.is_empty(), "{template}: 값 자리가 없음");
        let masked = mask(&r, &text);
        if parts.iter().any(|part| masked.contains(part)) {
            leaked.push(format!("{template} -> {masked}"));
        }
        assert_eq!(r.text(&masked), masked, "{template}: 두 번 가리면 달라짐");
    }
    assert!(
        leaked.is_empty(),
        "{}개 샘:\n{}",
        leaked.len(),
        leaked.join("\n")
    );
}

/// 근거로 쓰는 값과 코드
const KEEP: &[&str] = &[
    "커밋 a91f03c9d8e7b6a5f4e3d2c1b0a9f8e7d6c5b4a3",
    "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
    "550e8400-e29b-41d4-a716-446655440000",
    "src/auth/password.rs:120: let password = input;",
    "password.rs:12345678",
    "test auth::password::tests::rejects_short_password ... ok",
    "PASS test_password_reset (0.01s)",
    "--- PASS: TestLogin2 (0.01s)",
    "fn verify_password(password: &str, hash: &str)",
    "def login(username: str, password: str) -> Token:",
    "토큰: 만료됨",
    // 글자가 없는 값
    "토큰: 1234567+89",
    "token: 12345678",
    "비밀번호: 8자 이상",
    "CACHE_KEY=user:profile:v2:123456",
    "MAX_TOKENS = 200000000",
    "const password = process.env.DB_PASSWORD;",
    "password = os.environ[\"DB_PASSWORD\"]",
    "API_KEY = os.getenv(\"API_KEY\")",
    "String password = request.getPassword();",
    "user.password = bcrypt.hash(password, 10)",
    "-v /etc/passwd:/etc/passwd:ro",
    "const ACCESS_TOKEN_EXPIRY = 3600000000;",
    "API_KEY=${API_KEY}\\nDB_HOST=db",
    "password: <your password>",
    "\"token\": \"${{ secrets.GITHUB_TOKEN }}\"",
    "password: z.string().min(8),",
    "token=${{ secrets.GITHUB_TOKEN }}",
    "git commit -m \"feat(auth): --token option added\"",
    "curl -u $USER:$PASS https://x",
    "postgres://${USER}:${PASS}@host/db",
    "postgres://<user>:<password>@host",
    "task sk-loading-indicator-wrapper-element",
    "비밀번호는 argon2id로 저장해",
    "비밀번호는 SHA-256으로 해시함",
    "토큰은 JWT(HS256)로 만들고 1h 뒤 만료",
    "암호는 AES-256-GCM 방식",
    "암호: AES256",
    "access token is RS256-signed",
    "토큰은 refresh_token2() 함수가 만듦",
    "비밀번호가 a91f03c 커밋에서 바뀜",
    "토큰이 ERR_401 로 거절됨",
    "password: SecretStr",
    "password: Option<String>,",
    "<password>false</password>",
    "<string name=\"forgot_password\">Forgot password?</string>",
    "<string name=\"password\">Password (optional)</string>",
    "<string name=\"password_rule\">비밀번호: 영문, 숫자를 섞어 입력</string>",
    "log(\"token\", \"authentication failed\")",
    "<property name=\"password\" value=\"비밀번호\"/>",
    "<password>비밀번호를 입력해 주세요</password>",
    "<Token>{token}</Token>",
    "<Password>{children}</Password>",
    "Promise<Token> foo() </b>",
    "Map<String, Token> a = b; List<Token> c </",
    "<requirePassword>true</requirePassword>",
    "<property name=\"password\" value=\"%env(DB_PASSWORD)%\"/>",
    "<property name=\"password\" value=\"${env:DB_PASSWORD}\"/>",
    "<property name=\"password\" value=\"#{env['DB_PASSWORD']}\"/>",
    "<password>$DB_PASSWORD</password>",
    "<password>%DB_PASSWORD%</password>",
    "<password>@db.password@</password>",
    "<password>{{ .Values.db.password }}</password>",
    "<input type=\"hidden\" name=\"csrf_token\" value=\"{{ csrf_token() }}\">",
    "<string name=\"password\">비밀번호</string>",
    "<string name=\"password_hint\">Enter password</string>",
    "<field name=\"password\">hash</field>",
    "<param name=\"password\">The password to hash.</param>",
    "@ApiModelProperty(name = \"password\", value = \"비밀번호\")",
    "t(\"password\", \"Password\")",
    "setError(\"password\", \"required\")",
    "parser.add_argument(\"--token\", \"-t\")",
    "add_column(\"users\", \"password\", \"string\")",
    "console.log(\"token\", \"expired\")",
    "expect(body).toHaveProperty(\"token\", \"abc\")",
    "ssh://git@corp.test:22/x.git",
    "https://deploy@git.corp.test:8443/a@b",
    "<password>${DB_PASSWORD}</password>",
    "<password></password>",
    "<password>  </password>",
    "<password-policy>strict</password-policy>",
    "<passwordEncoder class=\"x\">bcrypt</passwordEncoder>",
    "<property name=\"password\" value=\"${db.password}\"/>",
    "<add key=\"ApiKeyHeader\" value=\"X-Key\"/>",
    "<property name=\"maxTokens\" value=\"200\"/>",
    "getenv(\"DB_PASSWORD\")",
    "env('DB_PASSWORD')",
    "define('DB_PASSWORD', '');",
    "define('DB_HOST', 'localhost');",
    "ds.setPassword(\"${db.password}\");",
    "ds.setPassword(password);",
    "user.resetPassword(\"later\")",
    "encoder.setPasswordEncoder(\"bcrypt\")",
    "토큰은 bcrypt(cost=12)로 해시",
    "비밀번호는 BCryptPasswordEncoder(12)로 해시",
    "비밀번호는 scrypt(N=16384)로 해시",
    "토큰을 base64url로 인코딩해",
    "토큰은 uuidv4로 만듦",
    "토큰은 OAuth2 방식",
    "토큰은 RSA-2048로 서명",
    "토큰은 HMAC_SHA256으로 서명",
    "토큰은 JWT/RS256",
    "토큰은 JWT-RS256",
    "암호는 TLSv1.2",
    "토큰은 TTL=900",
    "토큰은 exp=15m으로 만료",
    "토큰은 15m/30d로 나눔",
    "토큰은 256bit 난수",
    "cargo test auth::token::refresh_token2",
    "password: Mapped[str] = mapped_column(String(255))",
    "| password | bcrypt12 |",
    "password is min_length=8",
    "git checkout -b feat=token-1234",
    "rsync -avu host:/var/www",
    "date -u '+%Y-%m-%dT%H:%M:%SZ'",
    "\"auth\": \"c29tZXRoaW5nZWxzZQ==\"",
    "os.getenv(\"API_KEY\") or \"\"",
];

/// `define`, `env` 기본값, `set…`에는 한글 문구 예외를 쓰지 않음
#[test]
fn given_korean_value_is_masked() {
    let r = Redactor::new::<&str>([]);
    for text in [
        "define('DB_PASSWORD', '비밀이야');",
        "env('DB_PASSWORD', '비밀이야')",
        "env('DB_PASSWORD') ?: '비밀이야'",
        "ds.setPassword(\"비밀이야\");",
    ] {
        assert!(!r.text(text).contains("비밀이야"), "{text}");
    }
}

#[test]
fn evidence_stays() {
    let r = Redactor::new::<&str>([]);
    for text in KEEP {
        assert_eq!(r.text(text), *text);
    }
}

/// docker의 `auth`는 base64를 풀어 `이름:비밀`일 때만 가림
#[test]
fn docker_auth_pair_is_masked() {
    // `user:` 뒤에 지어낸 값을 붙여 base64로 적은 것
    let pair = concat!("dXNlcjpaeDlx", "TG0yVnQ3YlI0a1c=");
    let text = format!("{{\"auths\":{{\"ghcr.io\":{{\"auth\":\"{pair}\"}}}}}}");
    let masked = Redactor::new::<&str>([]).text(&text);
    assert!(!masked.contains(pair), "{masked}");
    // `:`이 없어도 숫자가 섞였으면 가림(`secret123456`)
    let digits = concat!("c2VjcmV0", "MTIzNDU2");
    let masked = Redactor::new::<&str>([]).text(&format!("\"auth\": \"{digits}\""));
    assert!(!masked.contains(digits), "{masked}");
}

/// 넘기는 꼴(자리표시, 코드, 숫자, 경로) 뒤에 비밀이 이어져도 남지 않음
#[test]
fn nothing_hides_behind_a_skipped_form() {
    let skipped = [
        "${X}",
        "$API_KEY",
        "${{",
        "<token>",
        "********",
        "[hidden]",
        "::new",
        "process.env.API_KEY",
        "os.environ[\"API_KEY\"]",
        "os.getenv(\"API_KEY\")",
        "request.getPassword()",
        "200000000",
        "/etc/app/token.txt",
        "src/auth/token.rs:42",
        "bcrypt.hash(password",
        "errors.New(\"invalid",
        "ab.cd(x)",
        "argon2id",
        "a91f03c 커밋",
    ];
    let names = [
        "API_KEY=",
        "DB_PASSWORD=",
        "password: ",
        "token=",
        "X-Api-Key:",
        "MAX_TOKENS=",
        "--password ",
    ];
    let secrets = [
        "CLIENT_SECRET={V}",
        "password={V}",
        "Authorization:{V}",
        "api_key: {V}",
        "ghp_{A}",
    ];
    let r = Redactor::new::<&str>([]);
    let mut leaked = Vec::new();
    for name in names {
        for form in skipped {
            for joint in ["\\n", "\\t", "\\r\\n", ",", ";", " "] {
                for secret in secrets {
                    let (text, parts) = fill(&format!("{name}{form}{joint}{secret}"));
                    let masked = mask(&r, &text);
                    if parts.iter().any(|part| masked.contains(part)) {
                        leaked.push(format!("{text} -> {masked}"));
                    }
                }
            }
        }
    }
    let shown = leaked.iter().take(12).cloned().collect::<Vec<_>>();
    assert!(
        leaked.is_empty(),
        "{}개 샘:\n{}",
        leaked.len(),
        shown.join("\n")
    );
}

/// 닫히지 않은 꼴, 짧은 앞부분과 글자 그대로의 줄바꿈 뒤에 적은 값이 남지 않음
#[test]
fn nothing_hides_in_an_unfinished_form() {
    let openers = [
        "$",
        "${",
        "<",
        "[",
        "{",
        "{{",
        "$(",
        "ab.cd(",
        "a.b()(",
        "os.getenv(\"",
        "os.environ[\"",
        "process.env[\"",
        "Zx\\r",
        "ab\\n",
        "\\n",
        "\\r",
        "\\t",
    ];
    // 섞인 값은 어느 이름에서도, 글자만인 값은 비밀번호 이름에서 가림
    let cases = [
        ("API_KEY=", "{V}"),
        ("client_secret=", "{V}"),
        ("token:", "{V}"),
        ("password=", "{V}"),
        ("password=", "{L}"),
        ("DB_PASSWORD=", "{L}"),
    ];
    let r = Redactor::new::<&str>([]);
    let mut leaked = Vec::new();
    for (name, value) in cases {
        for opener in openers {
            // `$name`은 변수를 가리키는 글과 가릴 수 없어 넘김(`docs/10-가림.md`)
            if opener == "$" && value == "{L}" {
                continue;
            }
            let (text, parts) = fill(&format!("{name}{opener}{value}"));
            let masked = mask(&r, &text);
            if parts.iter().any(|part| masked.contains(part)) {
                leaked.push(format!("{text} -> {masked}"));
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "{}개 샘:\n{}",
        leaked.len(),
        leaked.join("\n")
    );
}

/// 고정 목록의 조각 앞뒤에 비밀을 붙여도 남지 않음
#[test]
fn nothing_hides_next_to_a_known_word() {
    let words = [
        "bcrypt(12)",
        "bcrypt(cost=12)",
        "BCryptPasswordEncoder(12)",
        "scrypt(N=16384)",
        "argon2id",
        "base64",
        "base64url-encoded",
        "uuidv4",
        "OAuth2",
        "RSA-2048",
        "HMAC_SHA256",
        "JWT/RS256",
        "JWT-RS256",
        "TLSv1.2",
        "TTL=900",
        "exp=15m",
        "15m/30d",
        "256bit",
        "AES-256-GCM",
        "VARCHAR(255)",
    ];
    let names = ["password: ", "token=", "API_KEY=", "토큰은 ", "비밀번호 "];
    let r = Redactor::new::<&str>([]);
    let mut leaked = Vec::new();
    for name in names {
        for word in words {
            for joint in ["", "-", "/", "_", ",", ";", "+", "=", ":", "."] {
                for form in [
                    format!("{name}{word}{joint}{{V}}"),
                    format!("{name}{{V}}{joint}{word}"),
                ] {
                    let (text, parts) = fill(&form);
                    let masked = mask(&r, &text);
                    if parts.iter().any(|part| masked.contains(part)) {
                        leaked.push(format!("{text} -> {masked}"));
                    }
                }
            }
        }
    }
    let shown = leaked.iter().take(16).cloned().collect::<Vec<_>>();
    assert!(
        leaked.is_empty(),
        "{}개 샘:\n{}",
        leaked.len(),
        shown.join("\n")
    );
}

/// 여러 줄에 걸친 값은 표시 뒤에 줄바꿈이 남아 뒤의 줄이 제자리에 있음
#[test]
fn masking_that_spans_lines_keeps_every_later_line_in_place() {
    let header = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let footer = ["-----END ", "PRIVATE KEY-----"].concat();
    let value = ["Zx9qLm2", "Vt7bR4kW"].concat();
    let body = [value.as_str(); 3].join("\n");
    let known = ["first-part-Q7", "second-part-Z3"].join("\n");
    let joined = format!("export DB_PASSWORD={}\\\n{}", &value[..7], &value[7..]);
    let r = Redactor::new([known.as_str()]);
    let cases = [
        format!("a\n{header}\n{body}\n{footer}\nlast"),
        // 꼬리가 없으면 끝까지 가림
        format!("a\n{header}\n{body}\nlast\n"),
        format!("a\n{known}\nb\n{known}\nlast"),
        format!("{joined}\nlast"),
        format!("{known} password={value}\n{header}\n{body}\n{footer}\n{known}\nlast"),
        format!("\r\n{header}\r\n{body}\r\n{footer}\r\nlast"),
    ];
    for text in cases {
        let kept = mask(&r, &text);
        assert!(!kept.contains(&value), "{kept}");
        assert!(!kept.contains("second-part"), "{kept}");
        // 끝 줄이 남는 글에서는 원문과 같은 줄 번호에 있음
        if kept.ends_with("last") {
            let line = text.split('\n').count() - 1;
            assert_eq!(kept.split('\n').nth(line), Some("last"), "{kept}");
        }
    }
}

/// 이름표와 값 사이의 빈칸 종류
#[test]
fn blanks_after_a_label() {
    let r = Redactor::new::<&str>([]);
    let templates = [
        "password:_{V}",
        "password_=_{V}",
        "API_KEY=_{V}",
        "Authorization: Bearer_{V}",
        "set-cookie:_sid={V}",
        "tool --password_{V}",
        "비밀번호는_{V}",
        "비번_{V}",
        "password is_{V}",
        "|_password_|_{V} |",
        "ENV_DB_PASSWORD_{V}",
        "aws_secret_access_key =_{W}",
    ];
    let mut leaked = Vec::new();
    for blank in ["\u{a0}", "\u{3000}", "\u{202f}", "\u{2009}", "\u{2007}"] {
        for template in templates {
            let (text, parts) = fill(
                &template
                    .replace('_', blank)
                    .replace(&format!("API{blank}KEY"), "API_KEY"),
            );
            let text = text
                .replace(&format!("DB{blank}PASSWORD"), "DB_PASSWORD")
                .replace(
                    &format!("aws{blank}secret{blank}access{blank}key"),
                    "aws_secret_access_key",
                );
            let masked = r.text(&text);
            if parts.iter().any(|part| masked.contains(part)) {
                leaked.push(format!("{template} {blank:?}"));
            }
            assert_eq!(r.text(&masked), masked, "{template} {blank:?}");
        }
    }
    assert!(leaked.is_empty(), "{leaked:#?}");
}

#[test]
fn blanks_around_aws_names() {
    let r = Redactor::new::<&str>([]);
    let mut leaked = Vec::new();
    for blank in ["\u{a0}", "\u{3000}", "\u{202f}", "\u{2009}", "\u{2007}"] {
        for (before, after) in [
            ("aws_secret_access_key", "= "),
            ("aws_secret_access_key", "="),
            ("AWS Secret Access Key [None]:", ""),
            ("AWS Secret Access Key", "[None]: "),
        ] {
            let (value, parts) = fill("{W}");
            let text = format!("{before}{blank}{after}{value}");
            let masked = r.text(&text);
            if parts.iter().any(|part| masked.contains(part)) {
                leaked.push(format!("{before:?} {blank:?} {after:?}"));
            }
            assert_eq!(r.text(&masked), masked, "{before:?} {blank:?}");
        }
    }
    assert!(leaked.is_empty(), "{leaked:#?}");
}

/// `aws configure`의 물음 뒤 40자는 글자만이거나 `/`로 시작해도 비밀 키
#[test]
fn aws_configure_answer_is_masked() {
    let r = Redactor::new::<&str>([]);
    let letters = "qwertyuiop".repeat(4);
    let slashed = format!("/{}", &"abcdEFGH/".repeat(5)[..39]);
    for value in [letters, slashed] {
        for blank in [" ", "\u{a0}", "\u{3000}"] {
            let text = format!("AWS Secret Access Key [None]:{blank}{value}");
            assert!(!r.text(&text).contains(&value[1..]), "{blank:?}");
        }
    }
    // `aws` 없이 적은 물음은 대화의 규칙으로 가림
    for blank in ["\u{a0}", "\u{3000}", "\u{202f}"] {
        let (text, parts) = fill(&format!("Secret Access Key{blank}[None]: {{V}}"));
        assert!(!r.text(&text).contains(&parts[0]), "{blank:?}");
    }
}

/// 40자를 넘는 답도 끝까지 가림. 글자만이라 다른 규칙이 뒤를 가려 주지 않음
#[test]
fn long_aws_answers_are_masked_to_the_end() {
    let r = Redactor::new::<&str>([]);
    for extra in [1, 4, 12, 40, 90] {
        let value = format!("{}{}", "qwertyuiop".repeat(4), "Z".repeat(extra));
        for head in ["AWS Secret Access Key [None]: ", "aws_secret_access_key = "] {
            let masked = r.text(&format!("{head}{value}\nDefault region name [None]: x"));
            assert_eq!(
                masked,
                format!("{head}[가림:secret]\nDefault region name [None]: x"),
                "{extra}"
            );
            // 뒤에 다른 글자가 붙어도 남기지 않음
            let masked = r.text(&format!("{head}{value}６"));
            assert_eq!(masked, format!("{head}[가림:secret]"), "{extra}");
        }
    }
}
