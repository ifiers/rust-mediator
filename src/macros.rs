//! 조립 지점(composition root)에서 한 번씩 쓰는 선언 매크로 둘.
//!
//! - [`container!`](crate::container!): 컨테이너 구조체(비공개 필드)와 필드마다 꺼내기 impl을 펼친다.
//! - [`mediator!`](crate::mediator!): 요청 → 처리기, 이벤트 → 처리기들의 표에서 미디에이터를 펼친다.
//!
//! 둘 다 `macro_rules!`다. 오류가 펼친 코드 안을 가리키면 `cargo expand`(별도 설치)로 펼친 모양을 본다.

/// 컨테이너 구조체를 선언한다. 필드는 `Arc<타입>`이고 비공개라 선언한 모듈 밖에서 꺼낼 수 없다.
///
/// ```ignore
/// mediator::container! {
///     struct Container {
///         adjust_stock: AdjustStockHandler,      // 필드 타입은 Arc<AdjustStockHandler>
///         items: dyn ItemRepository,             // 필드 타입은 Arc<dyn ItemRepository>
///     }
/// }
/// ```
///
/// 미디에이터가 처리기·단계·발행 포트를 꺼낼 수 있게 필드마다 숨긴 꺼내기 트레이트를 구현한다.
/// 같은 타입을 두 번 적으면 impl이 겹쳐 컴파일 오류다. 처리기·어댑터는 꺼내기 트레이트를 쓰지
/// 않는다(생성자로 포트를 받는다).
#[macro_export]
macro_rules! container {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $( $(#[$field_meta:meta])* $field:ident : $service:ty ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $( $(#[$field_meta])* $field: $crate::__private::Arc<$service>, )*
        }

        $(
            impl $crate::__private::Provide<$service> for $name {
                fn provide(&self) -> $crate::__private::Arc<$service> {
                    $crate::__private::Arc::clone(&self.$field)
                }
            }
        )*
    };
}

