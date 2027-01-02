//! `mediator!`는 `no_std` crate의 prelude가 없는 모듈에서도 펼쳐진다(`container!`와 같다).
//! 그래서 이 파일은 `std`를 이름으로 쓰지 않는다.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use mediator::{
    BoxFuture, Command, CommandResult, Committed, Dispatch, Envelope, EventCx, Fanout,
    HandleCommand, HandleQuery, NoEvents, On, Publish, Query, Request, RequestCx,
};

struct Add;
impl Request for Add {
    type Output = u32;
    const NAME: &'static str = "test.add";
}
impl Command for Add {
    type Event = Added;
}

struct Added;

struct Reset;
impl Request for Reset {
    type Output = ();
    const NAME: &'static str = "test.reset";
}
impl Command for Reset {
    type Event = NoEvents;
}

struct Count;
impl Request for Count {
    type Output = u32;
    const NAME: &'static str = "test.count";
}
impl Query for Count {}

struct Handler;
impl HandleCommand<Add, (), String> for Handler {
    fn handle<'a>(
        &'a self,
        _: Add,
        _: &'a RequestCx<()>,
    ) -> BoxFuture<'a, CommandResult<Add, String>> {
        Box::pin(async { Ok(Committed::new(1, vec![Added, Added])) })
    }
}
impl HandleCommand<Reset, (), String> for Handler {
    fn handle<'a>(
        &'a self,
        _: Reset,
        _: &'a RequestCx<()>,
    ) -> BoxFuture<'a, CommandResult<Reset, String>> {
        Box::pin(async { Ok(Committed::done(())) })
    }
}
impl HandleQuery<Count, (), String> for Handler {
    fn handle<'a>(&'a self, _: Count, _: &'a RequestCx<()>) -> BoxFuture<'a, Result<u32, String>> {
        Box::pin(async { Ok(7) })
    }
}
impl On<Added, (), String> for Handler {
    fn on<'a>(&'a self, _: &'a Added, _: &'a EventCx<()>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("listener broke".into()) })
    }
}

/// 넘겨받은 이벤트 수만 센다.
#[derive(Default)]
struct Published(AtomicUsize);
impl Publish<Added, ()> for Published {
    fn publish(&self, events: Vec<Envelope<Added, ()>>) {
        self.0.fetch_add(events.len(), Ordering::SeqCst);
    }
}

/// 이벤트가 없는 Command가 요구하는 발행 포트. 불리지 않는다.
struct NeverPublished;
impl Publish<NoEvents, ()> for NeverPublished {
    fn publish(&self, _: Vec<Envelope<NoEvents, ()>>) {
        panic!("published for a command without events");
    }
}

mod composition {
    #![no_implicit_prelude]

    use super::alloc::sync::Arc;
    use super::{Add, Added, Count, Handler, NeverPublished, Published, Reset, String};

    ::mediator::container! {
        pub(super) struct Root {
            handler: Handler,
            tracing: ::mediator::TracingBehavior,
            published: Published,
            publish: dyn ::mediator::Publish<Added, ()>,
            never: dyn ::mediator::Publish<::mediator::NoEvents, ()>,
        }
    }

    ::mediator::mediator! {
        pub(super) mediator AfterCommit for Root;
        context ();
        error String;
        pipeline [::mediator::TracingBehavior];
        command Add => Handler;
        command Reset => Handler;
        query Count => Handler;
        event Added => [Handler];
    }

    ::mediator::mediator! {
        pub(super) mediator ByOutbox for Root;
        context ();
        error String;
        events outbox;
        command Reset => Handler;
        query Count => Handler;
    }

    impl Root {
        pub(super) fn published(&self) -> usize {
            self.published
                .0
                .load(::core::sync::atomic::Ordering::SeqCst)
        }
    }

    pub(super) fn compose() -> (Arc<Root>, AfterCommit, ByOutbox) {
        use ::core::clone::Clone;
        use ::core::default::Default;

        let published = Arc::new(Published::default());
        let root = Arc::new(Root {
            handler: Arc::new(Handler),
            tracing: Arc::new(::mediator::TracingBehavior),
            published: published.clone(),
            publish: published,
            never: Arc::new(NeverPublished),
        });
        let after_commit = AfterCommit::new(root.clone(), ());
        let by_outbox = ByOutbox::new(root.clone(), ());
        (root, after_commit, by_outbox)
    }
}

#[test]
fn mediator_works_in_a_no_std_crate_without_the_prelude() {
    let (root, after_commit, by_outbox) = composition::compose();

    assert_eq!(pollster::block_on(after_commit.dispatch(Add)), Ok(1));
    assert_eq!(root.published(), 2);
    assert_eq!(pollster::block_on(after_commit.dispatch(Reset)), Ok(()));
    assert_eq!(pollster::block_on(after_commit.dispatch(Count)), Ok(7));
    assert_eq!(pollster::block_on(by_outbox.dispatch(Reset)), Ok(()));
    assert_eq!(pollster::block_on(by_outbox.dispatch(Count)), Ok(7));

    let envelope = Envelope::new(Added, EventCx::new((), "test.add"));
    let delivery = pollster::block_on(root.fanout(&envelope));
    assert_eq!(delivery.failed().len(), 1);
}
