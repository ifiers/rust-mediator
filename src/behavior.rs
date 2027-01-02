use std::fmt;
use std::time::Instant;

use tracing::Instrument;

use crate::{BoxFuture, Invalid, Request, RequestCx};

/// 파이프라인 단계. 모든 Command·Query가 처리기에 닿기 전에 선언 순서대로(바깥 → 안) 거친다.
///
/// 요청 타입 `R`마다 구현한다. [`mediator!`](crate::mediator!)는 선언한 요청마다 단계가 그 요청을
/// 처리하는지(`B: Behavior<R, Ctx, E>`) 컴파일 시점에 본다. 그래서 단계가 요청에 조건을 걸 수 있다.
/// 예: 앱·라이브러리의 권한 단계가 `R: 자기 권한 트레이트`를 걸면 권한을 적지 않은 요청은
/// 컴파일되지 않는다. `Ctx`·`E`는 앱의 요청 맥락·오류 타입.
///
/// 이 단계는 유스케이스 층이다: 프로토콜과 무관한 공통 관심사(검증, 권한, 트랜잭션, 추적·시간
/// 측정)를 맡는다. 프로토콜의 머리글·프레임을 보는 일(상관 ID 주고받기, 자격 증명 읽기)은 전송
/// 어댑터 쪽이 맡는다.
///
/// 미디에이터는 모든 단계가 `Ok`로 끝난 뒤에만 이벤트를 발행한다. 안쪽 단계가 실패하거나 끝나지 못했으면
/// 바깥 단계가 그것을 `Ok`로 바꿔 답해도 발행하지 않는다.
///
/// 커밋은 처리기가 스스로 하거나, 트랜잭션 단계가 처리기 뒤에 한다(되돌릴 수도 있다). 어느 쪽이든:
///
/// - 커밋하는 자리는 커밋하지 못했거나, 되돌렸거나, 커밋됐는지 모르면 반드시 `Err`를 돌려준다. 그러면 이벤트가
///   나가지 않는다. 스스로 `Ok`로 답하면 미디에이터는 커밋된 줄 알고, 저장되지 않은 일의 이벤트를 발행한다.
/// - `Err`가 저장되지 않았다는 뜻은 아니다. 저장소가 커밋한 뒤 답이 오기 전에 연결이 끊기면, 커밋하는 자리는
///   결과를 모른 채 `Err`를 돌려주고 저장은 남는다. 이때 이벤트는 나가지 않는다(처리기가 커밋하는 자리면 `warn`도
///   없다). 잃으면 안 되는 이벤트는 `events outbox;` 모드로 커밋과 함께 쓴다.
/// - 커밋하는 단계의 안쪽에서 다른 단계가 실패나 끝나지 않은 미래값을 `Ok`로 바꾸면, 커밋하는 단계는 그것을
///   모르고 커밋한다: 저장은 남고 이벤트만 나가지 않는다. 그렇게 바꾸는 단계는 커밋하는 단계의 바깥에 둔다.
/// - 커밋한 뒤에 도는 바깥 단계가 `Err`를 돌려주거나 끝나기 전에 버려지면 저장은 남고 이벤트만 나가지 않는다(개수는 `warn`).
///   그래서 커밋하는 자리 바깥에는 안쪽이 `Ok`로 끝난 뒤에 실패할 단계를 두지 않는다. 안쪽을 부르기 전에
///   거절하는 단계(검증, 권한)는 어디에 두어도 된다.
pub trait Behavior<R: Request, Ctx, E>: Send + Sync + 'static {
    /// 앞뒤로 할 일을 하고 `next.run(request)`로 다음 단계(마지막은 처리기)를 부른다.
    /// 부르지 않고 답하면(`Err`든 `Ok`든) 처리기에 닿지 않고 이벤트도 없다.
    fn around<'a>(
        &'a self,
        request: R,
        cx: &'a RequestCx<Ctx>,
        next: Next<'a, R, E>,
    ) -> BoxFuture<'a, Result<R::Output, E>>;
}

