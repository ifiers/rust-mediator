# mediator

앱의 유스케이스를 Command(상태를 바꿈), Query(읽기만), Event(커밋된 일 알림)로 나누고, 요청을 처리기에 잇는 Rust 라이브러리다.

- **컴파일 시점 연결**: `mediator!` 선언에 요청과 처리기를 적는다. 선언하지 않은 요청을 보내거나 처리기를 컨테이너에 등록하지 않으면 컴파일되지 않는다.
- **파이프라인**: 검증, 추적, 권한처럼 모든 요청에 걸리는 일을 단계로 끼운다.
- **커밋 뒤 발행**: Command가 낸 이벤트는 파이프라인이 모두 성공한 뒤에만 넘어간다. 트랜잭셔널 아웃박스 모드도 있다.
- **런타임 없음**: tokio 같은 비동기 런타임에 기대지 않는다. 바깥 의존은 `tracing`과, 컨테이너를 선언하는 [`di`](https://github.com/ifiers/rust-di) 둘이다.

요청 맥락(신원, 상관 ID)과 오류의 타입은 앱이 정한다. 전송과 저장소도 모른다.

## 설치

crates.io에는 없다. git 태그로 받는다. crates.io의 `mediator`는 다른 crate다.

```toml
[dependencies]
mediator = { git = "https://github.com/ifiers/rust-mediator", tag = "v0.1.0" }
```

Rust 1.100 이상이 필요하다. `Cargo.lock`을 커밋하면 태그가 가리키는 커밋이 고정된다.

## 예

장바구니에 물건을 담고, 담았다는 이벤트를 처리기에 배달한다. 실행기는 무엇이든 되고 여기서는 `pollster`를 쓴다.

```rust
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use mediator::{
    BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx, Fanout,
    HandleCommand, Invalid, On, Publish, Request, RequestCx, TracingBehavior, ValidateBehavior,
};

// 요청과 이벤트
struct AddItem {
    name: String,
}

impl Request for AddItem {
    type Output = usize;
    const NAME: &'static str = "cart.add_item";

    fn validate(&self) -> Result<(), Invalid> {
        if self.name.is_empty() {
            return Err(Invalid("name is empty".into()));
        }
        Ok(())
    }
}

impl Command for AddItem {
    type Event = ItemAdded;
}

struct ItemAdded {
    name: String,
}

// 앱의 오류
#[derive(Debug)]
enum AppError {
    Invalid(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "invalid request: {why}"),
        }
    }
}

impl From<Invalid> for AppError {
    fn from(Invalid(why): Invalid) -> Self {
        Self::Invalid(why)
    }
}

// 처리기
#[derive(Default)]
struct AddItemHandler {
    items: Mutex<Vec<String>>,
}

impl HandleCommand<AddItem, (), AppError> for AddItemHandler {
    fn handle<'a>(
        &'a self,
        command: AddItem,
        _cx: &'a RequestCx<()>,
    ) -> BoxFuture<'a, CommandResult<AddItem, AppError>> {
        Box::pin(async move {
            let mut items = self.items.lock().unwrap();
            items.push(command.name.clone()); // 실제 앱에서는 여기서 커밋한다
            let event = ItemAdded { name: command.name };
            Ok(Committed::new(items.len(), vec![event]))
        })
    }
}

struct PrintItem;

impl On<ItemAdded, (), AppError> for PrintItem {
    fn on<'a>(
        &'a self,
        event: &'a ItemAdded,
        cx: &'a EventCx<()>,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            println!("{} added by {}", event.name, cx.cause());
            Ok(())
        })
    }
}

// 발행 포트: 큐에 넣고 바로 돌아온다
#[derive(Default)]
struct Queue(Mutex<Vec<Envelope<ItemAdded, ()>>>);

impl Publish<ItemAdded, ()> for Queue {
    fn publish(&self, events: Vec<Envelope<ItemAdded, ()>>) {
        // 커밋 뒤라 panic하지 않는다: 오염된 잠금도 풀어 쓴다
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(events);
    }
}

// 조립
mediator::container! {
    struct Container {
        tracing: TracingBehavior,
        validate: ValidateBehavior,
        add_item: AddItemHandler,
        print_item: PrintItem,
        events: dyn Publish<ItemAdded, ()>,
    }
}

mediator::mediator! {
    mediator App for Container;
    context ();
    error AppError;
    pipeline [TracingBehavior, ValidateBehavior];
    command AddItem => AddItemHandler;
    event ItemAdded => [PrintItem];
}

fn main() {
    let queue = Arc::new(Queue::default());
    let container = Arc::new(Container {
        tracing: Arc::new(TracingBehavior),
        validate: Arc::new(ValidateBehavior),
        add_item: Arc::new(AddItemHandler::default()),
        print_item: Arc::new(PrintItem),
        events: queue.clone(),
    });
    let app = App::new(container.clone(), ());

    pollster::block_on(async {
        let count = app.dispatch(AddItem { name: "tea".into() }).await;
        println!("items: {}", count.unwrap());

        let refused = app
            .dispatch(AddItem {
                name: String::new(),
            })
            .await;
        println!("{}", refused.unwrap_err());

        // 배달: 실제 앱에서는 요청과 따로 도는 작업이 한다
        let events = std::mem::take(&mut *queue.0.lock().unwrap());
        for envelope in &events {
            let delivery = container.fanout(envelope).await;
            assert!(delivery.is_complete());
        }
    });
}
```

```text
items: 1
invalid request: name is empty
tea added by cart.add_item
```

## 앱이 맡는 것

- **배달**: 발행 포트(`Publish`) 구현과, 큐에서 꺼내 `Fanout::fanout`을 부르는 작업. 이 라이브러리는 런타임을 모르므로 작업을 띄우지 않는다. 이벤트 하나를 task 하나로 돌려 처리기의 panic이 배달 작업을 멈추지 않게 하고, 그 task가 끝나기를 기다린 뒤 다음 이벤트로 간다(순서를 지킨다). 아웃박스 모드에서는 `relay_outbox` 부름마다 그렇게 한다. `publish`는 커밋 뒤에 불리므로 panic하지 않게 구현한다.
- **취소**: 요청의 미래값이 커밋 뒤에 버려지면 이벤트가 발행되지 않는다. 처리기가 답한 뒤였으면 `warn`이 남지만, 처리기가 저장소의 커밋 답을 기다리던 중이었으면 기록도 없다. 미래값이 버려지지 않아도, 저장소가 커밋한 뒤 답을 잃어 처리기가 `Err`를 돌려주면 같다. 클라이언트가 끊길 수 있는 앱은 Command를 따로 띄운 task에서 돌린다.
- **잃으면 안 되는 이벤트**: 프로세스가 커밋 직후 죽거나 커밋 답을 잃어도 배달해야 하면 `events outbox;` 모드를 쓴다. 이벤트를 커밋과 같은 트랜잭션에 쓰고 `relay_outbox`로 배달한다(최소 한 번). 순번이 커밋 순서와 어긋나면 이벤트를 잃으므로 `Outbox`와 `relay_outbox`의 문서에 적힌 조건을 지킨다.

까닭은 [ADR 0002](docs/adr/0002-hand-rolled-compile-time-mediator.md)에 있다. 이 버전에서 알려진 문제는 [CHANGELOG](CHANGELOG.md)에 있다.

## 버전 규칙

- [Cargo SemVer 호환 지침](https://doc.rust-lang.org/cargo/reference/semver.html)을 따른다. 1.0 전에는 깨는 변경이 MINOR, 나머지가 PATCH다.
- 공개된 이름과 시그니처뿐 아니라 `mediator!`의 문법과 그 문서에 적힌 펼친 결과, 기록 줄도 계약으로 본다. `#[doc(hidden)]`인 이름은 `mediator!`가 펼친 코드만 쓰는 것이라 계약이 아니다.
- 계약인 기록 줄은 아래가 전부다. 기록은 `tracing`으로 남기고, `TracingBehavior`의 줄은 그 단계를 `pipeline`에 넣었을 때만 나온다. `handler`, `event`, `failed`에 담기는 타입 이름은 컴파일러 버전에 따라 달라질 수 있어 값은 계약이 아니다.

  | target | 수준 | 문구 | 필드 |
  |---|---|---|---|
  | `mediator::behavior` | INFO(스팬) | `request` | `name`, `kind` |
  | `mediator::behavior` | INFO | `request ok` | `elapsed_us` |
  | `mediator::behavior` | WARN | `request failed` | `request`, `elapsed_us`, `error` |
  | `mediator::events` | WARN | `events returned by the handler were not published: a pipeline stage failed or the request was dropped` | `request`, `dropped` |
  | `mediator::events` | WARN | `event handler failed` | `handler`, `event`, `cause`, `error` |
  | `mediator::events` | WARN | `event left pending; the next relay retries it` | `seq`, `cause`, `failed` |

- `rust-version`이나 `[dependencies]`를 바꾸면 새 버전을 낸다. 시험에만 쓰는 의존(`[dev-dependencies]`)은 아니다.
- 태그는 `v<MAJOR>.<MINOR>.<PATCH>`다. main에 병합한 뒤에만 달고, 단 태그는 옮기거나 지우지 않는다. 틀렸으면 다음 버전을 낸다.
- 바뀐 것은 [CHANGELOG](CHANGELOG.md)에 적고, 깨는 변경에는 옮기는 법을 적는다.

내는 순서: `Cargo.toml`의 `version`을 올리고(`cargo check`로 `Cargo.lock`도 맞춰 함께 커밋) "설치"의 예에 적힌 태그를 새 버전으로 바꾸고 CHANGELOG를 쓴 PR을 병합 → 로컬 main에서 `git pull --ff-only`로 병합 커밋을 받음(검사는 태그와 버전만 비교하므로 뒤처진 main에서도 통과한다) → 거기서 `scripts/check.ps1 -Tag v<버전>` 통과 → 그 커밋에 태그를 달고 push.

## 개발

Rust는 [rustup](https://rustup.rs)으로 깐다. 버전은 `rust-toolchain.toml`이 정한다.

```console
# Windows
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\check.ps1
# Linux, macOS (PowerShell 7)
pwsh scripts/check.ps1
```

버전 검사 → `cargo fmt --check` → `cargo clippy -D warnings` → `cargo test`(문서 시험과 이 README의 예 포함) → `cargo rustdoc -D warnings`(풀리지 않는 문서 링크) → 문서 시험 한 번 더(컴파일 실패의 오류 코드 비교)를 차례로 돌리고, 모두 통과하면 끝 코드 0이다. 설계 결정은 [docs/adr/](docs/adr/README.md)에 있다.

## 라이선스

다음 두 라이선스 가운데 원하는 것을 골라 쓸 수 있다.

- Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE) 또는 <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT 라이선스 ([LICENSE-MIT](LICENSE-MIT) 또는 <https://opensource.org/licenses/MIT>)

## 기여

따로 분명히 밝히지 않는 한, Apache-2.0 라이선스에 정의된 대로 이 저장소에 포함해 달라고 일부러 제출한 기여는 다른 조건 없이 위와 같이 이중으로 라이선스된다.
