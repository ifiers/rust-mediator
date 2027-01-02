use crate::{BoxFuture, Event, EventCx, Invalid};

/// 요청 종류. 파이프라인 단계와 기록이 쓴다. 종류가 늘 수 있으므로 `match`에 `_` 가지를 둔다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// 상태를 바꾸는 요청. 처리기 하나, 애그리거트 하나.
    Command,
    /// 읽기만 하는 요청. 처리기 하나.
    Query,
}

impl Kind {
    /// 기록에 남기는 이름.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Query => "query",
        }
    }
}

/// 미디에이터로 보내는 요청(Command 또는 Query)의 공통 모양.
pub trait Request: Send + 'static {
    /// 처리기가 돌려주는 답.
    type Output: Send + 'static;
    /// 기록·카탈로그에 쓰는 이름. `<컨텍스트>.<동사_목적어>`, 예: `inventory.adjust_stock`.
    /// 이벤트를 일으킨 요청의 이름([`EventCx::cause`])으로도 쓰여 아웃박스에 저장될 수 있다. 서로 다른 요청의
    /// 이름이 같아도 컴파일되므로, 겹치지 않는지는 미디에이터의 `CATALOG`로 시험한다.
    const NAME: &'static str;

    /// 모양·크기만 본다(빈 값, 범위). 업무 규칙은 애그리거트가 본다.
    /// [`ValidateBehavior`](crate::ValidateBehavior)가 처리기보다 먼저 부른다. 그 단계를 `pipeline`에 넣지 않으면
    /// 불리지 않는다.
    fn validate(&self) -> Result<(), Invalid> {
        Ok(())
    }
}

/// 상태를 바꾸는 요청. 처리기는 정확히 하나이고 애그리거트 하나만 바꾼다.
pub trait Command: Request {
    /// 이 Command가 커밋 뒤에 내는 도메인 이벤트 타입(보통 컨텍스트의 이벤트 enum).
    /// 커밋 단위(아웃박스, 액터)가 이벤트를 직접 넘기는 앱은 [`NoEvents`](crate::NoEvents).
    type Event: Event;
}

/// 읽기만 하는 요청. 처리기는 정확히 하나이고 상태를 바꾸지 않는다.
pub trait Query: Request {}

/// Command 처리기가 저장을 마친 뒤 돌려주는 값: 답과, 발행할 도메인 이벤트.
///
/// 처리기는 이벤트를 직접 발행하지 않는다. 저장이 성공한 뒤에만 이 값을 만들어 돌려주고(커밋까지 하거나,
/// 커밋을 쥔 [트랜잭션 단계](crate::Behavior)에 맡긴다),
/// 미디에이터가 파이프라인이 `Ok`로 끝난 뒤에 발행 포트로 넘긴다(ADR 0002 결정 4).
#[derive(Debug)]
pub struct Committed<O, E> {
    output: O,
    events: Vec<E>,
}

impl<O, E> Committed<O, E> {
    /// 저장이 성공한 뒤에 만든다.
    pub fn new(output: O, events: Vec<E>) -> Self {
        Self { output, events }
    }

    /// 답과 이벤트로 나눈다(미디에이터가 쓴다).
    pub fn into_parts(self) -> (O, Vec<E>) {
        (self.output, self.events)
    }
}

impl<O> Committed<O, crate::NoEvents> {
    /// 이벤트를 커밋 단위(아웃박스, 액터)가 넘기는 Command의 답.
    pub fn done(output: O) -> Self {
        Self {
            output,
            events: Vec::new(),
        }
    }
}

/// 요청 하나의 맥락. 미디에이터가 만들어 파이프라인과 처리기에 넘긴다.
///
/// `Ctx`는 앱이 정하는 요청 맥락(`mediator!`의 `context` 줄)이다. 커널은 열어 보지 않는다.
/// 신원·상관 ID처럼 요청마다 다른 것은 앱이 여기에 담는다. `Debug`는 이 맥락도 그 타입의 `Debug`로
/// 찍으므로, 비밀을 담으면 그 타입의 `Debug`에서 가린다.
#[derive(Clone, Debug)]
pub struct RequestCx<Ctx> {
    context: Ctx,
    name: &'static str,
    kind: Kind,
}

impl<Ctx> RequestCx<Ctx> {
    /// 미디에이터와 시험이 만든다.
    pub fn new(context: Ctx, name: &'static str, kind: Kind) -> Self {
        Self {
            context,
            name,
            kind,
        }
    }

    /// 앱의 요청 맥락.
    pub fn context(&self) -> &Ctx {
        &self.context
    }

