//! 커밋된 도메인 이벤트의 모양과, 발행 → 배달의 포트.
//!
//! - [`Publish`]: 미디에이터(또는 커밋 단위)가 커밋된 이벤트를 넘기는 곳. 기다리지 않는다.
//! - [`Fanout`]: 이벤트 하나를 선언된 처리기 모두에게. [`mediator!`](crate::mediator!)가 펼친다.
//! - [`Outbox`] + [`relay_outbox`]: 커밋과 같은 단위에 쓴 이벤트를 꺼내 배달(최소 한 번).
//!
//! 배달 작업(큐에서 꺼내 `Fanout`을 부르는 task)은 런타임이 필요해 조립 층에 둔다.

use std::any::type_name;
use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::BoxFuture;

/// 이미 커밋된 일을 알리는 도메인 이벤트. 처리기는 0개 이상.
///
/// `Send + Sync + 'static`인 모든 타입이 이벤트가 될 수 있다(일괄 구현). 도메인 이벤트 타입은
/// 도메인 크레이트에 있고 도메인은 이 크레이트를 모르므로, 표시 트레이트를 따로 구현하게 하면
/// 고아 규칙에 걸린다. 이벤트로 쓴다는 선언은 [`mediator!`](crate::mediator!)의 `event` 줄이다.
pub trait Event: Send + Sync + 'static {}

impl<T: Send + Sync + 'static> Event for T {}

/// 이벤트가 없는 Command의 이벤트 타입. 값이 없는 enum이라 `Vec<NoEvents>`는 늘 비어 있다.
///
/// `events after_commit;` 모드에서는 이벤트가 없는 Command도 발행 포트를 요구한다. 아무것도 하지 않는
/// `Publish<NoEvents, Ctx>` 구현을 컨테이너에 `dyn Publish<NoEvents, Ctx>`로 등록한다(불리지 않는다).
///
/// `events outbox;` 모드 미디에이터는 모든 Command가 이것을 쓰도록 컴파일 시점에 검사한다.
/// 그 앱은 커밋 단위(아웃박스 행, 액터 틱)가 이벤트를 넘기므로 미디에이터와 이중 발행할 수 없다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoEvents {}

/// 이벤트를 일으킨 맥락: 그 요청의 맥락(앱 타입)과 요청 이름.
///
/// `Debug`는 앱의 맥락도 그 타입의 `Debug`로 찍는다([`Envelope`]도 같다). 비밀을 담으면 그 타입의
/// `Debug`에서 가린다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventCx<Ctx> {
    context: Ctx,
    cause: Cow<'static, str>,
}

impl<Ctx> EventCx<Ctx> {
    /// 미디에이터·커밋 단위·시험이 만든다. `cause`는 [`Request::NAME`](crate::Request::NAME)이거나,
    /// 아웃박스에 저장했다가 읽은 이름(`String`)이다.
    pub fn new(context: Ctx, cause: impl Into<Cow<'static, str>>) -> Self {
        Self {
            context,
            cause: cause.into(),
        }
    }

    /// 이벤트를 일으킨 요청의 맥락. 이어지는 흐름이 이것을 보고 하위 요청의 맥락을 만든다.
    pub fn context(&self) -> &Ctx {
        &self.context
    }

    /// 이벤트를 일으킨 요청 이름([`Request::NAME`](crate::Request::NAME)).
    pub fn cause(&self) -> &str {
        &self.cause
    }
}

/// 발행·배달 단위: 이벤트와 그 맥락. [`Envelope::new`]로 만든다.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Envelope<E, Ctx> {
    /// 커밋된 이벤트.
    pub event: E,
    /// 일으킨 맥락.
    pub cx: EventCx<Ctx>,
}

impl<E, Ctx> Envelope<E, Ctx> {
    /// 이벤트를 맥락과 함께 싼다.
    pub fn new(event: E, cx: EventCx<Ctx>) -> Self {
        Self { event, cx }
    }
}

/// 한 요청의 이벤트들을 그 맥락과 함께 싼다. 미디에이터 매크로만 쓴다.
#[doc(hidden)]
pub fn envelopes<E, Ctx: Clone>(events: Vec<E>, cx: &EventCx<Ctx>) -> Vec<Envelope<E, Ctx>> {
    events
        .into_iter()
        .map(|event| Envelope::new(event, cx.clone()))
        .collect()
}

