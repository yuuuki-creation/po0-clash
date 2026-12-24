use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::task::{Context, Wake, Waker};

use concord_common::sync::lock;
use concord_common::{CoreEvent, EventSink, RouteView};
use concord_engine::RouteCounters;
use futures_util::{FutureExt, StreamExt};

use super::*;
use crate::stream::Delivery;

struct DuringStop {
    bus: Arc<EventBus>,
    leave: Sender<()>,
    left: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl EventSink for DuringStop {
    fn enabled(&self) -> bool {
        self.bus.enabled()
    }

    fn publish(&self, event: CoreEvent) {
        self.bus.publish(event);
    }

    fn enqueue_route(&self, view: RouteView) -> Option<Box<dyn FnOnce() + Send>> {
        if !view.running {
            self.leave.send(()).unwrap();
            lock(&self.left)
                .recv_timeout(Duration::from_secs(5))
                .expect("last route subscriber waited for the publishing lock");
        }
        self.bus.enqueue_route(view)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_releases_the_last_route_subscription_and_allows_rejoining() {
    let (leave, leaving) = channel();
    let (left, done) = channel();
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(DuringStop {
            bus: bus.clone(),
            leave,
            left: Mutex::new(done),
        }),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine, bus.clone(), ControlOptions::default());
    let home = tempfile::tempdir().unwrap();
    init(&control, home.path()).await;
    control.engine_start(Empty {}).await.unwrap();
    let subscription = control
        .route_watch(RouteWatchParams::default())
        .await
        .unwrap();
    assert!(subscription.snapshot.as_ref().unwrap().running);
    let subscriber = std::thread::spawn(move || {
        leaving.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(subscription);
        left.send(()).unwrap();
    });
    control.engine_stop(Empty {}).await.unwrap();
    subscriber.join().unwrap();
    assert_eq!(bus.subscribers(), 0);
    let mut again = control
        .route_watch(RouteWatchParams::default())
        .await
        .unwrap();
    let stopped = again.snapshot.unwrap();
    assert!(!stopped.running);
    control.engine_start(Empty {}).await.unwrap();
    let Some(Some(Delivery::Event { data, .. })) = again.events.next().now_or_never() else {
        panic!("missing restart");
    };
    assert!(data.running && data.version > stopped.version);
    control.shutdown().await;
    control.engine.reset_network();
    assert!(again.events.next().now_or_never().is_none());
    drop(again.events);
    assert_eq!(bus.subscribers(), 0);
}

struct PauseWake {
    woke: Sender<()>,
    resume: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Wake for PauseWake {
    fn wake(self: Arc<Self>) {
        self.woke.send(()).unwrap();
        lock(&self.resume)
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
    }
}

#[test]
fn latest_route_survives_a_late_wake_and_concurrent_exit() {
    let bus = EventBus::new();
    let route = Arc::new(RouteCounters::new(bus.clone()));
    route.watch(true);
    let mut leaving = bus.watch_route();
    let mut retained = bus.watch_route();
    let (woke, waiting) = channel();
    let (resume, paused) = channel();
    let pause = Arc::new(PauseWake {
        woke,
        resume: Mutex::new(paused),
    });
    let released = Arc::downgrade(&pause);
    let waker = Waker::from(pause);
    assert!(
        leaving
            .poll_next_unpin(&mut Context::from_waker(&waker))
            .is_pending()
    );
    drop(waker);
    let first = route.clone();
    let start = std::thread::spawn(move || first.reset(true));
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(leaving);
    let (sent, completed) = channel();
    let stop = std::thread::spawn(move || {
        route.reset(false);
        let _ = sent.send(route.view());
    });
    let result = completed.recv_timeout(Duration::from_secs(5));
    resume.send(()).unwrap();
    start.join().unwrap();
    stop.join().unwrap();
    let view = result.expect("a pending wake blocked the next route change");
    assert_eq!(view.stamp.version, 2);
    assert!(!view.running);
    assert!(released.upgrade().is_none());
    assert_eq!(
        retained.next().now_or_never(),
        Some(Some(Delivery::Event {
            data: crate::convert::route_stamp(view),
            dropped: 0
        }))
    );
    assert!(retained.next().now_or_never().is_none());
}
