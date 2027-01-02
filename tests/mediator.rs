//! 미디에이터 매크로를 앱이 쓰는 모양 그대로 써서, 순서·발행 보장을 tokio 없이 시험한다.
//!
//! - `bank`: 앱이 정한 맥락(`Caller`)·오류(`AppError`)·권한 단계(`PolicyBehavior`), `events after_commit`.
//! - `custom`: 다른 앱 신원(기기 + 허가)과 오류. 커널을 고치지 않고 `context`·`error` 줄로만 바꾼다.
//! - `recovery`: 안쪽 단계의 실패를 바깥 단계가 `Ok`로 바꾸는 파이프라인과, 기록 줄.
//! - `outbox`: `events outbox` 모드. 커밋 단위가 아웃박스에 쓰고 `relay_outbox`가 배달한다.
//!
//! 맥락·오류·권한 타입은 모두 시험(= 앱) 코드에 있다. 커널에는 없다.

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex, Once};

/// 일이 일어난 순서를 적는 공책. 시험마다 새로 만든다.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn push(&self, line: impl Into<String>) {
        self.0.lock().expect("log lock").push(line.into());
    }
    fn lines(&self) -> Vec<String> {
        self.0.lock().expect("log lock").clone()
    }
}

/// `tracing` 기록을 모으는 아주 작은 구독자. 스팬이 열리는 것도 `SPAN`을 붙여 적는다.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl Capture {
    /// `work`를 도는 동안 이 스레드의 기록을 모은다.
    ///
    /// `tracing`은 기록 지점을 처음 지날 때의 관심 여부를 프로세스 전체에 기억하고, 살아 있는 구독자가 하나면
    /// 그 스레드의 기본 구독자에게만 묻는다. 그래서 나란히 도는 다른 시험이 구독자 없이 그 지점을 먼저
    /// 지나면 여기에 모이지 않는다. 버리는 전역 구독자를 하나 두어 늘 관심이 있게 한다.
    fn during<T>(&self, work: impl FnOnce() -> T) -> T {
        static GLOBAL: Once = Once::new();
        GLOBAL.call_once(|| {
            tracing::subscriber::set_global_default(Capture::default()).expect("first global");
        });
        tracing::subscriber::with_default(self.clone(), work)
    }
    fn lines(&self) -> Vec<String> {
        self.0.lock().expect("capture lock").clone()
    }
}

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, "{}={:?} ", field.name(), value);
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let meta = span.metadata();
        let mut fields = Fields(format!(
            "SPAN {} {} {} ",
            meta.level(),
            meta.target(),
            meta.name()
        ));
        span.record(&mut fields);
        self.0.lock().expect("capture lock").push(fields.0);
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let meta = event.metadata();
        let mut fields = Fields(format!("{} {} ", meta.level(), meta.target()));
        event.record(&mut fields);
        self.0.lock().expect("capture lock").push(fields.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

mod bank {
    use std::fmt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use mediator::{
        Behavior, BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx,
        Fanout, HandleCommand, HandleQuery, Invalid, Kind, Next, On, Publish, Query, Request,
        RequestCx, ValidateBehavior,
    };

    use super::{Capture, Log};

    // ---- 앱이 정하는 것: 맥락, 오류, 권한 단계 ----

    /// 앱의 요청 맥락.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Caller {
        Anonymous,
        System,
    }

    /// 앱 오류.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum AppError {
        Invalid(String),
        Denied(String),
        Conflict(String),
        Internal(String),
    }
    impl fmt::Display for AppError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{self:?}")
        }
    }
    impl From<Invalid> for AppError {
        fn from(Invalid(why): Invalid) -> Self {
            Self::Invalid(why)
        }
    }

    /// 앱(또는 신원 라이브러리)이 정하는 권한 트레이트.
    pub trait Policy: Request {
        fn allow(&self, caller: &Caller) -> Result<(), String>;
    }

    /// 권한 단계. `R: Policy`를 걸어 두므로 권한을 적지 않은 요청은 컴파일되지 않는다.
    pub struct PolicyBehavior;
    impl<R: Policy> Behavior<R, Caller, AppError> for PolicyBehavior {
        fn around<'a>(
            &'a self,
            request: R,
            cx: &'a RequestCx<Caller>,
            next: Next<'a, R, AppError>,
        ) -> BoxFuture<'a, Result<R::Output, AppError>> {
            Box::pin(async move {
                request.allow(cx.context()).map_err(AppError::Denied)?;
                next.run(request).await
            })
        }
    }

    // ---- 요청과 이벤트 ----

    pub struct Deposit {
        pub amount: i64,
        pub fail_commit: bool,
    }
    impl Request for Deposit {
        type Output = i64;
        const NAME: &'static str = "test.deposit";
        fn validate(&self) -> Result<(), Invalid> {
            if self.amount <= 0 {
                return Err(Invalid("amount must be positive".into()));
            }
            Ok(())
        }
    }
    impl Policy for Deposit {
        fn allow(&self, caller: &Caller) -> Result<(), String> {
            match caller {
                Caller::System => Ok(()),
                _ if self.amount > 1_000 => Err("large deposits need the system".into()),
                _ => Ok(()),
            }
        }
    }
    impl Command for Deposit {
        type Event = Deposited;
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Deposited {
        pub amount: i64,
    }

    pub struct Balance;
    impl Request for Balance {
        type Output = i64;
        const NAME: &'static str = "test.balance";
    }
    impl Policy for Balance {
        fn allow(&self, _caller: &Caller) -> Result<(), String> {
            Ok(())
        }
    }
    impl Query for Balance {}

    // ---- 처리기 ----

    pub struct DepositHandler {
        log: Log,
    }
    impl HandleCommand<Deposit, Caller, AppError> for DepositHandler {
        fn handle<'a>(
            &'a self,
            command: Deposit,
            cx: &'a RequestCx<Caller>,
        ) -> BoxFuture<'a, CommandResult<Deposit, AppError>> {
            Box::pin(async move {
                self.log.push(format!("handler caller={:?}", cx.context()));
                if command.fail_commit {
                    self.log.push("commit failed");
                    return Err(AppError::Internal("store unavailable".into()));
                }
                self.log.push("commit");
                Ok(Committed::new(
                    command.amount,
                    vec![Deposited {
                        amount: command.amount,
                    }],
                ))
            })
        }
    }

    pub struct BalanceHandler {
        log: Log,
    }
    impl HandleQuery<Balance, Caller, AppError> for BalanceHandler {
        fn handle<'a>(
            &'a self,
            _query: Balance,
            _cx: &'a RequestCx<Caller>,
        ) -> BoxFuture<'a, Result<i64, AppError>> {
            Box::pin(async move {
                self.log.push("query");
                Ok(42)
            })
        }
    }

    pub struct FirstListener {
        log: Log,
    }
    impl On<Deposited, Caller, AppError> for FirstListener {
        fn on<'a>(
            &'a self,
            event: &'a Deposited,
            cx: &'a EventCx<Caller>,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.log.push(format!(
                    "first sees {} by {:?} via {}",
                    event.amount,
                    cx.context(),
                    cx.cause()
                ));
                Ok(())
            })
        }
    }

    /// 실패하는 이벤트 처리기. 뒤 처리기에 영향이 없어야 한다.
    pub struct FailingListener {
        log: Log,
    }
    impl On<Deposited, Caller, AppError> for FailingListener {
        fn on<'a>(
            &'a self,
            _: &'a Deposited,
            _: &'a EventCx<Caller>,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.log.push("failing listener");
                Err(AppError::Internal("listener broke".into()))
            })
        }
    }

    pub struct SecondListener {
        log: Log,
    }
    impl On<Deposited, Caller, AppError> for SecondListener {
        fn on<'a>(
            &'a self,
            event: &'a Deposited,
            _: &'a EventCx<Caller>,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.log.push(format!("second sees {}", event.amount));
                Ok(())
            })
        }
    }

    /// 파이프라인 순서를 적는 바깥 단계.
    pub struct Outer {
        log: Log,
    }
    impl<R: Request> Behavior<R, Caller, AppError> for Outer {
        fn around<'a>(
            &'a self,
            request: R,
            _cx: &'a RequestCx<Caller>,
            next: Next<'a, R, AppError>,
        ) -> BoxFuture<'a, Result<R::Output, AppError>> {
            Box::pin(async move {
                self.log.push("outer in");
                let result = next.run(request).await;
                self.log.push("outer out");
                result
            })
        }
    }

    /// 안쪽 단계. 트랜잭션 단계처럼 처리기 뒤에 되돌리거나(`rollback`), 처리기 뒤에서 멈춘다(`stall`).
    pub struct Inner {
        log: Log,
        rollback: AtomicBool,
        stall: AtomicBool,
    }
    impl<R: Request> Behavior<R, Caller, AppError> for Inner {
        fn around<'a>(
            &'a self,
            request: R,
            _cx: &'a RequestCx<Caller>,
            next: Next<'a, R, AppError>,
        ) -> BoxFuture<'a, Result<R::Output, AppError>> {
            Box::pin(async move {
                self.log.push("inner in");
                let output = next.run(request).await?;
                if self.stall.load(Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
                if self.rollback.load(Ordering::SeqCst) {
                    self.log.push("inner rolls back");
                    return Err(AppError::Conflict("rolled back".into()));
                }
                self.log.push("inner out");
                Ok(output)
            })
        }
    }

    /// 발행 포트: 넘겨받은 봉투를 쌓아 둔다(배달은 시험이 `Fanout`으로 따로 한다).
    #[derive(Default)]
    pub struct Queue {
        log: Log,
        pub envelopes: Mutex<Vec<Envelope<Deposited, Caller>>>,
    }
    impl Publish<Deposited, Caller> for Queue {
        fn publish(&self, events: Vec<Envelope<Deposited, Caller>>) {
            self.log.push(format!("publish {}", events.len()));
            self.envelopes.lock().expect("queue").extend(events);
        }
    }

    mediator::container! {
        pub struct Root {
            deposit: DepositHandler,
            balance: BalanceHandler,
            first: FirstListener,
            failing: FailingListener,
            second: SecondListener,
            outer: Outer,
            inner: Inner,
            policy: PolicyBehavior,
            validate: ValidateBehavior,
            queue: Queue,
            publish: dyn Publish<Deposited, Caller>,
        }
    }

    // 줄 순서는 자유다(이벤트 줄이 Command 줄보다, error 줄이 맨 뒤).
    mediator::mediator! {
        pub mediator Bank for Root;
        event Deposited => [FirstListener, FailingListener, SecondListener];
        context Caller;
        events after_commit;
        pipeline [Outer, PolicyBehavior, ValidateBehavior, Inner];
        query Balance => BalanceHandler;
        command Deposit => DepositHandler;
        error AppError;
    }

    pub struct World {
        pub log: Log,
        pub root: Arc<Root>,
    }

    impl World {
        pub fn new() -> Self {
            let log = Log::default();
            let queue = Arc::new(Queue {
                log: log.clone(),
                envelopes: Mutex::default(),
            });
            let root = Arc::new(Root {
                deposit: Arc::new(DepositHandler { log: log.clone() }),
                balance: Arc::new(BalanceHandler { log: log.clone() }),
                first: Arc::new(FirstListener { log: log.clone() }),
                failing: Arc::new(FailingListener { log: log.clone() }),
                second: Arc::new(SecondListener { log: log.clone() }),
                outer: Arc::new(Outer { log: log.clone() }),
                inner: Arc::new(Inner {
                    log: log.clone(),
                    rollback: AtomicBool::new(false),
                    stall: AtomicBool::new(false),
                }),
                policy: Arc::new(PolicyBehavior),
                validate: Arc::new(ValidateBehavior),
                queue: queue.clone(),
                publish: queue,
            });
            Self { log, root }
        }

        pub fn bank(&self, caller: Caller) -> Bank {
            Bank::new(Arc::clone(&self.root), caller)
        }

        pub fn published(&self) -> Vec<Envelope<Deposited, Caller>> {
            self.root.queue.envelopes.lock().expect("queue").clone()
        }

        /// 배달 작업이 하는 일: 쌓인 봉투를 차례로 `Fanout`에 넘긴다.
        pub fn deliver(&self) {
            let envelopes: Vec<_> = self
                .root
                .queue
                .envelopes
                .lock()
                .expect("queue")
                .drain(..)
                .collect();
            for envelope in &envelopes {
                // 처리기 실패는 기록되고 결과에 남는다. 이 시험 배달 작업은 다시 보내지 않는다.
                let _delivery = pollster::block_on(self.root.fanout(envelope));
            }
        }

        pub fn deposit(&self, amount: i64) -> Result<i64, AppError> {
            pollster::block_on(self.bank(Caller::Anonymous).dispatch(Deposit {
                amount,
                fail_commit: false,
            }))
        }
    }

    #[test]
    fn events_are_published_only_after_the_whole_pipeline_returns_ok() {
        let world = World::new();

        let answer = world.deposit(5);

        assert_eq!(answer, Ok(5));
        assert_eq!(
            world.log.lines(),
            [
                "outer in",
                "inner in",
                "handler caller=Anonymous",
                "commit",
                "inner out",
                "outer out",
                "publish 1",
            ]
        );
        let published = world.published();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].event, Deposited { amount: 5 });
        assert_eq!(published[0].cx.context(), &Caller::Anonymous);
        assert_eq!(published[0].cx.cause(), "test.deposit");
    }

    #[test]
    fn delivery_runs_handlers_in_order_with_the_event_context_and_skips_failures() {
        let world = World::new();
        world.deposit(5).unwrap();
        let before = world.log.lines().len();

        world.deliver();

        assert_eq!(
            world.log.lines()[before..],
            [
                "first sees 5 by Anonymous via test.deposit",
                "failing listener",
                "second sees 5",
            ]
        );
    }

    #[test]
    fn failed_commit_publishes_nothing() {
        let world = World::new();

        let answer = pollster::block_on(world.bank(Caller::Anonymous).dispatch(Deposit {
            amount: 5,
            fail_commit: true,
        }));

        assert_eq!(answer, Err(AppError::Internal("store unavailable".into())));
        assert!(
            !world
                .log
                .lines()
                .iter()
                .any(|line| line.starts_with("publish"))
        );
        assert!(world.published().is_empty());
    }

    #[test]
    fn a_stage_that_rolls_back_after_the_handler_stops_publishing_and_is_recorded() {
        let world = World::new();
        world.root.inner.rollback.store(true, Ordering::SeqCst);
        let capture = Capture::default();

        let answer = capture.during(|| world.deposit(5));

        assert_eq!(answer, Err(AppError::Conflict("rolled back".into())));
        assert!(world.published().is_empty());
        assert!(
            capture.lines().iter().any(|line| line.starts_with("WARN")
                && line.contains("events returned by the handler were not published")
                && line.contains("dropped=1")),
            "{:?}",
            capture.lines()
        );
    }

    #[test]
    fn a_request_dropped_after_commit_publishes_nothing_and_is_recorded() {
        let world = World::new();
        world.root.inner.stall.store(true, Ordering::SeqCst);
        let capture = Capture::default();

        capture.during(|| {
            let bank = world.bank(Caller::Anonymous);
            let mut request = bank.dispatch(Deposit {
                amount: 5,
                fail_commit: false,
            });
            let mut cx = Context::from_waker(Waker::noop());
            assert!(matches!(request.as_mut().poll(&mut cx), Poll::Pending));
            drop(request); // 클라이언트가 끊김
        });

        assert!(world.log.lines().contains(&"commit".to_owned()));
        assert!(world.published().is_empty());
        assert!(
            capture.lines().iter().any(|line| line
                .contains("events returned by the handler were not published")
                && line.contains("test.deposit")),
            "{:?}",
            capture.lines()
        );
    }

    #[test]
    fn invalid_request_stops_before_the_handler() {
        let world = World::new();

        let answer = world.deposit(0);

        assert_eq!(
            answer,
            Err(AppError::Invalid("amount must be positive".into()))
        );
        assert_eq!(world.log.lines(), ["outer in", "outer out"]);
    }

    #[test]
    fn the_refusal_names_itself() {
        let refusal = Invalid("name is empty".into());

        assert_eq!(refusal.to_string(), "invalid request: name is empty");
    }

    #[test]
    fn the_app_policy_stage_uses_the_request_context() {
        let world = World::new();

        let anonymous = world.deposit(5_000);
        let system = pollster::block_on(world.bank(Caller::System).dispatch(Deposit {
            amount: 5_000,
            fail_commit: false,
        }));

        assert_eq!(
            anonymous,
            Err(AppError::Denied("large deposits need the system".into()))
        );
        assert_eq!(system, Ok(5_000));
        assert_eq!(world.published().len(), 1);
    }

    #[test]
    fn query_goes_to_its_handler_and_publishes_nothing() {
        let world = World::new();

        let answer = pollster::block_on(world.bank(Caller::Anonymous).dispatch(Balance));

        assert_eq!(answer, Ok(42));
        assert_eq!(
            world.log.lines(),
            ["outer in", "inner in", "query", "inner out", "outer out"]
        );
        assert!(world.published().is_empty());
    }

    #[test]
    fn a_clone_keeps_the_context_and_debug_hides_it() {
        let bank = World::new().bank(Caller::System);

        assert_eq!(bank.clone().context(), &Caller::System);
        assert_eq!(format!("{bank:?}"), "Bank { .. }");
    }

    #[test]
    fn catalog_lists_declared_requests() {
        assert_eq!(
            Bank::CATALOG,
            [
                (Kind::Command, "test.deposit"),
                (Kind::Query, "test.balance")
            ]
        );
        assert_eq!(Kind::Command.as_str(), "command");
        assert_eq!(Kind::Query.as_str(), "query");
    }
}