/// 도메인 이벤트 처리기. `Ctx`·`Err`는 앱의 요청 맥락·오류 타입.
pub trait On<E: Event, Ctx, Err>: Send + Sync + 'static {
    /// 이미 커밋된 일에 반응한다. 실패는 기록되고 Command의 답을 바꾸지 않는다. 오류의 `Display`를 그대로
    /// 기록하므로 그 문구에 비밀이나 이벤트에 든 값을 넣지 않는다.
    ///
    /// 아웃박스로 배달하면 같은 이벤트가 두 번 올 수 있으므로 멱등하게 쓴다. 아웃박스의 순번은 여기로 오지
    /// 않으니, 무엇이 이미 반영됐는지 가릴 값(애그리거트의 버전 등)을 이벤트에 싣는다.
    fn on<'a>(&'a self, event: &'a E, cx: &'a EventCx<Ctx>) -> BoxFuture<'a, Result<(), Err>>;
}

/// 커밋된 이벤트를 배달 쪽으로 넘기는 포트.
///
/// `events after_commit;` 모드에서 미디에이터가 모든 단계가 `Ok`로 끝난 뒤 부른다. 아웃박스 모드에서는
/// 미디에이터가 부르지 않는다. 여러 Command를 묶어 커밋하는 앱(액터)이 아웃박스 행 대신 커밋 뒤에 직접
/// 부를 수 있다.
///
/// `await`가 없다: 넘기는 길에 미래값이 버려질 틈을 두지 않기 위해서다. 구현은 큐에 넣고 바로 돌아온다.
/// 큐가 차면 기다릴 수 없으므로 버리고 개수를 기록한다. 요청마다 불리므로 여러 스레드가 동시에 부를 수 있고,
/// 서로 다른 요청의 이벤트끼리는 커밋한 순서와 다르게 올 수 있다.
///
/// panic하지 않게 구현한다(오염된 잠금도 풀어 쓴다). 이미 커밋된 뒤라, 여기서 panic하면 이벤트가 기록 없이
/// 사라지고 부른 쪽은 Command가 실패한 줄 안다.
pub trait Publish<E: Event, Ctx>: Send + Sync {
    /// 한 Command가 낸 이벤트를 낸 순서대로 넘긴다. 비어 있으면 부르지 않는다.
    fn publish(&self, events: Vec<Envelope<E, Ctx>>);
}

/// 이벤트 하나를 선언된 처리기 모두에게 차례로 보낸다. [`mediator!`](crate::mediator!)가
/// `event` 줄마다 컨테이너에 구현을 펼친다. 직접 구현하지 않는다.
pub trait Fanout<E: Event, Ctx>: Send + Sync {
    /// 처리기 하나가 `Err`를 돌려줘도 다음 처리기로 간다(실패는 기록). 실패한 처리기는 결과에 남는다.
    /// 처리기의 panic은 잡지 않는다: 뒤 처리기가 불리지 않고 기록도 결과도 없다. 이 미래값이 버려져도 같다.
    /// 배달 작업은 이벤트 하나를 task 하나로 돌려 panic이 작업을 멈추지 않게 하고, 그 task가 끝나기를 기다린 뒤
    /// 다음으로 간다(순서를 지킨다). 아웃박스 모드에서는 [`relay_outbox`] 부름 하나가 그 단위다.
    fn fanout<'a>(&'a self, envelope: &'a Envelope<E, Ctx>) -> BoxFuture<'a, Delivery>;
}

/// 이벤트 하나를 처리기들에 보낸 결과: 실패한 처리기의 이름.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Delivery {
    failed: Vec<&'static str>,
}

impl Delivery {
    /// 모든 처리기가 `Ok`였나.
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty()
    }

    /// 실패한 처리기의 타입 이름(`std::any::type_name`), 부른 차례대로. 사람이 읽는 값이다: 컴파일러 버전에
    /// 따라 달라질 수 있으니 비교하거나 저장하지 않는다.
    pub fn failed(&self) -> &[&'static str] {
        &self.failed
    }
}

/// 처리기 `H`의 실패를 기록하고 결과에 남긴다. 미디에이터 매크로만 쓴다.
#[doc(hidden)]
pub fn handler_failed<H, E, Ctx>(
    delivery: &mut Delivery,
    envelope: &Envelope<E, Ctx>,
    error: &dyn fmt::Display,
) {
    let handler = type_name::<H>();
    tracing::warn!(
        handler,
        event = type_name::<E>(),
        cause = envelope.cx.cause(),
        %error,
        "event handler failed",
    );
    delivery.failed.push(handler);
}

/// 아웃박스에서 꺼낸 한 줄: 순번과 봉투.
pub type OutboxRow<E, Ctx> = (u64, Envelope<E, Ctx>);

/// [`Outbox::pending`]의 반환 타입: 꺼낸 줄들, 또는 저장소 오류.
pub type PendingRows<'a, E, Ctx, Err> = BoxFuture<'a, Result<Vec<OutboxRow<E, Ctx>>, Err>>;