/// 미디에이터를 선언한다. 선언 줄이 곧 유스케이스 목차다.
///
/// 머리 줄 뒤의 줄은 순서가 자유다. `context`·`error`는 반드시 한 번, `events`·`pipeline`은 많아야
/// 한 번(없으면 기본값). 커널에는 맥락·오류의 기본 타입이 없다.
///
/// ```ignore
/// mediator::mediator! {
///     pub mediator AppMediator for Container;
///     context RequestContext;        // 앱의 요청 맥락 타입(Clone + Send + Sync + 'static)
///     error AppError;                // 앱의 오류 타입(Display, 검증 단계를 쓰면 From<Invalid>)
///     events after_commit;           // 또는 outbox (기본 after_commit)
///     pipeline [TracingBehavior, ValidateBehavior];   // 바깥 → 안 (기본 []). 권한 단계는 앱이 끼운다
///     command AdjustStock => AdjustStockHandler;
///     query GetStock => GetStockHandler;
///     event InventoryEvent => [ProjectStockLevel, RaiseLowStockAlert];   // 선언 순서대로 부름
/// }
/// ```
///
/// 펼친 것:
/// - `struct AppMediator { root: Arc<Container>, context: RequestContext }`.
///   `AppMediator::new(root, context)`는 이 매크로를 부른 모듈 안에서만 부를 수 있다.
/// - `command`·`query` 줄마다 `impl Dispatch<R> for AppMediator`: 파이프라인 → 처리기. Command는
///   파이프라인이 `Ok`로 끝난 뒤 이벤트를 `Publish<E, Ctx>`(컨테이너에 등록한 발행 포트)에 넘긴다.
///   `events outbox;`면 넘기지 않고, 모든 Command의 이벤트 타입이 `NoEvents`인지 컴파일 시점에 본다.
/// - `event` 줄마다 `impl Fanout<E, Ctx> for Container`: 처리기를 선언 순서대로 await,
///   실패는 기록하고 다음으로. 배달 작업이 부른다.
/// - `AppMediator::CATALOG`: 선언된 Command·Query 이름 목록(시험·문서용).
///
/// 컴파일 시점에 잡히는 것:
/// - 선언하지 않은 요청을 `dispatch`: `AppMediator: Dispatch<R>` 없음.
/// - 처리기·단계·발행 포트를 컨테이너에 등록하지 않음: `Container: Provide<H>` 없음.
/// - 처리기가 그 요청·맥락·오류를 처리하지 않음, `command` 줄에 Query 타입: `HandleCommand<..>` 없음.
/// - 단계가 그 요청을 처리할 수 없음(예: 앱 권한 단계가 요구하는 트레이트가 없는 요청): `Behavior<..>` 없음.
/// - 아웃박스 모드에 이벤트를 내는 Command: `<C as Command>::Event == NoEvents` 아님.
/// - 같은 요청·이벤트를 두 줄에: impl 겹침. `context`·`error`·`events`·`pipeline` 두 번, `context`·`error`
///   없음: 매크로 오류.
///
/// Command가 내는 이벤트 타입의 `event` 줄이 없는 것은 여기서 잡히지 않는다. 배달하는 코드가
/// 컨테이너에 `Fanout<E, Ctx>`를 요구할 때 컴파일 오류가 된다.
///
/// 아웃박스 모드에 이벤트를 내는 Command를 올리면 컴파일되지 않는다:
///
/// ```compile_fail
/// use mediator::{BoxFuture, Command, CommandResult, Committed, HandleCommand, Request, RequestCx};
///
/// struct Ping;
/// impl Request for Ping {
///     type Output = ();
///     const NAME: &'static str = "test.ping";
/// }
/// impl Command for Ping {
///     type Event = u32; // NoEvents가 아니다
/// }
/// struct PingHandler;
/// impl HandleCommand<Ping, (), String> for PingHandler {
///     fn handle<'a>(
///         &'a self,
///         _: Ping,
///         _: &'a RequestCx<()>,
///     ) -> BoxFuture<'a, CommandResult<Ping, String>> {
///         Box::pin(async { Ok(Committed::new((), vec![1])) })
///     }
/// }
/// mediator::container! { struct Root { ping: PingHandler } }
/// mediator::mediator! {
///     mediator M for Root;
///     context ();
///     error String;
///     events outbox;
///     command Ping => PingHandler;
/// }
/// fn main() {}
/// ```
#[macro_export]
macro_rules! mediator {
    (
        $(#[$meta:meta])*
        $vis:vis mediator $name:ident for $root:ty;
        $($lines:tt)*
    ) => {
        $crate::__mediator_lines! {
            [$(#[$meta])*] [$vis] [$name] [$root]
            context [] error [] events [] pipeline []
            commands [] queries [] evs []
            rest [$($lines)*]
        }
    };
}

/// [`mediator!`](crate::mediator!)의 줄을 한 줄씩 읽어 모은다(순서 자유). 직접 쓰지 않는다.
#[doc(hidden)]
#[macro_export]
macro_rules! __mediator_lines {
    // command
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline $pipeline:tt
        commands [$($commands:tt)*] queries $queries:tt evs $evs:tt
        rest [command $command:ty => $handler:ty; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events $events pipeline $pipeline
            commands [$($commands)* ($command, $handler)] queries $queries evs $evs
            rest [$($rest)*]
        }
    };
    // query
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries [$($queries:tt)*] evs $evs:tt
        rest [query $query:ty => $handler:ty; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events $events pipeline $pipeline
            commands $commands queries [$($queries)* ($query, $handler)] evs $evs
            rest [$($rest)*]
        }
    };
    // event
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs [$($evs:tt)*]
        rest [event $event:ty => [$($handler:ty),* $(,)?]; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events $events pipeline $pipeline
            commands $commands queries $queries evs [$($evs)* ($event, [$($handler),*])]
            rest [$($rest)*]
        }
    };
    // context (한 번)
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context [] error $error:tt events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest [context $ctx:ty; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context [$ctx] error $error events $events pipeline $pipeline
            commands $commands queries $queries evs $evs
            rest [$($rest)*]
        }
    };
    // error (한 번)
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error [] events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest [error $err:ty; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error [$err] events $events pipeline $pipeline
            commands $commands queries $queries evs $evs
            rest [$($rest)*]
        }
    };
    // events (한 번)
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events [] pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest [events $mode:ident; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events [$mode] pipeline $pipeline
            commands $commands queries $queries evs $evs
            rest [$($rest)*]
        }
    };
    // pipeline (한 번)
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline []
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest [pipeline $stages:tt; $($rest:tt)*]
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events $events pipeline [$stages]
            commands $commands queries $queries evs $evs
            rest [$($rest)*]
        }
    };
    // 끝: 빠진 필수 줄
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context [] error $error:tt events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest []
    ) => {
        ::core::compile_error!(
            "mediator!: missing `context <type>;` line (the app's request context; the kernel has no default)"
        );
    };
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error [] events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest []
    ) => {
        ::core::compile_error!(
            "mediator!: missing `error <type>;` line (the app's error type; the kernel has no default)"
        );
    };
    // 끝: 기본값 채우기
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events [] pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest []
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events [after_commit] pipeline $pipeline
            commands $commands queries $queries evs $evs
            rest []
        }
    };
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline []
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest []
    ) => {
        $crate::__mediator_lines! {
            $meta $vis $name $root
            context $context error $error events $events pipeline [[]]
            commands $commands queries $queries evs $evs
            rest []
        }
    };
    (
        $meta:tt $vis:tt $name:tt $root:tt
        context $context:tt error $error:tt events $events:tt pipeline $pipeline:tt
        commands $commands:tt queries $queries:tt evs $evs:tt
        rest []
    ) => {
        $crate::__mediator_emit! {
            $meta $vis $name $root
            context $context error $error events $events pipeline $pipeline
            commands $commands queries $queries evs $evs
        }
    };
    // 그 밖: 모르는 줄, 또는 한 번만 쓰는 줄을 두 번
    ($meta:tt $vis:tt $name:tt $root:tt $($state:tt)*) => {
        ::core::compile_error!(
            "mediator!: unknown line, or `context`/`error`/`events`/`pipeline` given twice. \
             Lines: context T; error T; events after_commit|outbox; pipeline [..]; \
             command C => H; query Q => H; event E => [H, ..];"
        );
    };
}

