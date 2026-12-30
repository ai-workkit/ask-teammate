# ask-teammate

동료에게 묻기 전에 내 저장소에서 먼저 찾고, 모자라면 동료의 AI에게 물어 근거가 붙은 답을 받는 도구. 명령 이름은 `askt`.

## 지금 상태

만드는 중이며 쓸 수 있는 명령은 `askt verify`와 `askt ask --local`임. `asktd`, `askt-server`는 실행하면 오류로 끝남.

## askt verify

근거 목록을 받아 지금 코드에서도 맞는지 판정함. 네트워크와 AI를 쓰지 않음. git 2.45 이상이 필요함.

```bash
cargo install --locked --path crates/client --bin askt
git -C ../shop fetch origin && askt verify --repo ../shop --fetched list.json
```

- `&&`로 이어야 함. 줄을 나눠 적으면 fetch가 실패해도 `--fetched`가 붙어 낡은 근거가 0으로 나올 수 있음
- 원격의 기본 브랜치 이름이 바뀌었으면 `git -C ../shop remote set-head origin -a`를 먼저 돌림. 안 하면 옛 브랜치와 견줌

`list.json`

```json
{
  "claims": [
    {"text": "결제 재시도는 3번이에요.", "evidence": ["e1"]},
    {"text": "시간 제한은 30초예요.", "evidence": ["e2"]}
  ],
  "evidence": [
    {"id": "e1", "kind": "code", "commit": "cf78bcc74859", "path": "src/pay/retry.ts", "lines": [1, 1]},
    {"id": "e2", "kind": "code", "commit": "cf78bcc74859", "path": "src/pay/timeout.ts", "lines": [1, 1]}
  ]
}
```

시험용으로 지어낸 저장소에서 돌린 출력

```console
견준 것: origin/main 74240d0fcbfb (방금 받았다고 함)

[확인 못 함] 결제 재시도는 3번이에요.
  e1 code src/pay/retry.ts:1  그대로
  읽지 않은 관련 변경 1개
    cbe38a1e42de  MAX_RETRY

[근거 바뀜] 시간 제한은 30초예요.
  e2 code src/pay/timeout.ts:1  바뀜 (바꾼 커밋 74240d0fcbfb)
  읽지 않은 관련 변경 1개
    74240d0fcbfb  TIMEOUT, src/pay/timeout.ts

문장 2개: 근거 그대로 0, 근거 바뀜 1, 확인 못 함 1, 모름 0
「근거 그대로」는 근거가 낡지 않았다는 뜻. 문장이 맞는지는 보지 않음
```

| 종료 코드 | 뜻 |
|---|---|
| 0 | 모든 문장의 근거가 그대로임. 문장이 맞다는 뜻은 아님 |
| 1 | 낡았거나 틀린 근거가 있음 |
| 2 | 판단하지 못한 것이 있음 |
| 3 | 명령이나 입력이 잘못됨 |

입출력 형식은 [기술 설계의 askt verify](docs/05-기술-설계.md#askt-verify)에 있음.

## askt ask --local

질문에 이 저장소의 근거로 답함. git 2.45 이상과 로그인한 Claude Code가 필요함. 동료의 기록은 아직 보지 않음.

```bash
git -C ../shop fetch origin && askt ask --local --repo ../shop --fetched "결제 재시도는 몇 번까지야?"
```

시험용으로 지어낸 저장소에서 돌린 출력

```console
이 저장소에서만 찾음. 기록은 보지 않음

  결제 재시도의 최대 횟수는 `MAX_RETRY = 3`으로, 3번까지입니다.
    근거 그대로 [1]
  코드 주석에는 결제사가 같은 요청을 1분에 3번까지만 받는다고 적혀 있습니다.
    근거 그대로 [1]

 [1] src/pay/retry.ts:1-3
      | // 결제사가 같은 요청을 1분에 3번까지만 받음
      | export const MAX_RETRY = 3;
      | export const RETRY_DELAY_MS = 500;

origin/main f896a3fb5864 기준
「근거 그대로」는 근거가 낡지 않았다는 뜻. 문장이 맞는지는 보지 않음. AI가 쓴 답이며 사람이 확인하지 않음
비용 $0.0147 (상한 $0.20), 4.4초
```

- 질문, 저장소의 파일 경로, 찾은 조각이 내 Claude 계정으로 나감. 키 파일처럼 보이는 것은 뺌
- AI에게는 파일, 명령, 네트워크, MCP 도구를 주지 않음. 자세한 조건과 한계는 [기술 설계](docs/05-기술-설계.md#askt-ask---local)에 있음

## 문서

- [설계 문서](docs/README.md): 만들려는 것
- [기여하기](CONTRIBUTING.md)

## 라이선스

[MIT](LICENSE)