/// 다른 앱의 신원(기기 + 허가)과 오류. 커널을 고치지 않고 `context`·`error` 줄로만 바꾼다.
mod custom {
    use std::fmt;
    use std::sync::{Arc, Mutex};

    use mediator::{
        Behavior, BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx,
        HandleCommand, Invalid, Next, On, Publish, Request, RequestCx, ValidateBehavior,
    };

    /// 기기 + 허가로 된 앱 신원.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Device {
        pub id: u32,
        pub granted: bool,
    }

    /// 앱 오류.
    #[derive(Debug, PartialEq, Eq)]
    pub enum TermError {
        BadInput(String),
        NotGranted(String),
    }
    impl fmt::Display for TermError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{self:?}")
        }
    }
    impl From<Invalid> for TermError {
        fn from(Invalid(why): Invalid) -> Self {
            Self::BadInput(why)
        }
    }

    /// 신원 라이브러리가 줄 법한 권한 트레이트와 단계(커널에는 없다).
    pub trait Grant: Request {
        fn check(&self, device: &Device) -> Result<(), String>;
    }
    pub struct GrantBehavior;
    impl<R: Grant> Behavior<R, Device, TermError> for GrantBehavior {
        fn around<'a>(
            &'a self,
            request: R,
            cx: &'a RequestCx<Device>,
            next: Next<'a, R, TermError>,
        ) -> BoxFuture<'a, Result<R::Output, TermError>> {
            Box::pin(async move {
                request.check(cx.context()).map_err(TermError::NotGranted)?;
                next.run(request).await
            })
        }
    }

    pub struct Rename {
        pub name: String,
    }
    impl Request for Rename {
        type Output = String;
        const NAME: &'static str = "term.rename";
        fn validate(&self) -> Result<(), Invalid> {
            if self.name.is_empty() {
                return Err(Invalid("empty name".into()));
            }
            Ok(())
        }
    }
    impl Grant for Rename {
        fn check(&self, device: &Device) -> Result<(), String> {
            if device.granted {
                Ok(())
            } else {
                Err(format!("device {} has no grant", device.id))
            }
        }
    }
    impl Command for Rename {
        type Event = Renamed;
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Renamed(pub String);

    pub struct RenameHandler;
    impl HandleCommand<Rename, Device, TermError> for RenameHandler {
        fn handle<'a>(
            &'a self,
            command: Rename,
            cx: &'a RequestCx<Device>,
        ) -> BoxFuture<'a, CommandResult<Rename, TermError>> {
            Box::pin(async move {
                let answer = format!("{} by device {}", command.name, cx.context().id);
                Ok(Committed::new(answer, vec![Renamed(command.name)]))
            })
        }
    }

    pub struct Audit;
    impl On<Renamed, Device, TermError> for Audit {
        fn on<'a>(
            &'a self,
            _: &'a Renamed,
            _: &'a EventCx<Device>,
        ) -> BoxFuture<'a, Result<(), TermError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Default)]
    pub struct Queue(Mutex<Vec<Envelope<Renamed, Device>>>);
    impl Publish<Renamed, Device> for Queue {
        fn publish(&self, events: Vec<Envelope<Renamed, Device>>) {
            self.0.lock().expect("queue").extend(events);
        }
    }

    mediator::container! {
        struct Root {
            rename: RenameHandler,
            audit: Audit,
            grant: GrantBehavior,
            validate: ValidateBehavior,
            queue: Queue,
            publish: dyn Publish<Renamed, Device>,
        }
    }

    mediator::mediator! {
        mediator Term for Root;
        command Rename => RenameHandler;
        context Device;
        error TermError;
        event Renamed => [Audit];
        pipeline [GrantBehavior, ValidateBehavior];
    }

    fn root() -> Arc<Root> {
        let queue = Arc::new(Queue::default());
        Arc::new(Root {
            rename: Arc::new(RenameHandler),
            audit: Arc::new(Audit),
            grant: Arc::new(GrantBehavior),
            validate: Arc::new(ValidateBehavior),
            queue: queue.clone(),
            publish: queue,
        })
    }

    #[test]
    fn app_defined_context_and_error_flow_through_the_pipeline() {
        let root = root();
        let granted = Device {
            id: 7,
            granted: true,
        };
        let stranger = Device {
            id: 9,
            granted: false,
        };

        let ok = pollster::block_on(Term::new(root.clone(), granted.clone()).dispatch(Rename {
            name: "shell".into(),
        }));
        let denied = pollster::block_on(Term::new(root.clone(), stranger).dispatch(Rename {
            name: "shell".into(),
        }));
        let invalid =
            pollster::block_on(Term::new(root.clone(), granted.clone()).dispatch(Rename {
                name: String::new(),
            }));

        assert_eq!(ok, Ok("shell by device 7".to_owned()));
        assert_eq!(
            denied,
            Err(TermError::NotGranted("device 9 has no grant".into()))
        );
        assert_eq!(invalid, Err(TermError::BadInput("empty name".into())));
        let published = root.queue.0.lock().expect("queue").clone();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].cx.context(), &granted);
    }
}