/// 모은 줄로 미디에이터를 펼친다. 직접 쓰지 않는다.
#[doc(hidden)]
#[macro_export]
macro_rules! __mediator_emit {
    (
        [$($meta:tt)*] [$($vis:tt)*] [$name:ident] [$root:ty]
        context [$who:ty] error [$err:ty] events [$mode:ident] pipeline [$pipeline:tt]
        commands [$(($command:ty, $command_handler:ty))*]
        queries [$(($query:ty, $query_handler:ty))*]
        evs [$(($event:ty, [$($event_handler:ty),*]))*]
    ) => {
        $($meta)*
        $($vis)* struct $name {
            root: $crate::__private::Arc<$root>,
            context: $who,
        }

        impl ::core::clone::Clone for $name {
            fn clone(&self) -> Self {
                Self {
                    root: $crate::__private::Arc::clone(&self.root),
                    context: ::core::clone::Clone::clone(&self.context),
                }
            }
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                // 맥락은 앱 것이라 무엇이 비밀인지 모른다: 찍지 않는다.
                f.debug_struct(::core::stringify!($name)).finish_non_exhaustive()
            }
        }

        impl $name {
            /// 선언된 Command·Query의 종류와 이름.
            $($vis)* const CATALOG: &'static [($crate::Kind, &'static str)] = &[
                $( ($crate::Kind::Command, <$command as $crate::Request>::NAME), )*
                $( ($crate::Kind::Query, <$query as $crate::Request>::NAME), )*
            ];

            /// 요청(또는 연결) 하나마다 맥락을 묶어 만든다. `Arc` 복제 하나라 싸다.
            /// 이 매크로를 부른 모듈 밖에서는 부를 수 없다: 맥락을 묶는 곳을 조립 지점으로 한정한다.
            #[allow(dead_code)]
            fn new(root: $crate::__private::Arc<$root>, context: $who) -> Self {
                Self { root, context }
            }

            /// 묶인 요청 맥락.
            #[allow(dead_code)]
            $($vis)* fn context(&self) -> &$who {
                &self.context
            }
        }

        $(
            $crate::__mediator_command!(
                $mode, $name, $root, $who, $err, $pipeline, $command, $command_handler
            );
        )*

        $(
            impl $crate::Dispatch<$query> for $name {
                type Error = $err;

                fn dispatch(
                    &self,
                    request: $query,
                ) -> $crate::BoxFuture<
                    '_,
                    ::core::result::Result<<$query as $crate::Request>::Output, $err>,
                > {
                    ::std::boxed::Box::pin(async move {
                        let cx = $crate::RequestCx::<$who>::new(
                            ::core::clone::Clone::clone(&self.context),
                            <$query as $crate::Request>::NAME,
                            $crate::Kind::Query,
                        );
                        let cx = &cx;
                        let root: &$root = &self.root;
                        let handler = $crate::__private::Provide::<$query_handler>::provide(root);
                        let last = $crate::Next::new(move |request: $query| {
                            let fut: $crate::BoxFuture<'_, _> = ::std::boxed::Box::pin(async move {
                                <$query_handler as $crate::HandleQuery<$query, $who, $err>>::handle(
                                    &*handler, request, cx,
                                )
                                .await
                            });
                            fut
                        });
                        $crate::__pipeline!(root, cx, request, last, $query, $who, $err, $pipeline)
                    })
                }
            }
        )*

        $(
            impl $crate::Fanout<$event, $who> for $root {
                fn fanout<'a>(
                    &'a self,
                    envelope: &'a $crate::Envelope<$event, $who>,
                ) -> $crate::BoxFuture<'a, $crate::Delivery> {
                    ::std::boxed::Box::pin(async move {
                        let mut delivery = $crate::Delivery::default();
                        $(
                            let handler = $crate::__private::Provide::<$event_handler>::provide(self);
                            if let ::core::result::Result::Err(error) =
                                <$event_handler as $crate::On<$event, $who, $err>>::on(
                                    &*handler,
                                    &envelope.event,
                                    &envelope.cx,
                                )
                                .await
                            {
                                $crate::__private::tracing::warn!(
                                    handler = $crate::__private::type_name::<$event_handler>(),
                                    event = $crate::__private::type_name::<$event>(),
                                    cause = envelope.cx.cause(),
                                    %error,
                                    "event handler failed",
                                );
                                delivery.record_failure(
                                    $crate::__private::type_name::<$event_handler>(),
                                );
                            }
                        )*
                        let _ = envelope;
                        delivery
                    })
                }
            }
        )*
    };
}

