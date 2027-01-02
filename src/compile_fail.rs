//! `mediator!`가 컴파일 시점에 막는 것의 문서 시험. 사례마다 아래 준비 코드에 한 곳만 틀리게 적는다.
//!
//! 오류 코드는 `scripts/check.ps1`의 마지막 단계가 비교한다. 매크로가 `compile_error!`로 막는 것은
//! 오류 코드가 없어 컴파일 실패만 본다.

/// 이름, 여는 울타리의 말, 컨테이너 필드, `mediator!`의 줄, `main`의 몸.
macro_rules! case {
    ($(#[$doc:meta])* $name:ident, $fence:literal, [$($fields:tt)*], [$($lines:tt)*], $body:literal) => {
        $(#[$doc])*
        ///
        #[doc = concat!("```", $fence, "
use std::sync::Arc;
use mediator::{
    Behavior, BoxFuture, Command, CommandResult, Committed, Dispatch, HandleCommand,
    HandleQuery, NoEvents, Publish, Query, Request, RequestCx, Next,
};

pub struct Add;
impl Request for Add { type Output = (); const NAME: &'static str = \"test.add\"; }
impl Command for Add { type Event = u32; }

pub struct Reset;
impl Request for Reset { type Output = (); const NAME: &'static str = \"test.reset\"; }
impl Command for Reset { type Event = NoEvents; }

pub struct Count;
impl Request for Count { type Output = (); const NAME: &'static str = \"test.count\"; }
impl Query for Count {}

pub struct Handler;
impl HandleCommand<Add, (), String> for Handler {
    fn handle<'a>(&'a self, _: Add, _: &'a RequestCx<()>) -> BoxFuture<'a, CommandResult<Add, String>> {
        Box::pin(async { Ok(Committed::new((), vec![1])) })
    }
}
impl HandleCommand<Reset, (), String> for Handler {
    fn handle<'a>(&'a self, _: Reset, _: &'a RequestCx<()>) -> BoxFuture<'a, CommandResult<Reset, String>> {
        Box::pin(async { Ok(Committed::done(())) })
    }
}
impl HandleQuery<Count, (), String> for Handler {
    fn handle<'a>(&'a self, _: Count, _: &'a RequestCx<()>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

impl mediator::On<u32, (), String> for Handler {
    fn on<'a>(&'a self, _: &'a u32, _: &'a mediator::EventCx<()>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

// 권한을 적은 요청만 받는 단계. Count는 적지 않았다.
pub trait Policy {}
impl Policy for Add {}
impl Policy for Reset {}
pub struct PolicyStage;
impl<R: Request + Policy> Behavior<R, (), String> for PolicyStage {
    fn around<'a>(&'a self, request: R, _: &'a RequestCx<()>, next: Next<'a, R, String>) -> BoxFuture<'a, Result<R::Output, String>> {
        next.run(request)
    }
}

mod composition {
use super::*;
mediator::container! { pub struct Root { ", stringify!($($fields)*), " } }
mediator::mediator! { pub mediator App for Root; ", stringify!($($lines)*), " }
}
use composition::{App, Root};

fn run(app: &App, root: Arc<Root>) { ", $body, " }
fn main() {}
```")]
        struct $name;
    };
}

case!(
    /// 견줄 것: 이 모양은 컴파일된다. 이벤트가 없는 `Reset`도 기본 모드에서는 발행 포트를 등록한다.
    /// `event` 줄의 처리기는 없어도 된다.
    Valid, "",
    [handler: Handler, policy: PolicyStage, numbers: dyn Publish<u32, ()>, none: dyn Publish<NoEvents, ()>],
    [context (); error String; pipeline [PolicyStage]; command Add => Handler; command Reset => Handler; event u32 => [];],
    "let _ = (app.dispatch(Add), app.dispatch(Reset), mediator::Fanout::<u32, ()>::fanout(&*root, &mediator::Envelope::new(1, mediator::EventCx::new((), \"test.add\"))));"
);
case!(
    /// 선언하지 않은 요청을 보냄.
    UndeclaredRequest, "compile_fail,E0277",
    [handler: Handler, numbers: dyn Publish<u32, ()>, none: dyn Publish<NoEvents, ()>],
    [context (); error String; command Add => Handler; command Reset => Handler;],
    "let _ = app.dispatch(Count);"
);
case!(
    /// 처리기를 컨테이너에 등록하지 않음.
    UnregisteredHandler, "compile_fail,E0277",
    [policy: PolicyStage],
    [context (); error String; query Count => Handler;],
    ""
);
case!(
    /// 단계를 컨테이너에 등록하지 않음.
    UnregisteredStage, "compile_fail,E0277",
    [handler: Handler, none: dyn Publish<NoEvents, ()>],
    [context (); error String; pipeline [PolicyStage]; command Reset => Handler;],
    ""
);
case!(
    /// 발행 포트를 컨테이너에 등록하지 않음.
    UnregisteredPublish, "compile_fail,E0277",
    [handler: Handler],
    [context (); error String; command Add => Handler;],
    ""
);
case!(
    /// 처리기가 미디에이터의 오류 타입을 쓰지 않음.
    WrongErrorType, "compile_fail,E0277",
    [handler: Handler],
    [context (); error u8; query Count => Handler;],
    ""
);
case!(
    /// `command` 줄에 Query 타입.
    QueryOnCommandLine, "compile_fail,E0277",
    [handler: Handler],
    [context (); error String; command Count => Handler;],
    ""
);
case!(
    /// 단계가 그 요청을 처리할 수 없음(권한을 적지 않음).
    StageRejectsRequest, "compile_fail,E0277",
    [handler: Handler, policy: PolicyStage],
    [context (); error String; pipeline [PolicyStage]; query Count => Handler;],
    ""
);
case!(
    /// 아웃박스 모드에 이벤트를 내는 Command.
    EventInOutboxMode, "compile_fail,E0271",
    [handler: Handler],
    [context (); error String; events outbox; command Add => Handler;],
    ""
);
case!(
    /// 같은 요청을 두 줄에.
    SameRequestTwice, "compile_fail,E0119",
    [handler: Handler],
    [context (); error String; query Count => Handler; query Count => Handler;],
    ""
);
case!(
    /// `context` 줄이 없음.
    MissingContext, "compile_fail",
    [handler: Handler],
    [error String;],
    ""
);
case!(
    /// `error` 줄이 없음.
    MissingError, "compile_fail",
    [handler: Handler],
    [context ();],
    ""
);
case!(
    /// `mediator!`를 부른 모듈 밖에서 만듦.
    NewOutsideModule, "compile_fail,E0624",
    [handler: Handler],
    [context (); error String;],
    "let _ = App::new(root, ());"
);
case!(
    /// 같은 Command를 두 줄에.
    SameCommandTwice, "compile_fail,E0119",
    [handler: Handler, numbers: dyn Publish<u32, ()>],
    [context (); error String; command Add => Handler; command Add => Handler;],
    ""
);
case!(
    /// 컨테이너와 맥락이 같은 두 미디에이터에 같은 이벤트.
    SameEventInTwoMediators, "compile_fail,E0119",
    [handler: Handler],
    [context (); error String; event u32 => [];],
    "mediator::mediator! { mediator Other for Root; context (); error String; event u32 => []; }"
);
case!(
    /// 펼친 `Clone`과 겹치는 `derive`.
    DeriveClone, "compile_fail,E0119",
    [handler: Handler],
    [context (); error String;],
    "mediator::mediator! { #[derive(Clone)] mediator Other for Root; context (); error String; }"
);
case!(
    /// `event` 줄이 없는 이벤트를 배달.
    UndeclaredEvent, "compile_fail,E0277",
    [handler: Handler],
    [context (); error String;],
    "fn deliver<F: mediator::Fanout<u32, ()>>(_: &F) {} deliver(&*root);"
);
case!(
    /// 이벤트 처리기를 컨테이너에 등록하지 않음.
    UnregisteredEventHandler, "compile_fail,E0277",
    [policy: PolicyStage],
    [context (); error String; event u32 => [Handler];],
    ""
);
case!(
    /// 이벤트 처리기가 그 이벤트를 처리하지 않음.
    WrongEventHandler, "compile_fail,E0277",
    [handler: Handler],
    [context (); error String; event u8 => [Handler];],
    ""
);
case!(
    /// 이벤트가 없는 Command의 발행 포트를 등록하지 않음(기본 모드).
    UnregisteredNoEventsPublish, "compile_fail,E0277",
    [handler: Handler],
    [context (); error String; command Reset => Handler;],
    ""
);
case!(
    /// 처리기가 미디에이터의 맥락 타입을 쓰지 않음.
    WrongContextType, "compile_fail,E0277",
    [handler: Handler],
    [context u8; error String; query Count => Handler;],
    ""
);
case!(
    /// 같은 이벤트를 두 줄에.
    SameEventTwice, "compile_fail,E0119",
    [handler: Handler],
    [context (); error String; event u32 => []; event u32 => [];],
    ""
);
case!(
    /// `error` 줄을 두 번.
    ErrorTwice, "compile_fail",
    [handler: Handler],
    [context (); error String; error String;],
    ""
);
case!(
    /// `events` 줄을 두 번.
    EventsTwice, "compile_fail",
    [handler: Handler],
    [context (); error String; events outbox; events outbox;],
    ""
);
case!(
    /// `pipeline` 줄을 두 번.
    PipelineTwice, "compile_fail",
    [handler: Handler],
    [context (); error String; pipeline []; pipeline [];],
    ""
);
case!(
    /// `context` 줄을 두 번.
    ContextTwice, "compile_fail",
    [handler: Handler],
    [context (); context (); error String;],
    ""
);
case!(
    /// 모르는 발행 모드(오타).
    UnknownEventsMode, "compile_fail",
    [handler: Handler],
    [context (); error String; events after_comit;],
    ""
);
case!(
    /// `[..]`가 아닌 `pipeline` 줄.
    PipelineWithoutBrackets, "compile_fail",
    [policy: PolicyStage],
    [context (); error String; pipeline PolicyStage;],
    ""
);