/// 안쪽 단계가 실패하거나 끝나지 못했는데 바깥 단계가 `Ok`로 답하는 파이프라인. 기록 줄의 문구와
/// 필드도 여기서 통째로 본다.
mod recovery {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Poll;

    use mediator::{
        Behavior, BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx,
        Fanout, HandleCommand, HandleQuery, Next, On, Publish, Query, Request, RequestCx,
        TracingBehavior,
    };

    use super::Capture;

    /// 처리기 뒤에서 안쪽 단계가 하는 일.
    #[derive(Clone, Copy)]
    enum After {
        Pass,
        RollBack,
        Stall,
        Panic,
    }

    /// 바깥 단계가 안쪽의 실패를 다루는 법.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Recover {
        No,
        Yes,
        /// 안쪽을 부르지 않고 저장해 둔 답을 돌려준다.
        Skip,
        /// 끝나지 않은 안쪽 미래값을 버리지 않고 흘린다(`Drop`이 불리지 않는다).
        Leak,
    }

    struct Pay {
        after: After,
        recover: Recover,
    }
    impl Request for Pay {
        type Output = &'static str;
        const NAME: &'static str = "test.pay";
    }
    impl Command for Pay {
        type Event = Paid;
    }
    struct Paid;

    struct PayHandler;
    impl HandleCommand<Pay, (), String> for PayHandler {
        fn handle<'a>(
            &'a self,
            _: Pay,
            _: &'a RequestCx<()>,
        ) -> BoxFuture<'a, CommandResult<Pay, String>> {
            Box::pin(async { Ok(Committed::new("paid", vec![Paid, Paid])) })
        }
    }

    /// 답이 없으면 실패하는 Query.
    struct Look(Option<&'static str>);
    impl Request for Look {
        type Output = &'static str;
        const NAME: &'static str = "test.look";
    }
    impl Query for Look {}

    struct LookHandler;
    impl HandleQuery<Look, (), String> for LookHandler {
        fn handle<'a>(
            &'a self,
            query: Look,
            _: &'a RequestCx<()>,
        ) -> BoxFuture<'a, Result<&'static str, String>> {
            Box::pin(async move { query.0.ok_or_else(|| "nothing there".to_owned()) })
        }
    }

    /// 트랜잭션 단계: 처리기 뒤에 커밋하거나, 되돌리거나, 커밋 전에 멈춘다.
    struct Transaction;
    impl Behavior<Pay, (), String> for Transaction {
        fn around<'a>(
            &'a self,
            request: Pay,
            _: &'a RequestCx<()>,
            next: Next<'a, Pay, String>,
        ) -> BoxFuture<'a, Result<&'static str, String>> {
            Box::pin(async move {
                let after = request.after;
                let output = next.run(request).await?;
                match after {
                    After::Pass => Ok(output),
                    After::RollBack => Err("rolled back".to_owned()),
                    After::Stall => std::future::pending().await,
                    After::Panic => std::panic::resume_unwind(Box::new("stage panicked")),
                }
            })
        }
    }

    /// 안쪽이 `Ok`면 커밋한다.
    #[derive(Default)]
    struct Commit(AtomicUsize);
    impl Behavior<Pay, (), String> for Commit {
        fn around<'a>(
            &'a self,
            request: Pay,
            _: &'a RequestCx<()>,
            next: Next<'a, Pay, String>,
        ) -> BoxFuture<'a, Result<&'static str, String>> {
            Box::pin(async move {
                let output = next.run(request).await?;
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(output)
            })
        }
    }

    /// 안쪽이 `Err`거나 바로 끝나지 않거나(제한 시간) panic하면 저장해 둔 답으로 `Ok`를 돌려준다.
    struct Fallback;
    impl Behavior<Pay, (), String> for Fallback {
        fn around<'a>(
            &'a self,
            request: Pay,
            _: &'a RequestCx<()>,
            next: Next<'a, Pay, String>,
        ) -> BoxFuture<'a, Result<&'static str, String>> {
            Box::pin(async move {
                let recover = request.recover;
                if recover == Recover::Skip {
                    return Ok("cached");
                }
                if recover == Recover::No {
                    return next.run(request).await;
                }
                let mut rest = next.run(request);
                let first = std::future::poll_fn(|cx| {
                    let poll = AssertUnwindSafe(|| rest.as_mut().poll(cx));
                    Poll::Ready(catch_unwind(poll))
                })
                .await;
                if recover == Recover::Leak {
                    std::mem::forget(rest);
                }
                match first {
                    Ok(Poll::Ready(Ok(output))) => Ok(output),
                    Ok(Poll::Ready(Err(_)) | Poll::Pending) | Err(_) => Ok("fallback"),
                }
            })
        }
    }

    struct Broken;
    impl On<Paid, (), String> for Broken {
        fn on<'a>(&'a self, _: &'a Paid, _: &'a EventCx<()>) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Err("listener broke".to_owned()) })
        }
    }

    #[derive(Default)]
    struct Published(AtomicUsize);
    impl Publish<Paid, ()> for Published {
        fn publish(&self, events: Vec<Envelope<Paid, ()>>) {
            self.0.fetch_add(events.len(), Ordering::SeqCst);
        }
    }

    mediator::container! {
        struct Root {
            tracing: TracingBehavior,
            fallback: Fallback,
            transaction: Transaction,
            commit: Commit,
            pay: PayHandler,
            look: LookHandler,
            broken: Broken,
            published: Published,
            publish: dyn Publish<Paid, ()>,
        }
    }

    mediator::mediator! {
        mediator Shop for Root;
        context ();
        error String;
        pipeline [TracingBehavior, Fallback, Transaction];
        command Pay => PayHandler;
        event Paid => [Broken];
    }

    // 실패를 Ok로 바꾸는 단계를 커밋하는 단계의 안쪽에 잘못 둔 모양.
    mediator::mediator! {
        mediator Misplaced for Root;
        context ();
        error String;
        pipeline [Commit, Fallback, Transaction];
        command Pay => PayHandler;
    }

    // 단계가 하나도 없는 모양.
    mediator::mediator! {
        mediator Bare for Root;
        context ();
        error String;
        command Pay => PayHandler;
    }

    mediator::mediator! {
        mediator Desk for Root;
        context ();
        error String;
        pipeline [TracingBehavior];
        query Look => LookHandler;
    }

    fn root() -> Arc<Root> {
        let published = Arc::new(Published::default());
        Arc::new(Root {
            tracing: Arc::new(TracingBehavior),
            fallback: Arc::new(Fallback),
            transaction: Arc::new(Transaction),
            commit: Arc::new(Commit::default()),
            pay: Arc::new(PayHandler),
            look: Arc::new(LookHandler),
            broken: Arc::new(Broken),
            published: published.clone(),
            publish: published,
        })
    }

    /// 답, 발행한 이벤트 수, 기록 줄(걸린 시간은 `_`로 바꾼다).
    fn pay(after: After, recover: Recover) -> (Result<&'static str, String>, usize, Vec<String>) {
        let root = root();
        let capture = Capture::default();
        let answer = capture.during(|| {
            pollster::block_on(Shop::new(root.clone(), ()).dispatch(Pay { after, recover }))
        });
        let lines = capture.lines();
        let lines = lines.iter().map(|line| hide_elapsed(line)).collect();
        (answer, root.published.0.load(Ordering::SeqCst), lines)
    }

    fn hide_elapsed(line: &str) -> String {
        line.split(' ')
            .map(|word| match word.split_once("elapsed_us=") {
                Some(_) => "elapsed_us=_",
                None => word,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    const NOT_PUBLISHED: &str = "WARN mediator::events message=events returned by the handler were not published: \
         a pipeline stage failed or the request was dropped request=\"test.pay\" dropped=2 ";
    const SPAN: &str = "SPAN INFO mediator::behavior request name=\"test.pay\" kind=\"command\" ";
    const OK: &str = "INFO mediator::behavior message=request ok elapsed_us=_ ";

    #[test]
    fn a_passing_pipeline_publishes_and_records_the_request() {
        let (answer, published, lines) = pay(After::Pass, Recover::No);

        assert_eq!(answer, Ok("paid"));
        assert_eq!(published, 2);
        assert_eq!(lines, [SPAN, OK]);
    }

    #[test]
    fn a_query_is_recorded_as_a_query() {
        let look = |found| {
            let capture = Capture::default();
            let answer =
                capture.during(|| pollster::block_on(Desk::new(root(), ()).dispatch(Look(found))));
            let lines = capture.lines();
            let lines: Vec<_> = lines.iter().map(|line| hide_elapsed(line)).collect();
            (answer, lines)
        };
        let span = "SPAN INFO mediator::behavior request name=\"test.look\" kind=\"query\" ";

        assert_eq!(
            look(Some("found")),
            (Ok("found"), vec![span.to_owned(), OK.to_owned()])
        );
        assert_eq!(
            look(None),
            (
                Err("nothing there".to_owned()),
                vec![
                    span.to_owned(),
                    "WARN mediator::behavior message=request failed request=\"test.look\" \
                     elapsed_us=_ error=nothing there "
                        .to_owned(),
                ]
            )
        );
    }

    #[test]
    fn a_mediator_without_stages_publishes_after_the_handler() {
        let root = root();

        let answer = pollster::block_on(Bare::new(root.clone(), ()).dispatch(Pay {
            after: After::Pass,
            recover: Recover::No,
        }));

        assert_eq!(answer, Ok("paid"));
        assert_eq!(root.published.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_stage_that_answers_without_calling_the_rest_publishes_nothing() {
        let (answer, published, lines) = pay(After::Pass, Recover::Skip);

        assert_eq!(answer, Ok("cached"));
        assert_eq!(published, 0);
        assert_eq!(lines, [SPAN, OK]);
    }

    #[test]
    fn a_rolled_back_request_is_recorded_as_failed() {
        let (answer, published, lines) = pay(After::RollBack, Recover::No);

        assert_eq!(answer, Err("rolled back".to_owned()));
        assert_eq!(published, 0);
        assert_eq!(
            lines,
            [
                SPAN,
                "WARN mediator::behavior message=request failed request=\"test.pay\" elapsed_us=_ error=rolled back ",
                NOT_PUBLISHED,
            ]
        );
    }

    #[test]
    fn events_rolled_back_by_an_inner_stage_are_not_published_when_an_outer_stage_recovers() {
        let (answer, published, lines) = pay(After::RollBack, Recover::Yes);

        assert_eq!(answer, Ok("fallback"));
        assert_eq!(published, 0);
        assert_eq!(lines, [SPAN, OK, NOT_PUBLISHED]);
    }

    #[test]
    fn events_of_an_inner_stage_dropped_by_an_outer_stage_are_not_published() {
        let (answer, published, lines) = pay(After::Stall, Recover::Yes);

        assert_eq!(answer, Ok("fallback"));
        assert_eq!(published, 0);
        assert_eq!(lines, [SPAN, OK, NOT_PUBLISHED]);
    }

    #[test]
    fn events_of_an_inner_stage_leaked_by_an_outer_stage_are_not_published() {
        let (answer, published, lines) = pay(After::Stall, Recover::Leak);

        assert_eq!(answer, Ok("fallback"));
        assert_eq!(published, 0);
        assert_eq!(lines, [SPAN, OK, NOT_PUBLISHED]);
    }

    #[test]
    fn events_of_an_inner_stage_that_panicked_are_not_published() {
        let (answer, published, lines) = pay(After::Panic, Recover::Yes);

        assert_eq!(answer, Ok("fallback"));
        assert_eq!(published, 0);
        assert_eq!(lines, [SPAN, OK, NOT_PUBLISHED]);
    }

    #[test]
    fn a_recovering_stage_inside_the_committing_stage_loses_the_events_but_is_recorded() {
        let root = root();
        let capture = Capture::default();

        let answer = capture.during(|| {
            pollster::block_on(Misplaced::new(root.clone(), ()).dispatch(Pay {
                after: After::RollBack,
                recover: Recover::Yes,
            }))
        });

        assert_eq!(answer, Ok("fallback"));
        assert_eq!(root.commit.0.load(Ordering::SeqCst), 1);
        assert_eq!(root.published.0.load(Ordering::SeqCst), 0);
        assert_eq!(capture.lines(), [NOT_PUBLISHED]);
    }

    #[test]
    fn a_failed_event_handler_is_recorded_by_this_crate() {
        let capture = Capture::default();
        let root = root();
        let envelope = Envelope::new(Paid, EventCx::new((), "test.pay"));

        let delivery = capture.during(|| pollster::block_on(root.fanout(&envelope)));

        let handler = std::any::type_name::<Broken>();
        let event = std::any::type_name::<Paid>();
        assert_eq!(delivery.failed(), [handler]);
        assert_eq!(
            capture.lines(),
            [format!(
                "WARN mediator::events message=event handler failed handler=\"{handler}\" \
                 event=\"{event}\" cause=\"test.pay\" error=listener broke "
            )]
        );
    }
}

/// `events outbox;` 모드. Command는 `NoEvents`, 커밋 단위가 상태와 이벤트를 함께 쓴다.
mod outbox {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use mediator::{
        BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx, HandleCommand,
        NoEvents, On, Outbox, OutboxRow, PendingRows, Request, RequestCx, relay_outbox,
    };

    use super::{Capture, Log};

    /// 이 앱은 맥락이 필요 없다: 단위 타입.
    type Cx = ();

    pub struct Open {
        pub id: u32,
    }
    impl Request for Open {
        type Output = ();
        const NAME: &'static str = "acct.open";
    }
    impl Command for Open {
        type Event = NoEvents;
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Opened(pub u32);

    /// 저장소 + 아웃박스. 상태와 이벤트를 한 잠금(= 한 트랜잭션) 안에서 쓴다.
    #[derive(Default)]
    pub struct Store {
        state: Mutex<StoreState>,
        pub fail_next_mark: Mutex<bool>,
        pub fail_next_pending: Mutex<bool>,
    }
    /// DB의 아웃박스 행처럼 글자와 숫자만 담는다. 요청 이름은 `String`으로 돌아온다.
    struct Row {
        seq: u64,
        account: u32,
        cause: String,
    }
    impl Row {
        fn restore(&self) -> OutboxRow<Opened, Cx> {
            let cx = EventCx::new((), self.cause.clone());
            (self.seq, Envelope::new(Opened(self.account), cx))
        }
    }
    #[derive(Default)]
    struct StoreState {
        accounts: Vec<u32>,
        outbox: Vec<Row>,
        delivered: u64,
        next_seq: u64,
    }
    impl Store {
        fn commit(&self, id: u32, cx: &EventCx<Cx>) {
            let mut state = self.state.lock().expect("store");
            state.accounts.push(id);
            state.next_seq += 1;
            let seq = state.next_seq;
            state.outbox.push(Row {
                seq,
                account: id,
                cause: cx.cause().to_owned(),
            });
        }
    }
    impl Outbox<Opened, Cx> for Store {
        type Error = String;
        fn pending(&self, max: usize) -> PendingRows<'_, Opened, Cx, String> {
            if std::mem::take(&mut *self.fail_next_pending.lock().expect("flag")) {
                return Box::pin(async { Err("disk unreadable".to_owned()) });
            }
            let state = self.state.lock().expect("store");
            let pending = state
                .outbox
                .iter()
                .filter(|row| row.seq > state.delivered)
                .take(max)
                .map(Row::restore)
                .collect();
            Box::pin(async move { Ok(pending) })
        }
        fn mark_delivered(&self, up_to: u64) -> BoxFuture<'_, Result<(), String>> {
            let result = if std::mem::take(&mut *self.fail_next_mark.lock().expect("flag")) {
                Err("disk full".to_owned())
            } else {
                let mut state = self.state.lock().expect("store");
                state.delivered = state.delivered.max(up_to);
                Ok(())
            };
            Box::pin(async move { result })
        }
    }

    pub struct OpenHandler {
        store: Arc<Store>,
    }
    impl HandleCommand<Open, Cx, String> for OpenHandler {
        fn handle<'a>(
            &'a self,
            command: Open,
            cx: &'a RequestCx<Cx>,
        ) -> BoxFuture<'a, CommandResult<Open, String>> {
            Box::pin(async move {
                self.store.commit(command.id, &cx.event_cx());
                Ok(Committed::done(()))
            })
        }
    }

    pub struct CountOpened {
        log: Log,
        /// 이 계좌 번호의 이벤트에서 한 번 일으킬 문제.
        trouble_once: Mutex<Option<(u32, Trouble)>>,
    }
    #[derive(Clone, Copy)]
    enum Trouble {
        Fail,
        Panic,
        Stall,
    }
    impl On<Opened, Cx, String> for CountOpened {
        fn on<'a>(
            &'a self,
            event: &'a Opened,
            cx: &'a EventCx<Cx>,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let trouble = self
                    .trouble_once
                    .lock()
                    .expect("flag")
                    .take_if(|(id, _)| *id == event.0);
                match trouble {
                    Some((_, Trouble::Fail)) => return Err("projection store down".to_owned()),
                    Some((_, Trouble::Panic)) => {
                        std::panic::resume_unwind(Box::new("handler panicked"))
                    }
                    Some((_, Trouble::Stall)) => std::future::pending().await,
                    None => {}
                }
                self.log
                    .push(format!("opened {} via {}", event.0, cx.cause()));
                Ok(())
            })
        }
    }

    // 발행 포트를 등록하지 않는다: 아웃박스 모드 미디에이터는 발행하지 않으므로 필요 없다.
    mediator::container! {
        struct Root {
            open: OpenHandler,
            count: CountOpened,
        }
    }

    mediator::mediator! {
        mediator Accounts for Root;
        context Cx;
        error String;
        events outbox;
        command Open => OpenHandler;
        event Opened => [CountOpened];
    }

    fn world() -> (Log, Arc<Store>, Arc<Root>) {
        let log = Log::default();
        let store = Arc::new(Store::default());
        let root = Arc::new(Root {
            open: Arc::new(OpenHandler {
                store: store.clone(),
            }),
            count: Arc::new(CountOpened {
                log: log.clone(),
                trouble_once: Mutex::new(None),
            }),
        });
        (log, store, root)
    }

    #[test]
    fn outbox_mode_delivers_each_committed_event_once_and_never_from_the_mediator() {
        let (log, store, root) = world();
        let accounts = Accounts::new(root.clone(), ());

        pollster::block_on(accounts.dispatch(Open { id: 1 })).unwrap();
        pollster::block_on(accounts.dispatch(Open { id: 2 })).unwrap();
        assert!(
            log.lines().is_empty(),
            "the mediator itself delivered nothing"
        );

        let first = pollster::block_on(relay_outbox(&*store, &*root, 10));
        let second = pollster::block_on(relay_outbox(&*store, &*root, 10));

        assert_eq!(first, Ok(2));
        assert_eq!(second, Ok(0));
        assert_eq!(
            log.lines(),
            ["opened 1 via acct.open", "opened 2 via acct.open"]
        );
    }

    #[test]
    fn a_relay_can_run_as_its_own_task() {
        // 런타임의 `spawn`이 요구하는 것: `Send + 'static`.
        fn spawnable<T>(
            task: impl Future<Output = T> + Send + 'static,
        ) -> impl Future<Output = T> + Send + 'static {
            task
        }
        let (log, store, root) = world();
        pollster::block_on(Accounts::new(root.clone(), ()).dispatch(Open { id: 1 })).unwrap();

        let task = spawnable(async move { relay_outbox(&*store, &*root, 10).await });

        assert_eq!(pollster::block_on(task), Ok(1));
        assert_eq!(log.lines(), ["opened 1 via acct.open"]);
    }

    #[test]
    fn a_failed_mark_redelivers_the_batch_at_least_once() {
        let (log, store, root) = world();
        pollster::block_on(Accounts::new(root.clone(), ()).dispatch(Open { id: 1 })).unwrap();
        *store.fail_next_mark.lock().unwrap() = true;

        let failed = pollster::block_on(relay_outbox(&*store, &*root, 10));
        let retried = pollster::block_on(relay_outbox(&*store, &*root, 10));

        assert_eq!(failed, Err("disk full".to_owned()));
        assert_eq!(retried, Ok(1));
        assert_eq!(
            log.lines(),
            ["opened 1 via acct.open", "opened 1 via acct.open"]
        );
    }

    #[test]
    fn a_failed_handler_leaves_its_event_pending_and_the_next_relay_delivers_it_again() {
        // 처리기가 실패한 이벤트는 배달 표시를 하지 않는다. 앞의 것은 표시하고, 실패한 것부터
        // 다음 배달에서 다시 간다(최소 한 번).
        let (log, store, root) = world();
        let accounts = Accounts::new(root.clone(), ());
        for id in 1..=3 {
            pollster::block_on(accounts.dispatch(Open { id })).unwrap();
        }
        *root.count.trouble_once.lock().unwrap() = Some((2, Trouble::Fail));

        let capture = Capture::default();
        let first = capture.during(|| pollster::block_on(relay_outbox(&*store, &*root, 10)));
        let second = pollster::block_on(relay_outbox(&*store, &*root, 10));

        let handler = std::any::type_name::<CountOpened>();
        assert_eq!(
            capture.lines().last().map(String::as_str),
            Some(&*format!(
                "WARN mediator::events message=event left pending; the next relay retries it \
                 seq=2 cause=\"acct.open\" failed=[\"{handler}\"] "
            ))
        );
        assert_eq!(first, Ok(1), "delivered 1, stopped at the failed 2");
        assert_eq!(second, Ok(2));
        assert_eq!(
            log.lines(),
            [
                "opened 1 via acct.open",
                "opened 2 via acct.open",
                "opened 3 via acct.open"
            ]
        );
    }

    /// 계좌 1, 2, 3을 연 세상.
    fn three_opened() -> (Log, Arc<Store>, Arc<Root>) {
        let (log, store, root) = world();
        let accounts = Accounts::new(root.clone(), ());
        for id in 1..=3 {
            pollster::block_on(accounts.dispatch(Open { id })).expect("open");
        }
        (log, store, root)
    }

    #[test]
    fn a_relay_takes_at_most_max_rows_and_the_next_one_continues() {
        let (log, store, root) = three_opened();

        let relays = [(); 3].map(|()| pollster::block_on(relay_outbox(&*store, &*root, 2)));

        assert_eq!(relays, [Ok(2), Ok(1), Ok(0)]);
        assert_eq!(log.lines().len(), 3);
    }

    #[test]
    fn a_failed_read_is_returned_and_delivers_nothing() {
        let (log, store, root) = three_opened();
        *store.fail_next_pending.lock().unwrap() = true;

        let failed = pollster::block_on(relay_outbox(&*store, &*root, 10));

        assert_eq!(failed, Err("disk unreadable".to_owned()));
        assert!(log.lines().is_empty());
    }

    #[test]
    fn a_relay_that_panics_or_is_dropped_redelivers_the_batch_from_its_start() {
        for trouble in [Trouble::Panic, Trouble::Stall] {
            let (log, store, root) = three_opened();
            *root.count.trouble_once.lock().unwrap() = Some((2, trouble));

            let mut relay = Box::pin(relay_outbox(&*store, &*root, 10));
            let mut cx = Context::from_waker(Waker::noop());
            let first = catch_unwind(AssertUnwindSafe(|| relay.as_mut().poll(&mut cx)));
            assert!(matches!(first, Err(_) | Ok(Poll::Pending)));
            drop(relay);
            let second = pollster::block_on(relay_outbox(&*store, &*root, 10));

            assert_eq!(second, Ok(3));
            let opened = ["1", "1", "2", "3"].map(|id| format!("opened {id} via acct.open"));
            assert_eq!(log.lines(), opened);
        }
    }
}
