# Changelog

버전 규칙은 [README](README.md#버전-규칙)에 있다.

## 0.1.0

첫 버전. 라이선스는 `MIT OR Apache-2.0`이다.

알려진 문제:

- Command가 내는 이벤트 타입에 `event` 줄이 없어도 `mediator!` 선언은 컴파일된다. 배달하는 코드가 컨테이너에 그 이벤트의 `Fanout`을 요구할 때 컴파일 오류로 드러난다.
- `mediator!` 선언이 120줄쯤을 넘으면 "recursion limit reached"로 컴파일되지 않는다. 쓰는 crate의 맨 위에 `#![recursion_limit = "256"]`을 적으면 된다.