    /// [`Request::NAME`].
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Command인지 Query인지.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// 이 요청이 일으킨 이벤트의 맥락.
    pub fn event_cx(&self) -> EventCx<Ctx>
    where
        Ctx: Clone,
    {
        EventCx::new(self.context.clone(), self.name)
    }
}

/// Command 처리기가 돌려주는 값: 저장한 뒤의 답과 이벤트, 또는 오류.
pub type CommandResult<C, E> = Result<Committed<<C as Request>::Output, <C as Command>::Event>, E>;

/// Command 처리기. `Ctx`·`E`는 앱의 요청 맥락·오류 타입. 컨텍스트 크레이트의 처리기는 보통 둘 다
/// 제네릭으로 두고 앱을 모른다. `cx`를 쓰면 `Ctx: Sync`가, [`RequestCx::event_cx`]를 부르면 `Clone`이, 얻은
/// 맥락을 `await` 너머로 쥐면 `Send`가 필요하다([`BoxFuture`]가 `Send`라서):
///
/// ```
/// use mediator::{
///     BoxFuture, Command, CommandResult, Committed, EventCx, HandleCommand, Kind, NoEvents, Request,
///     RequestCx,
/// };
///
/// struct Open;
/// impl Request for Open {
///     type Output = ();
///     const NAME: &'static str = "acct.open";
/// }
/// impl Command for Open {
///     type Event = NoEvents;
/// }
///
/// /// 이 컨텍스트의 오류. 앱의 오류로는 `From`으로 바뀐다.
/// #[derive(Debug)]
/// struct StoreDown;
///
/// async fn save<Ctx>(cx: EventCx<Ctx>) -> Result<(), StoreDown> {
///     assert_eq!(cx.cause(), "acct.open");
///     Ok(())
/// }
///
/// struct OpenHandler;
/// impl<Ctx, E> HandleCommand<Open, Ctx, E> for OpenHandler
/// where
///     Ctx: Clone + Send + Sync,
///     E: From<StoreDown>,
/// {
///     fn handle<'a>(
///         &'a self,
///         _: Open,
///         cx: &'a RequestCx<Ctx>,
///     ) -> BoxFuture<'a, CommandResult<Open, E>> {
///         Box::pin(async move {
///             save(cx.event_cx()).await?;
///             Ok(Committed::done(()))
///         })
///     }
/// }
///
/// let cx = RequestCx::new("app context", Open::NAME, Kind::Command);
/// let answer: CommandResult<Open, StoreDown> = pollster::block_on(OpenHandler.handle(Open, &cx));
/// assert!(answer.is_ok());
/// ```
pub trait HandleCommand<C: Command, Ctx, E>: Send + Sync + 'static {
    /// 애그리거트를 불러 바꾸고 저장한 뒤 [`Committed`]를 돌려준다. 커밋은 처리기가 하거나 트랜잭션 단계가
    /// 한다.
    fn handle<'a>(
        &'a self,
        command: C,
        cx: &'a RequestCx<Ctx>,
    ) -> BoxFuture<'a, CommandResult<C, E>>;
}

/// Query 처리기.
pub trait HandleQuery<Q: Query, Ctx, E>: Send + Sync + 'static {
    /// 읽기 포트만 써서 답한다.
    fn handle<'a>(
        &'a self,
        query: Q,
        cx: &'a RequestCx<Ctx>,
    ) -> BoxFuture<'a, Result<Q::Output, E>>;
}

/// 부르는 쪽(호스티드 서비스, 전송 어댑터, 조립 층 흐름)이 아는 유일한 것: 요청을 보내면 답이 온다.
///
/// [`mediator!`](crate::mediator!)가 선언한 요청마다 구현을 펼친다. 선언하지 않은 요청을 보내면
/// 컴파일 오류다. 부르는 쪽은 처리기·포트·어댑터 타입을 모른다.
pub trait Dispatch<R: Request>: Send + Sync {
    /// 앱의 오류 타입(`mediator!`의 `error` 줄).
    type Error;

    /// 파이프라인을 거쳐 처리기를 부른다. Command면 파이프라인이 `Ok`로 끝난 뒤 이벤트를 발행
    /// 포트에 넘기고 답한다(배달은 기다리지 않는다).
    ///
    /// Command의 `Err`는 저장되지 않았다는 뜻이 아닐 수 있다: 커밋한 뒤에 도는 단계가 실패했거나, 저장소의 커밋
    /// 답을 받지 못했을 수 있다([`Behavior`](crate::Behavior)). 다시 보내도 되는 Command는 멱등하게 만든다
    /// (ADR 0002 결정 9).
    fn dispatch(&self, request: R) -> BoxFuture<'_, Result<R::Output, Self::Error>>;
}