/// Command 하나의 `Dispatch` impl. 직접 쓰지 않는다.
#[doc(hidden)]
#[macro_export]
macro_rules! __mediator_command {
    (
        $mode:ident, $name:ident, $root:ty, $who:ty, $err:ty, $pipeline:tt,
        $command:ty, $handler:ty
    ) => {
        $crate::__mediator_mode_check!($mode, $command);

        impl $crate::Dispatch<$command> for $name {
            type Error = $err;

            fn dispatch(
                &self,
                request: $command,
            ) -> $crate::BoxFuture<
                '_,
                ::core::result::Result<<$command as $crate::Request>::Output, $err>,
            > {
                ::std::boxed::Box::pin(async move {
                    let cx = $crate::RequestCx::<$who>::new(
                        ::core::clone::Clone::clone(&self.context),
                        <$command as $crate::Request>::NAME,
                        $crate::Kind::Command,
                    );
                    let cx = &cx;
                    let root: &$root = &self.root;
                    // 처리기가 커밋하고 돌려준 이벤트를 파이프라인이 끝날 때까지 여기 잡아 둔다.
                    let held = $crate::__private::Held::<<$command as $crate::Command>::Event>::new(
                        <$command as $crate::Request>::NAME,
                    );
                    let held = &held;
                    let handler = $crate::__private::Provide::<$handler>::provide(root);
                    let last = $crate::Next::<'_, $command, $err>::new(move |request: $command| {
                        let fut: $crate::BoxFuture<
                            '_,
                            ::core::result::Result<<$command as $crate::Request>::Output, $err>,
                        > = ::std::boxed::Box::pin(async move {
                            let committed =
                                <$handler as $crate::HandleCommand<$command, $who, $err>>::handle(
                                    &*handler, request, cx,
                                )
                                .await?;
                            let (output, events) = committed.into_parts();
                            held.hold(events);
                            ::core::result::Result::Ok(output)
                        });
                        fut
                    });
                    let output = $crate::__pipeline!(
                        root, cx, request, last, $command, $who, $err, $pipeline
                    )?;
                    // 가장 바깥 단계까지 Ok로 끝났다. 여기서부터 await가 없다: 넘기는 길에
                    // 미래값이 버려질 틈이 없다.
                    $crate::__mediator_publish!($mode, root, $who, $command, held.take(), cx);
                    ::core::result::Result::Ok(output)
                })
            }
        }
    };
}

