# 기여하기

## 개발 환경

- macOS 또는 Linux. Windows는 지원하지 않음
- Rust는 `rust-toolchain.toml`의 버전. rustup이 처음 빌드할 때 받음
- git 2.45 이상
- C 컴파일러(macOS는 Xcode Command Line Tools). 암호 라이브러리와 SQLite를 빌드함
- Python 3.10 이상. 측정 스크립트의 테스트가 씀

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## 작업 흐름

1. 이슈를 먼저 열고 마일스톤에 넣음. 순서는 [9번 문서](docs/09-순서.md)
2. `main`에서 `feat/`, `fix/`, `docs/`, `chore/` 가지를 땀. `main`에 직접 push하지 않음
3. 테스트를 먼저 쓰고 고치기 전에 실패하는 것을 확인함. 규칙을 지키는 테스트는 그 규칙을 빼면 실패해야 함
4. 이슈 하나에 PR 하나. PR 템플릿의 절을 모두 채움
5. CI가 통과하면 squash 병합함. 강제 push하지 않음

## 폴더

| 폴더 | 내용 |
|---|---|
| `crates/proto` | 메시지와 표의 모양, 판 번호 |
| `crates/evidence` | 근거의 낡음 판정. 네트워크와 모델을 쓰지 않음 |
| `crates/redact` | 비밀값 가림 |
| `crates/agents` | Claude Code와 Codex 연결. 도구마다 파일 하나 |
| `crates/client` | `askt`, `asktd` |
| `crates/seal` | 기기 열쇠, 편지의 봉인과 서명 |
| `crates/server` | `askt-server` |
| `scripts` | 측정 스크립트. 진짜 모델을 부르는 것은 상한을 받아야 돎 |

## 의존성

- 꼭 필요한 것만 더함. PR에 까닭을 적음
- 허용 라이선스는 `deny.toml`에 있고 CI가 검사함
- 다른 저장소의 코드는 복사하지 않음

## 믿지 못할 입력

저장소의 경로, 커밋, 설정, 받은 글, 기록 파일은 모두 믿지 못할 입력임.

- 외부 프로그램은 셸 없이 인자 배열로 부름
- `-`로 시작하는 값이 옵션으로 읽히지 않게 검증함
- 저장소 설정(훅, 외부 diff, fsmonitor, 서명 검사 등)으로 다른 프로그램이 실행되지 않아야 함
- 모르는 모양은 조용히 건너뛰지 않고 알림. 판정할 수 없으면 「확인됨」을 주지 않음

## 문서와 글

- README에는 지금 동작하는 것만 적음
- 재지 않은 것은 재지 않았다고 적음. 측정 결과는 `docs/experiments/`에 남김
- 설계를 바꾸면 `docs/`의 해당 문서를 같은 PR에서 고치고, 결정이 바뀌면 `docs/decisions.md`에 항목을 더함
- 이슈와 PR은 개조식 한국어로 씀. 비밀값, 개인 정보, 로컬 경로, 대화 원문을 넣지 않음