type NextFn<'a, R, E> =
    Box<dyn FnOnce(R) -> BoxFuture<'a, Result<<R as Request>::Output, E>> + Send + 'a>;

/// 파이프라인의 나머지(다음 단계들과 처리기).
///
/// 한 번만 부를 수 있다. 다시 시도하는 일은 단계가 아니라 [`Dispatch::dispatch`](crate::Dispatch::dispatch)를
/// 부르는 쪽이 한다.
pub struct Next<'a, R: Request, E> {
    run: NextFn<'a, R, E>,
}

impl<'a, R: Request, E> Next<'a, R, E> {
    /// 미디에이터 매크로와 시험이 만든다.
    pub fn new(run: impl FnOnce(R) -> BoxFuture<'a, Result<R::Output, E>> + Send + 'a) -> Self {
        Self { run: Box::new(run) }
    }

    /// 다음 단계를 부른다.
    pub fn run(self, request: R) -> BoxFuture<'a, Result<R::Output, E>> {
        (self.run)(request)
    }
}

/// [`Request::validate`]를 안쪽 단계와 처리기보다 먼저 부르고, 거절하면 안쪽을 부르지 않는다.
#[derive(Debug, Default)]
pub struct ValidateBehavior;

impl<R, Ctx, E> Behavior<R, Ctx, E> for ValidateBehavior
where
    R: Request,
    Ctx: Sync,
    E: From<Invalid> + Send + 'static,
{
    fn around<'a>(
        &'a self,
        request: R,
        _cx: &'a RequestCx<Ctx>,
        next: Next<'a, R, E>,
    ) -> BoxFuture<'a, Result<R::Output, E>> {
        Box::pin(async move {
            request.validate()?;
            next.run(request).await
        })
    }
}

/// 요청마다 `request` 스팬을 열고 걸린 시간과 결과를 기록한다. 요청 내용과 맥락은 남기지 않는다
/// (맥락은 앱 것이라 무엇이 비밀인지 커널이 모른다). 상관 ID는 바깥 미들웨어의 스팬에 있다.
/// 이 단계의 안쪽만 재고 기록한다: 바깥 단계가 쓴 시간과 거절은 보이지 않으므로 맨 바깥에 둔다. 이벤트의
/// 발행과 배달은 파이프라인 밖이라 걸린 시간에 들지 않는다.
///
/// 결과 줄은 파이프라인의 나머지가 답했을 때만 남는다. 미래값이 버려지거나(끊김, 바깥의 제한 시간) 안쪽이
/// panic하면 스팬만 열리고 결과 줄은 없다.
///
/// 실패하면 앱 오류의 `Display`를 그대로 기록한다. 그 문구에 비밀이나 요청에 든 값을 넣지 않는다.
///
/// 시간을 [`std::time::Instant`]로 재므로 그것을 지원하지 않는 타깃(`wasm32-unknown-unknown`)에서는 요청마다
/// panic한다. 거기서는 이 단계를 `pipeline`에 넣지 않는다.
#[derive(Debug, Default)]
pub struct TracingBehavior;

impl<R, Ctx, E> Behavior<R, Ctx, E> for TracingBehavior
where
    R: Request,
    Ctx: Sync,
    E: fmt::Display + Send + 'static,
{
    fn around<'a>(
        &'a self,
        request: R,
        cx: &'a RequestCx<Ctx>,
        next: Next<'a, R, E>,
    ) -> BoxFuture<'a, Result<R::Output, E>> {
        let name = cx.name();
        let span = tracing::info_span!("request", name, kind = cx.kind().as_str());
        Box::pin(
            async move {
                let started = Instant::now();
                let result = next.run(request).await;
                let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
                match &result {
                    Ok(_) => tracing::info!(elapsed_us, "request ok"),
                    // `warn` 이상만 켠 앱에서는 스팬이 꺼지므로 요청 이름을 줄에도 싣는다.
                    Err(error) => {
                        tracing::warn!(request = name, elapsed_us, %error, "request failed");
                    }
                }
                result
            }
            .instrument(span),
        )
    }
}