/// 발행 모드마다 Command가 지켜야 할 것. 직접 쓰지 않는다.
#[doc(hidden)]
#[macro_export]
macro_rules! __mediator_mode_check {
    (after_commit, $command:ty) => {};
    (outbox, $command:ty) => {
        const _: fn() = {
            fn outbox_mode_command_must_use_no_events<
                C: $crate::Command<Event = $crate::NoEvents>,
            >() {
            }
            outbox_mode_command_must_use_no_events::<$command>
        };
    };
}

/// 파이프라인이 끝난 뒤 이벤트를 넘긴다. 직접 쓰지 않는다.
#[doc(hidden)]
#[macro_export]
macro_rules! __mediator_publish {
    (after_commit, $root:expr, $who:ty, $command:ty, $events:expr, $cx:expr) => {{
        let events = $events;
        if !events.is_empty() {
            let event_cx = $cx.event_cx();
            let envelopes = events
                .into_iter()
                .map(|event| $crate::Envelope::new(event, ::core::clone::Clone::clone(&event_cx)))
                .collect();
            let publish = $crate::__private::Provide::<
                dyn $crate::Publish<<$command as $crate::Command>::Event, $who>,
            >::provide($root);
            publish.publish(envelopes);
        }
    }};
    (outbox, $root:expr, $who:ty, $command:ty, $events:expr, $cx:expr) => {{
        // 아웃박스 모드: 이벤트 타입이 NoEvents라 늘 비어 있다. 커밋 단위가 넘긴다.
        let _: ::std::vec::Vec<$crate::NoEvents> = $events;
    }};
}

/// 파이프라인 단계를 바깥부터 감고 끝까지 `await`한 값(답)이 되는 식. `async` 블록 안에서만 쓴다.
///
/// - 단계 목록을 `[..]` 토큰 하나로 받는다(요청 반복 안에서 단계 반복을 펼칠 수 없어서).
/// - 단계를 꺼내고, `next`를 만들고, `await`하는 것을 한 블록에 둔다. [`Next`](crate::Next)는 수명에
///   불변이라, 블록 밖에서 만든 `next`는 블록 안에서 빌린 단계와 수명을 맞출 수 없다.
#[doc(hidden)]
#[macro_export]
macro_rules! __pipeline {
    ($root:expr, $cx:expr, $request:expr, $last:expr, $req:ty, $who:ty, $err:ty, []) => {
        $last.run($request).await
    };
    (
        $root:expr, $cx:expr, $request:expr, $last:expr, $req:ty, $who:ty, $err:ty,
        [$first:ty $(, $rest:ty)* $(,)?]
    ) => {{
        let behavior = $crate::__private::Provide::<$first>::provide($root);
        let next = $crate::Next::new(move |request: $req| {
            let fut: $crate::BoxFuture<'_, _> = ::std::boxed::Box::pin(async move {
                $crate::__pipeline!($root, $cx, request, $last, $req, $who, $err, [$($rest),*])
            });
            fut
        });
        <$first as $crate::Behavior<$req, $who, $err>>::around(&*behavior, $request, $cx, next).await
    }};
}
