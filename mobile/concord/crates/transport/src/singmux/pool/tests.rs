use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use concord_common::dial::{DnsHop, MUX_DIALS, POOL_DIALS, THROUGH};
use concord_common::query_trail::{note_query, traced};
use concord_common::sync::lock;
use concord_common::{Address, BoxStream, Tasks};
use futures_util::FutureExt as _;
use futures_util::future::join_all;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, duplex};
use tokio::time::{Instant, sleep, timeout};

use super::super::{
    Brutal, MuxDialFn, MuxProtocol, MuxSession, SingMuxClient, SingMuxOptions, serve_session,
};

const DIAL: Duration = Duration::from_millis(300);

#[derive(Default)]
struct Dials {
    started: AtomicUsize,
    connected: AtomicUsize,
}

impl Dials {
    fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }
}

/// A client whose dials each take [`DIAL`] and then reach a peer that only reads, or are refused.
fn slow_dials(options: SingMuxOptions, refused: bool) -> (Arc<SingMuxClient>, Arc<Dials>) {
    let dials = Arc::new(Dials::default());
    let counted = dials.clone();
    let dial: MuxDialFn = Arc::new(move |_| {
        let dials = counted.clone();
        dials.started.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            sleep(DIAL).await;
            if refused {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            dials.connected.fetch_add(1, Ordering::SeqCst);
            let (near, mut far) = duplex(1 << 16);
            tokio::spawn(async move { tokio::io::copy(&mut far, &mut tokio::io::sink()).await });
            Ok(Box::new(near) as BoxStream)
        })
    });
    let tasks = Tasks::current(Default::default(), Default::default());
    (
        SingMuxClient::with_windows(options, dial, tasks, None),
        dials,
    )
}

fn capped(max_connections: usize) -> SingMuxOptions {
    SingMuxOptions {
        max_connections,
        ..SingMuxOptions::default()
    }
}

async fn open(client: &Arc<SingMuxClient>) -> io::Result<BoxStream> {
    let target = Address::new("1.2.3.4", 80);
    client.connect_tcp(&target, &Default::default()).await
}

async fn open_all(client: &Arc<SingMuxClient>, count: usize) -> Vec<io::Result<BoxStream>> {
    join_all((0..count).map(|_| open(client))).await
}

/// How many streams each pooled session has, fewest first.
fn shares(client: &SingMuxClient) -> Vec<usize> {
    let mut shares: Vec<usize> = lock(&client.pool)
        .sessions
        .iter()
        .map(|session| session.streams())
        .collect();
    shares.sort_unstable();
    shares
}

#[tokio::test(start_paused = true)]
async fn a_burst_dials_its_sessions_side_by_side() {
    let (client, dials) = slow_dials(SingMuxOptions::default(), false);
    let start = Instant::now();
    let streams = open_all(&client, 30).await;
    assert!(streams.iter().all(Result::is_ok));
    assert!(start.elapsed() < 2 * DIAL, "{:?}", start.elapsed());
    assert_eq!(dials.started(), 4);
    assert_eq!(shares(&client), [6, 8, 8, 8]);
}