/// 커밋과 같은 단위(트랜잭션)에 쓴 이벤트를 배달 쪽이 꺼내 가는 포트(트랜잭셔널 아웃박스).
///
/// [`relay_outbox`]는 배달한 줄을 낱낱이 알리지 않고 마지막 순번 하나로 표시한다. 그래서 내준 줄보다
/// 앞 순번이 나중에 나타나면 안 된다. DB 시퀀스는 커밋 전에 번호를 매기므로, 앞 번호를 받은 트랜잭션이
/// 뒤 번호보다 늦게 커밋할 수 있다. 구현이 다음 가운데 하나로 막는다: 번호를 매기고 커밋할 때까지 한
/// 번에 한 트랜잭션만 쓰게 하거나, 아직 끝나지 않은 트랜잭션의 앞 순번이 있으면 그 뒤를 내주지 않는다.
///
/// 처리기가 받을 것은 모두 행에 저장한다: 이벤트, 앱의 맥락, 요청 이름. 요청 이름([`EventCx::cause`])은
/// 글자로 저장하고, 읽은 `String`을 그대로 [`EventCx::new`]에 넘긴다:
///
/// ```
/// use mediator::{Envelope, EventCx, OutboxRow};
///
/// struct Opened(u32);
///
/// /// 아웃박스 표에서 읽은 한 행.
/// struct Row {
///     seq: u64,
///     account: u32,
///     cause: String,
/// }
///
/// fn restore(row: Row) -> OutboxRow<Opened, ()> {
///     (row.seq, Envelope::new(Opened(row.account), EventCx::new((), row.cause)))
/// }
///
/// let (seq, envelope) = restore(Row { seq: 1, account: 7, cause: "acct.open".into() });
/// assert_eq!((seq, envelope.event.0, envelope.cx.cause()), (1, 7, "acct.open"));
/// ```
pub trait Outbox<E: Event, Ctx>: Send + Sync {
    /// 저장소 오류.
    type Error: fmt::Display + Send;

    /// 아직 배달 표시를 하지 않은 이벤트를 순번 차례로 `max`개까지. 내준 줄보다 앞 순번은 그 뒤에
    /// 새로 나타나지 않아야 한다(나타나면 배달되지 않은 채 표시되어 잃는다).
    ///
    /// 되살릴 수 없는 행(이벤트의 모양이 바뀐 뒤 남은 옛 행 등)을 만나면 그 앞까지만 내주고, 그 행이 맨 앞이면
    /// `Err`를 돌려준다. 건너뛰고 뒤를 내주면 그 행도 배달된 것으로 표시되어 잃는다. 건너뛰려면 먼저 다른 곳에
    /// 옮겨 적고 기록한다.
    fn pending(&self, max: usize) -> PendingRows<'_, E, Ctx, Self::Error>;

    /// 이 이벤트 타입 `E`의 줄을 순번 `up_to`까지 배달했다고 표시한다. 여러 이벤트 타입이 한 표와 순번을
    /// 함께 쓰면 다른 타입의 줄은 표시하지 않는다(표시하면 배달되지 않은 채 잃는다). 이미 더 뒤까지
    /// 표시했으면 그대로 둔다.
    fn mark_delivered(&self, up_to: u64) -> BoxFuture<'_, Result<(), Self::Error>>;
}

