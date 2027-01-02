# Changelog

버전 규칙은 [README](README.md#버전-규칙)에 있다.

## 0.1.0

첫 버전. 라이선스는 `MIT OR Apache-2.0`이다.

- 요청과 처리기: `Request`, `Command`, `Query`, `Kind`, `HandleCommand`, `HandleQuery`, `RequestCx`, `Committed`, `CommandResult`, `BoxFuture`, 모양 검사의 거절 `Invalid`.
- `mediator!`: 선언한 요청마다 `Dispatch`, 이벤트마다 `Fanout`을 펼친다. `no_std` crate와 prelude가 없는 모듈에서도 펼쳐진다. `mediator` 자신은 표준 라이브러리가 있는 타깃에서만 빌드된다.
- 파이프라인: `Behavior`, `Next`와, 제공하는 단계 `TracingBehavior`, `ValidateBehavior`.
- 이벤트: `Event`, `NoEvents`, 처리기 `On`, 봉투 `Envelope`와 `EventCx`, 배달 결과 `Delivery`. 커밋 뒤 발행(`events after_commit;`, `Publish`)과 트랜잭셔널 아웃박스(`events outbox;`, `Outbox`, `OutboxRow`, `PendingRows`, `relay_outbox`).
- `container!`: [`di`](https://github.com/ifiers/rust-di) v0.1.0의 것을 다시 내보낸다. 알려진 문제는 그 [CHANGELOG](https://github.com/ifiers/rust-di/blob/v0.1.0/CHANGELOG.md)에 있다.

알려진 문제:

- `TracingBehavior`는 `std::time::Instant`를 쓰므로 `wasm32-unknown-unknown`에서는 빌드는 되지만 요청마다 panic한다. 거기서는 이 단계를 `pipeline`에 넣지 않는다.
- Command가 내는 이벤트 타입에 `event` 줄이 없어도 `mediator!` 선언은 컴파일된다. 배달하는 코드가 컨테이너에 그 이벤트의 `Fanout`을 요구할 때 컴파일 오류로 드러난다.
- `events after_commit;` 모드에서는 이벤트가 없는 Command(`type Event = NoEvents;`)가 하나라도 있으면 `dyn Publish<NoEvents, 맥락>`도 컨테이너에 등록해야 컴파일된다. 아무것도 하지 않는 구현을 등록하면 된다(불리지 않는다).
- `mediator!` 선언이 120줄쯤을 넘으면 "recursion limit reached"로 컴파일되지 않는다. 한 줄마다 한 번씩 재귀하기 때문이다. 쓰는 crate의 맨 위에 `#![recursion_limit = "256"]`처럼 줄 수보다 넉넉히 크게 적는다.
