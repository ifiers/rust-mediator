//! 응용 계층 공유 커널.
//!
//! - 유스케이스의 모양: [`Request`], [`Command`], [`Query`], [`Kind`], [`Event`], [`NoEvents`]
//! - 처리기: [`HandleCommand`], [`HandleQuery`], [`On`]. 받는 것은 [`RequestCx`]·[`EventCx`], Command의 답은
//!   [`Committed`]를 담은 [`CommandResult`], 미래값은 [`BoxFuture`]
//! - 부르는 쪽이 아는 것: [`Dispatch`]
//! - 파이프라인: [`Behavior`], [`Next`], [`TracingBehavior`], [`ValidateBehavior`]
//! - 발행·배달: [`Publish`], [`Envelope`], [`Fanout`], [`Delivery`], [`Outbox`], [`OutboxRow`], [`PendingRows`],
//!   [`relay_outbox`]
//! - 요청 맥락·오류: 앱이 `mediator!`의 `context`·`error` 줄로 정한다. 커널은 실어 나르기만 하고,
//!   신원·권한·오류 종류를 모른다. 커널이 아는 거절은 모양 검사의 [`Invalid`] 하나.
//! - 조립 지점 매크로: [`container!`](`di` crate의 것을 다시 내보낸다), [`mediator!`]
//!
//! 이 크레이트는 비동기 런타임(tokio 등)에 기대지 않는다. 미래값은 [`BoxFuture`]로 돌려주므로
//! 처리기를 아무 실행기로나 돌릴 수 있다(시험은 `pollster::block_on`). 배달 작업(task)은 조립 층이 만든다.

mod behavior;
#[cfg(doctest)]
mod compile_fail;
mod error;
mod events;
mod macros;
mod request;

use std::future::Future;
use std::pin::Pin;

pub use di::container;

pub use behavior::{Behavior, Next, TracingBehavior, ValidateBehavior};
pub use error::Invalid;
pub use events::{
    Delivery, Envelope, Event, EventCx, Fanout, NoEvents, On, Outbox, OutboxRow, PendingRows,
    Publish, relay_outbox,
};
pub use request::{
    Command, CommandResult, Committed, Dispatch, HandleCommand, HandleQuery, Kind, Query, Request,
    RequestCx,
};

/// 트레이트 객체로 쓸 수 있는 비동기 메서드의 반환 타입.
///
/// `async fn`이 든 트레이트는 Rust 1.100에서도 `dyn`으로 쓸 수 없어서(E0038) 포트·처리기 메서드는
/// 이 타입을 돌려준다. 몸은 `Box::pin(async move { ... })`로 쓴다.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 매크로가 펼친 코드가 쓰는 경로. `no_std` crate에는 `::std`가 없어 이 crate를 거친다. 직접 쓰지 않는다.
#[doc(hidden)]
pub mod __private {
    pub use di::Provide;
    pub use std::{boxed::Box, sync::Arc, vec::Vec};

    pub use crate::events::{Held, envelopes, handler_failed};
}

/// README의 예를 문서 시험으로 컴파일하고 돌린다.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