/// 아웃박스에서 한 묶음을 꺼내 차례로 배달하고 표시한다. 모든 처리기가 `Ok`로 답한 이벤트 개수를 돌려준다.
///
/// 배달은 최소 한 번이다. 이미 받은 처리기도 같은 이벤트를 다시 받을 수 있다.
///
/// - 처리기가 `Err`: 그 이벤트에서 멈추고 앞까지만 표시한다(`warn`). 다음 부름이 그 이벤트부터 다시 보낸다.
///   늘 실패하는 이벤트는 뒤를 막으니, 처리기는 다시 해도 안 될 실패를 기록하고 `Ok`로 넘긴다.
/// - 처리기가 panic하거나, 이 미래값이 버려지거나, 프로세스가 죽음: 표시는 묶음 끝에 한 번 하므로 묶음 전체를
///   다음에 처음부터 다시 보낸다. 늘 panic하는 이벤트가 있으면 앞 이벤트도 부를 때마다 다시 가므로, `max`를
///   1로 불러 하나씩 표시하거나 그 처리기 안에서 panic을 `Err`로 바꾼다.
/// - [`Outbox::pending`]이 `Err`: 아무것도 배달하지 않고 그 오류를 돌려준다.
/// - [`Outbox::mark_delivered`]가 `Err`: 이미 배달했지만 그 오류를 돌려준다. 표시되지 않은 줄은 다시 간다.
///
/// 저장소 오류는 여기서 기록하지 않는다. 부르는 쪽이 기록한다.
///
/// 부르는 쪽(조립 층의 배달 작업)이 지킬 것:
///
/// - 부름마다 task 하나로 돌리고, 그 task가 끝나기를 기다린 뒤 다음을 부른다. 처리기의 panic은 부른 쪽까지
///   올라오므로, 배달 작업의 반복 안에서 바로 `await`하면 panic 한 번에 배달이 멈춘다. panic은 여기서 기록하지
///   않으니 task의 결과를 보고 기록한다.
/// - `max`는 1 이상이다. 0이면 아무것도 배달하지 못한다.
/// - 같은 아웃박스와 이벤트 타입으로는 한 번에 하나만 부른다. 겹쳐 부르면 이벤트가 두 번 가고 순서가 섞인다.
/// - 새 이벤트의 깨움만 기다리지 않고 주기로도 부른다. `max`보다 작은 답은 아웃박스가 비었다는 뜻이 아니다:
///   실패한 이벤트에서 멈췄거나(`warn`이 남는다), [`Outbox::pending`]이 아직 내줄 수 없는 줄이나 되살릴 수 없는
///   줄 앞까지만 내줬을 수 있다(여기서는 기록이 없다).
pub async fn relay_outbox<E, Ctx, O, F>(
    outbox: &O,
    fanout: &F,
    max: usize,
) -> Result<usize, O::Error>
where
    E: Event,
    O: Outbox<E, Ctx> + ?Sized,
    F: Fanout<E, Ctx> + ?Sized,
{
    let pending = outbox.pending(max).await?;
    let mut delivered = 0;
    let mut up_to = None;
    for (seq, envelope) in &pending {
        let delivery = fanout.fanout(envelope).await;
        if !delivery.is_complete() {
            tracing::warn!(
                seq,
                cause = envelope.cx.cause(),
                failed = ?delivery.failed(),
                "event left pending; the next relay retries it"
            );
            break;
        }
        up_to = Some(*seq);
        delivered += 1;
    }
    if let Some(up_to) = up_to {
        outbox.mark_delivered(up_to).await?;
    }
    Ok(delivered)
}

/// 처리기가 돌려준 이벤트를 파이프라인이 끝날 때까지 잡아 두는 자리. 미디에이터 매크로만 쓴다.
///
/// 시작한 단계가 모두 `Ok`로 끝났을 때만 내준다. 통과한 것을 세므로, 단계가 `Err`든, 버려졌든, 흘렸든
/// (`mem::forget`), panic했든 바깥 단계가 그것을 `Ok`로 바꿔 답해도 내주지 않는다. 내주지 못한 이벤트는
/// 이 값이 버려질 때 개수를 `warn`으로 남긴다(커밋된 이벤트가 소리 없이 사라지지 않게).
#[doc(hidden)]
pub struct Held<E> {
    request: &'static str,
    events: Mutex<Vec<E>>,
    /// 시작했고 아직 `Ok`로 끝나지 않은 단계 수.
    unfinished: AtomicUsize,
}

impl<E> Held<E> {
    #[doc(hidden)]
    pub fn new(request: &'static str) -> Self {
        Self {
            request,
            events: Mutex::new(Vec::new()),
            unfinished: AtomicUsize::new(0),
        }
    }

    #[doc(hidden)]
    pub fn hold(&self, events: Vec<E>) {
        *self.events.lock().unwrap_or_else(PoisonError::into_inner) = events;
    }

    /// 단계 하나를 부르기 전에 부른다.
    #[doc(hidden)]
    pub fn stage_started(&self) {
        self.unfinished.fetch_add(1, Ordering::SeqCst);
    }

    /// 단계 하나가 `Ok`로 끝난 뒤에 부른다.
    #[doc(hidden)]
    pub fn stage_passed(&self) {
        self.unfinished.fetch_sub(1, Ordering::SeqCst);
    }

    /// 파이프라인이 `Ok`로 끝난 뒤 발행할 이벤트. 끝나지 못한 단계가 있으면 비어 있다.
    #[doc(hidden)]
    pub fn publishable(&self) -> Vec<E> {
        if self.unfinished.load(Ordering::SeqCst) > 0 {
            return Vec::new();
        }
        std::mem::take(&mut *self.events.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl<E> Drop for Held<E> {
    fn drop(&mut self) {
        let events = self
            .events
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if !events.is_empty() {
            tracing::warn!(
                request = self.request,
                dropped = events.len(),
                "events returned by the handler were not published: a pipeline stage failed or the request was dropped"
            );
        }
    }
}