#[tokio::test(start_paused = true)]
async fn a_session_takes_max_streams_else_min_streams_without_max_connections() {
    for (max_streams, min_streams, sessions) in [(3, 5, 10), (0, 5, 6)] {
        let options = SingMuxOptions {
            max_streams,
            min_streams,
            ..SingMuxOptions::default()
        };
        let (client, dials) = slow_dials(options, false);
        let streams = open_all(&client, 30).await;
        assert!(streams.iter().all(Result::is_ok));
        assert_eq!(dials.started(), sessions, "{max_streams} {min_streams}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_with_room_gets_no_stream_while_a_reset_on_it_is_unanswered() {
    let (client, dials) = slow_dials(SingMuxOptions::default(), false);
    let mut first = open(&client).await.unwrap();
    sleep(Duration::from_secs(2)).await;
    let _second = open(&client).await.unwrap();
    assert_eq!(dials.started(), 1);
    let err = first.read(&mut [0u8; 1]).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    let _third = open(&client).await.unwrap();
    assert_eq!(dials.started(), 2);
}

#[tokio::test(start_paused = true)]
async fn max_connections_counts_the_sessions_still_dialing() {
    let (client, dials) = slow_dials(capped(4), false);
    let start = Instant::now();
    let streams = open_all(&client, 30).await;
    assert!(streams.iter().all(Result::is_ok));
    assert!(start.elapsed() < 2 * DIAL, "{:?}", start.elapsed());
    assert_eq!(dials.started(), 4);
    assert_eq!(shares(&client), [7, 7, 8, 8]);
}

#[tokio::test(start_paused = true)]
async fn a_new_session_counts_a_stream_for_each_caller_yet_to_open_one() {
    let (client, _) = slow_dials(capped(1), false);
    let mut first = pin!(open(&client));
    let mut second = pin!(open(&client));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(second.as_mut().now_or_never().is_none());
    sleep(DIAL).await;
    let _first = first.await.unwrap();
    assert_eq!(lock(&client.pool).sessions[0].streams(), 2);
    let _second = second.await.unwrap();
    assert_eq!(lock(&client.pool).sessions[0].streams(), 2);
}

async fn check_reserved_streams(protocol: MuxProtocol) {
    let options = SingMuxOptions {
        protocol,
        max_streams: 2,
        ..Default::default()
    };
    let (client, dials) = slow_dials(options, false);
    let mut first = pin!(open(&client));
    let mut second = pin!(open(&client));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(second.as_mut().now_or_never().is_none());
    let _first = first.await.unwrap();
    let _third = open(&client).await.unwrap();
    let _second = second.await.unwrap();
    assert_eq!(shares(&client), [1, 2]);
    assert_eq!(dials.started(), 2);

    let scope = Default::default();
    let (session, guard) = client.offer(&scope).await.unwrap();
    let opening = session.open_reserved(guard);
    assert_eq!(shares(&client), [2, 2]);
    drop(opening);
    assert_eq!(shares(&client), [1, 2]);
}

#[tokio::test(start_paused = true)]
async fn smux_counts_waiters_against_max_streams() {
    check_reserved_streams(MuxProtocol::Smux).await;
}

#[tokio::test(start_paused = true)]
async fn yamux_counts_waiters_against_max_streams() {
    check_reserved_streams(MuxProtocol::Yamux).await;
}

async fn check_cancelled_waiter(protocol: MuxProtocol) {
    let options = SingMuxOptions {
        protocol,
        max_streams: 3,
        ..Default::default()
    };
    let (client, dials) = slow_dials(options, false);
    let mut first = pin!(open(&client));
    let mut cancelled = Box::pin(open(&client));
    let mut last = pin!(open(&client));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(cancelled.as_mut().now_or_never().is_none());
    assert!(last.as_mut().now_or_never().is_none());

    let _first = first.await.unwrap();
    assert_eq!(shares(&client), [3]);
    // The last waiter keeps the completed dial alive without polling it again.
    drop(cancelled);
    let after_cancel = shares(&client);
    let _next = open(&client).await.unwrap();
    let _last = last.await.unwrap();
    assert_eq!((after_cancel, dials.started()), (vec![2], 1));
    assert_eq!(shares(&client), [3]);
}

#[tokio::test(start_paused = true)]
async fn smux_releases_cancelled_waiter_after_dial() {
    check_cancelled_waiter(MuxProtocol::Smux).await;
}

#[tokio::test(start_paused = true)]
async fn yamux_releases_cancelled_waiter_after_dial() {
    check_cancelled_waiter(MuxProtocol::Yamux).await;
}

#[tokio::test(start_paused = true)]
async fn h2mux_releases_cancelled_waiter_after_dial() {
    check_cancelled_waiter(MuxProtocol::H2Mux).await;
}

async fn in_chain<F: Future>(name: &str, task: F) -> F::Output {
    let chain = vec![Arc::<str>::from(name)];
    let task = THROUGH.scope(Arc::from([DnsHop::Outbound(Arc::from(name))]), task);
    let task = MUX_DIALS.scope(chain.clone(), task);
    POOL_DIALS.scope(chain, task).await
}

#[tokio::test(start_paused = true)]
async fn a_shared_dial_keeps_its_creators_chain_and_query_trail() {
    for creator in [Some("first"), None] {
        let dial: MuxDialFn = Arc::new(move |_| {
            Box::pin(async move {
                sleep(DIAL).await;
                note_query(7);
                let expected: Vec<Arc<str>> = creator.into_iter().map(Arc::from).collect();
                POOL_DIALS.with(|v| assert_eq!(v, &expected));
                MUX_DIALS.with(|v| assert_eq!(v, &expected));
                let hops: Vec<_> = expected.into_iter().map(DnsHop::Outbound).collect();
                THROUGH.with(|v| assert_eq!(&**v, hops));
                Err(io::ErrorKind::ConnectionRefused.into())
            })
        });
        let tasks = Tasks::current(Default::default(), Default::default());
        let client = SingMuxClient::with_windows(capped(1), dial, tasks, None);
        let scope = Default::default();
        let mut first = Box::pin(client.offer(&scope));
        let handoff = async {
            assert!(first.as_mut().now_or_never().is_none());
            in_chain(
                "second",
                traced(async {
                    let mut second = pin!(client.offer(&scope));
                    assert!(second.as_mut().now_or_never().is_none());
                    drop(first);
                    assert!(second.await.is_err());
                    note_query(8);
                    assert_eq!(lock(&client.pool).dials, 1);
                }),
            )
            .await
        };
        let ((), second_ids) = if let Some(name) = creator {
            let (result, ids) = in_chain(name, traced(handoff)).await;
            assert_eq!(ids, [7]);
            result
        } else {
            handoff.await
        };
        assert_eq!(second_ids, [8]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_dial_goes_on_while_any_caller_still_waits_for_it() {
    let (client, dials) = slow_dials(capped(1), false);
    let (early, patient) = tokio::join!(timeout(DIAL / 3, open(&client)), open(&client));
    assert!(early.is_err());
    patient.unwrap();
    assert_eq!(dials.started(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_dial_every_caller_gave_up_on_leaves_no_session() {
    let (client, dials) = slow_dials(capped(1), false);
    let (first, second) = tokio::join!(
        timeout(DIAL / 3, open(&client)),
        timeout(DIAL / 2, open(&client))
    );
    assert!(first.is_err() && second.is_err());
    sleep(2 * DIAL).await;
    assert_eq!(dials.connected.load(Ordering::SeqCst), 0);
    assert!(lock(&client.pool).sessions.is_empty());
    open(&client).await.unwrap();
    assert_eq!(dials.started(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_dial_fails_every_caller_that_waited_for_it() {
    let (client, dials) = slow_dials(capped(1), true);
    for stream in open_all(&client, 5).await {
        let kind = stream.err().map(|err| err.kind());
        assert_eq!(kind, Some(io::ErrorKind::ConnectionRefused));
    }
    assert_eq!(dials.started(), 2, "one dial for each attempt");
}

#[tokio::test(start_paused = true)]
async fn a_reset_during_a_dial_sends_its_callers_straight_to_a_new_one() {
    let (client, dials) = slow_dials(capped(1), false);
    let start = Instant::now();
    let (streams, ()) = tokio::join!(open_all(&client, 5), async {
        sleep(DIAL / 3).await;
        client.reset();
    });
    assert!(streams.iter().all(Result::is_ok));
    let new_dial_only = DIAL / 3 + DIAL;
    assert!(
        start.elapsed() < new_dial_only + DIAL / 3,
        "{:?}",
        start.elapsed()
    );
    assert_eq!(dials.started(), 2);
    assert_eq!(dials.connected.load(Ordering::SeqCst), 1);
    assert_eq!(lock(&client.pool).sessions.len(), 1);
}

#[tokio::test]
async fn reset_evicts_synchronously_cancels_the_dial_in_flight_and_keeps_the_post_reset_session() {
    use std::sync::Mutex;

    let connections = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let entered = Arc::new(Mutex::new(Some(entered_tx)));
    let release = Arc::new(Mutex::new(Some(release_rx)));
    let closed_peers = Arc::new(AtomicUsize::new(0));
    let dial: MuxDialFn = {
        let connections = connections.clone();
        let entered = entered.clone();
        let release = release.clone();
        let closed_peers = closed_peers.clone();
        Arc::new(move |_| {
            let connections = connections.clone();
            let entered = entered.clone();
            let release = release.clone();
            let closed_peers = closed_peers.clone();
            Box::pin(async move {
                let idx = connections.fetch_add(1, Ordering::SeqCst);
                if idx == 1 {
                    let tx = lock(&entered).take();
                    if let Some(tx) = tx {
                        let _ = tx.send(());
                    }
                    let rx = lock(&release).take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                }
                let (near, far) = duplex(64 * 1024);
                tokio::spawn(async move {
                    let _ = serve_session(
                        Box::new(far),
                        false,
                        &Tasks::current(Default::default(), Default::default()),
                        Arc::new(|_, mut stream| {
                            Box::pin(async move {
                                let mut buf = [0u8; 64];
                                while let Ok(n) = stream.read(&mut buf).await {
                                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                                        break;
                                    }
                                }
                            })
                        }),
                    )
                    .await;
                    closed_peers.fetch_add(1, Ordering::SeqCst);
                });
                Ok(Box::new(near) as BoxStream)
            })
        })
    };

    let options = SingMuxOptions {
        protocol: MuxProtocol::Smux,
        max_streams: 1,
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);

    let mut first = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    first.write_all(b"ping").await.unwrap();
    let mut reply = [0u8; 4];
    first.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ping");
    assert_eq!(lock(&client.pool).sessions.len(), 1);

    // Second connect forces a new dial and pauses in it.
    let c2 = client.clone();
    let t2 = target.clone();
    let second_task = tokio::spawn(async move { c2.connect_tcp(&t2, &Default::default()).await });
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("second dial entered")
        .unwrap();

    // Synchronous reset must not block on that dial and must evict session #0 immediately.
    client.reset();
    assert_eq!(lock(&client.pool).sessions.len(), 0);
    let mut probe = [0u8; 1];
    let end = tokio::time::timeout(Duration::from_secs(2), first.read(&mut probe))
        .await
        .expect("evicted session stream ends immediately");
    assert!(
        matches!(end, Ok(0) | Err(_)),
        "evicted session stream must close immediately: {end:?}"
    );
    assert!(lock(&client.pool).sessions.is_empty());

    // The pre-reset dial is cancelled where it stands, and its caller dials session #2.
    let mut second = tokio::time::timeout(Duration::from_secs(5), second_task)
        .await
        .expect("second connect completed")
        .unwrap()
        .unwrap();
    assert!(release_tx.is_closed(), "the pre-reset dial is still alive");
    assert_eq!(connections.load(Ordering::SeqCst), 3);
    assert_eq!(lock(&client.pool).sessions.len(), 1);
    tokio::time::timeout(Duration::from_secs(2), async {
        while closed_peers.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("pre-reset session #0 must close");
    assert_eq!(closed_peers.load(Ordering::SeqCst), 1);
    second.write_all(b"post").await.unwrap();
    second.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"post");

    // Reusing after dropping `second` stays on session #2 (not closed by the prior reset).
    drop(second);
    let mut third = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    assert_eq!(connections.load(Ordering::SeqCst), 3);
    third.write_all(b"keep").await.unwrap();
    third.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"keep");
    drop((first, third));
}

struct Admitting(bool);

impl MuxSession for Admitting {
    fn reserve(&self) -> crate::h2io::StreamGuard {
        crate::h2io::reserve_stream(&Arc::default())
    }

    fn open_reserved(
        &self,
        _: crate::h2io::StreamGuard,
    ) -> futures_util::future::BoxFuture<'_, io::Result<BoxStream>> {
        Box::pin(async { Err(io::Error::other("stub session")) })
    }

    fn streams(&self) -> usize {
        0
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn close(&self) {}

    fn can_take_new_request(&self) -> bool {
        self.0
    }
}

#[tokio::test]
async fn brutal_passes_over_a_session_that_takes_no_more_streams() {
    let dial: MuxDialFn = Arc::new(|_| Box::pin(async { Err(io::Error::other("unused")) }));
    let options = SingMuxOptions {
        brutal: Some(Brutal {
            send_bps: 1,
            receive_bps: 1,
        }),
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        Tasks::current(Default::default(), Default::default()),
        None,
    );
    let draining: Arc<dyn MuxSession> = Arc::new(Admitting(false));
    lock(&client.pool).sessions.push(draining.clone());
    let scope = Default::default();
    assert!(client.offer(&scope).await.is_err(), "no dial was made");
    let open: Arc<dyn MuxSession> = Arc::new(Admitting(true));
    lock(&client.pool).sessions.push(open.clone());
    let (picked, _) = client.offer(&scope).await.ok().unwrap();
    assert!(Arc::ptr_eq(&picked, &open));
}

struct AdmitsLater(std::sync::atomic::AtomicBool);

impl MuxSession for AdmitsLater {
    fn reserve(&self) -> crate::h2io::StreamGuard {
        crate::h2io::reserve_stream(&Arc::default())
    }

    fn open_reserved(
        &self,
        _: crate::h2io::StreamGuard,
    ) -> futures_util::future::BoxFuture<'_, io::Result<BoxStream>> {
        Box::pin(async { Err(io::Error::other("stub session")) })
    }

    fn streams(&self) -> usize {
        0
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn close(&self) {}

    fn can_take_new_request(&self) -> bool {
        self.0.swap(true, std::sync::atomic::Ordering::SeqCst)
    }
}

struct Unanswered;

impl MuxSession for Unanswered {
    fn reserve(&self) -> crate::h2io::StreamGuard {
        crate::h2io::reserve_stream(&Arc::default())
    }

    fn open_reserved(
        &self,
        _: crate::h2io::StreamGuard,
    ) -> futures_util::future::BoxFuture<'_, io::Result<BoxStream>> {
        Box::pin(async { Err(io::Error::other("stub session")) })
    }

    fn streams(&self) -> usize {
        0
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn close(&self) {}

    fn reset_unanswered(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn only_brutal_picks_a_session_whose_reset_is_unanswered() {
    for brutal in [true, false] {
        let dial: MuxDialFn = Arc::new(|_| Box::pin(async { Err(io::Error::other("unused")) }));
        let options = SingMuxOptions {
            brutal: brutal.then_some(Brutal {
                send_bps: 1,
                receive_bps: 1,
            }),
            ..SingMuxOptions::default()
        };
        let client = SingMuxClient::with_windows(
            options,
            dial,
            Tasks::current(Default::default(), Default::default()),
            None,
        );
        lock(&client.pool).sessions.push(Arc::new(Unanswered));
        let picked = client.offer(&Default::default()).await.is_ok();
        assert_eq!(picked, brutal);
    }
}

#[tokio::test]
async fn brutal_asks_each_session_once_per_pick() {
    let dial: MuxDialFn = Arc::new(|_| Box::pin(async { Err(io::Error::other("unused")) }));
    let options = SingMuxOptions {
        brutal: Some(Brutal {
            send_bps: 1,
            receive_bps: 1,
        }),
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        Tasks::current(Default::default(), Default::default()),
        None,
    );
    let session: Arc<dyn MuxSession> =
        Arc::new(AdmitsLater(std::sync::atomic::AtomicBool::new(false)));
    lock(&client.pool).sessions.push(session);
    let scope = Default::default();
    assert!(client.offer(&scope).await.is_err(), "no dial was made");
}

/// Returns the client and how many sessions it dialled.
async fn after_an_unanswered_open(
    peer: fn(tokio::io::DuplexStream),
) -> (Arc<SingMuxClient>, usize) {
    let dials = Arc::new(AtomicUsize::new(0));
    let dial: MuxDialFn = {
        let dials = dials.clone();
        Arc::new(move |_| {
            dials.fetch_add(1, Ordering::SeqCst);
            let (near, far) = duplex(1 << 16);
            peer(far);
            Box::pin(async move { Ok(Box::new(near) as BoxStream) })
        })
    };
    let client = SingMuxClient::with_windows(
        SingMuxOptions::default(),
        dial,
        Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);
    let mut first = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    let err = first.read(&mut [0u8; 1]).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    drop(first);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let _second = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    let dialled = dials.load(Ordering::SeqCst);
    (client, dialled)
}

#[tokio::test(start_paused = true)]
async fn a_session_that_answers_neither_an_open_nor_a_ping_is_not_picked_again() {
    let deaf = |mut far: tokio::io::DuplexStream| {
        tokio::spawn(async move { tokio::io::copy(&mut far, &mut tokio::io::sink()).await });
    };
    let start = tokio::time::Instant::now();
    let (client, dials) = after_an_unanswered_open(deaf).await;
    assert_eq!(dials, 2);
    let silent = lock(&client.pool).sessions[0].clone();
    for (second, closed) in [(44, false), (46, true)] {
        // Not `sleep`: a driver that spins would keep the paused clock from advancing by itself.
        while start.elapsed() < Duration::from_secs(second) {
            tokio::time::advance(Duration::from_secs(1)).await;
            // `advance` returns before the tasks its timers woke have run.
            tokio::task::yield_now().await;
        }
        assert_eq!(silent.is_closed(), closed, "at {second} s");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_answers_the_ping_after_an_unanswered_open_is_reused() {
    let answers_pings_only = |mut far: tokio::io::DuplexStream| {
        tokio::spawn(async move {
            far.read_exact(&mut [0u8; 2]).await.unwrap();
            let mut conn = h2::server::handshake::<_>(far).await.unwrap();
            let mut unanswered: Vec<(_, h2::server::SendResponse<bytes::Bytes>)> = Vec::new();
            while let Some(Ok(stream)) = conn.accept().await {
                unanswered.push(stream);
            }
        });
    };
    let (_client, dials) = after_an_unanswered_open(answers_pings_only).await;
    assert_eq!(dials, 1);
}
