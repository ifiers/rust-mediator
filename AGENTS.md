# AGENTS.md

이 저장소에서 일하는 코딩 에이전트가 먼저 읽는 지침이다. `CLAUDE.md`는 이 파일을 불러오기만 한다.

컴파일 시점 미디에이터 crate `mediator` 하나를 둔다. 쓰는 법과 버전 규칙은 `README.md`, 설계 결정은 `docs/adr/README.md`를 읽는다.

## 한 줄 명령

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\check.ps1
```

PR 전에 통과시킨다. Linux와 macOS에서는 `pwsh scripts/check.ps1`이다. 스크립트는 Windows PowerShell 5.1에서도 돌므로 ASCII로만 쓴다.

## 지켜야 하는 것

- **공개 API가 계약이다.** 공개된 이름·시그니처·동작(`mediator!` 문법, 기록 줄 포함)을 바꾸면 README의 버전 규칙대로 버전을 올리고 `CHANGELOG.md`에 적는다. 깨는 변경은 옮기는 법도 적는다.
- **전송·도메인·런타임을 모른다.** 구조 검사 `tests/architecture.rs`가 막는다: 정상 의존은 `di`와 `tracing`뿐이고, 의존 나무에 전송·DB·직렬화 형식 crate가 없고, 시험이 직접 쓰는 것은 `pollster`와 `serde_json`뿐이고, 시험에도 비동기 런타임이 없다.
- **`[package.metadata.architecture]` 표시를 지우거나 바꾸지 않는다.** crate의 층을 알리는 표시이고, 구조 검사가 값을 본다.
- **태그**는 `v<버전>`이다(예: `v0.1.0`). `scripts/check-version.ps1 -Tag <태그>`가 `Cargo.toml`의 버전과 같은지 본다. main 병합 뒤에만 달고, 단 태그는 옮기지 않는다. 태그를 달라는 지시가 있을 때만 단다.
- 의존을 바꾸면 `Cargo.lock`을 함께 커밋한다.

## 일하는 방식

- 고침은 실패하는 시험부터 쓴다. 동작 시험은 `tests/`에 두고 `pollster::block_on`으로 돌린다. 컴파일되지 않아야 하는 것은 `src/compile_fail.rs`의 `compile_fail` 문서 시험에 둔다.
- 안정판 rustdoc은 `compile_fail,E0277`의 오류 코드를 비교하지 않고 컴파일 실패만 본다. 그래서 `scripts/check.ps1`이 마지막 단계에서만 `RUSTC_BOOTSTRAP=1`을 켜고 문서 시험을 한 번 더 돌려 코드까지 맞는지 본다.
- 최소 수정. 요청 밖 정리·추상화는 넣지 않는다.
- 기본 브랜치에 직접 push하지 않는다. 변경은 PR로 올린다.
- 임시 파일은 `./.tmp/`에만 두고, 비밀값은 커밋하지 않는다.
- 문서와 주석은 한국어로, 식별자는 영어로 쓴다.
