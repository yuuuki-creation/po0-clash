use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use concord_common::{Attached, DirectIo, OwnedTcp, Stream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use super::*;

struct Stack {
    socket: Option<OwnedTcp>,
    down: Arc<AtomicU64>,
    done: oneshot::Receiver<io::Result<()>>,
}

impl Attached for Stack {
    fn moved(&self) -> (u64, u64) {
        (0, self.down.load(Ordering::Relaxed))
    }

    fn poll_done(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.done).poll(cx).map(Result::unwrap)
    }
}

struct Local(Option<Stack>);

impl Stream for Local {
    fn direct(&mut self) -> Option<&mut dyn DirectIo> {
        Some(self)
    }
}

impl DirectIo for Local {
    fn attach_owned(&mut self, socket: &mut Option<OwnedTcp>) -> Option<Box<dyn Attached>> {
        let mut stack = self.0.take()?;
        stack.socket = socket.take();
        Some(Box::new(stack))
    }

    fn poll_send_to(&mut self, _: &mut Context<'_>, _: &TcpStream) -> Poll<io::Result<usize>> {
        unreachable!()
    }

    fn poll_recv_from(&mut self, _: &mut Context<'_>, _: &TcpStream) -> Poll<io::Result<usize>> {
        unreachable!()
    }
}

impl AsyncRead for Local {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        unreachable!()
    }
}

impl AsyncWrite for Local {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<io::Result<usize>> {
        unreachable!()
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        unreachable!()
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        unreachable!()
    }
}

#[derive(Clone, Copy, Debug)]
enum Report {
    Tick,
    Eof,
    Error,
    Cancel,
}

async fn attached(meter: &SmartMeter<'_>, socket: TcpStream, report: Report) -> RelayOutcome {
    let (finish, done) = oneshot::channel();
    let down = Arc::<AtomicU64>::default();
    let local = Local(Some(Stack {
        socket: None,
        down: down.clone(),
        done,
    }));
    let record = meter.tracked.record.clone();
    let cancel = record.cancel.clone();
    let engine = tokio::spawn(async move {
        tokio::time::advance(Duration::from_millis(50)).await;
        down.store(3, Ordering::Relaxed);
        assert_eq!(record.download.load(Ordering::Relaxed), 0);
        if matches!(report, Report::Tick) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            assert_eq!(record.download.load(Ordering::Relaxed), 3);
            down.store(7, Ordering::Relaxed);
        } else {
            tokio::time::advance(Duration::from_millis(850)).await;
            assert_eq!(record.download.load(Ordering::Relaxed), 0);
        }
        match report {
            Report::Tick | Report::Eof => finish.send(Ok(())).unwrap(),
            Report::Error => finish
                .send(Err(io::ErrorKind::ConnectionReset.into()))
                .unwrap(),
            Report::Cancel => record.cancel.cancel(),
        }
    });
    let outcome = concord_net::relay(Box::new(local), Box::new(socket), meter, &cancel).await;
    engine.await.unwrap();
    assert!(matches!(
        (report, &outcome.end),
        (Report::Tick | Report::Eof, RelayEnd::Eof)
            | (Report::Error, RelayEnd::Error(_))
            | (Report::Cancel, RelayEnd::Cancelled)
    ));
    let expected = if matches!(report, Report::Tick) { 7 } else { 3 };
    assert_eq!(outcome.download, expected);
    assert_eq!(
        meter.tracked.record.download.load(Ordering::Relaxed),
        expected
    );
    outcome
}

#[tokio::test]
async fn a_fast_attached_reply_reported_late_cannot_move_the_site() {
    let mut sockets = Vec::new();
    let reports = [Report::Tick, Report::Eof, Report::Error, Report::Cancel];
    for _ in 0..2 * reports.len() {
        sockets.push(concord_test_support::tcp_pair().await);
    }
    tokio::time::pause();
    let (tunnel, runtime) = smart_tunnel(None).await;
    let group = runtime.outbounds.group("s").unwrap();
    let mut flow = crate::tcp::inner_flow(&Address::new("x.org", 443), Network::Tcp, None);
    let decision = crate::tcp::route_traced(&runtime, &mut flow, &runtime.live())
        .await
        .unwrap();
    let record = || crate::tcp::new_record(&flow, &decision, String::new(), None);
    let start = || {
        classify(
            runtime
                .outbounds
                .smart_flow(&decision.chain, &Arc::from("x.org"))
                .unwrap(),
            &[TLS_RECORD],
        )
    };
    let timed = async |ms| {
        let tap = start();
        let registration = tunnel.inner().table.register(record(), 0);
        let meter = SmartMeter {
            tracked: registration.tracked(),
            flow: &tap,
        };
        let (mut client, local) = tokio::io::duplex(64);
        let (remote, mut peer) = tokio::io::duplex(64);
        let traffic = async move {
            client.write_u8(TLS_RECORD).await.unwrap();
            client.shutdown().await.unwrap();
            assert_eq!(peer.read_u8().await.unwrap(), TLS_RECORD);
            tokio::time::advance(Duration::from_millis(ms)).await;
            peer.write_u8(1).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), 1);
        };
        let cancel = &meter.tracked.record.cancel;
        let (outcome, ()) = tokio::join!(
            concord_net::relay(Box::new(local), Box::new(remote), &meter, cancel),
            traffic
        );
        assert!(matches!(outcome.end, RelayEnd::Eof));
        tap.finish(flow_end(&outcome, registration.tracked().record.start));
    };
    timed(50).await;
    for report in reports {
        for _ in 0..2 {
            let (socket, _peer) = sockets.pop().unwrap();
            let tap = start();
            let registration = tunnel.inner().table.register(record(), 0);
            let meter = SmartMeter {
                tracked: registration.tracked(),
                flow: &tap,
            };
            meter.on_upload(1);
            let outcome = attached(&meter, socket, report).await;
            tap.finish(flow_end(&outcome, registration.tracked().record.start));
            assert_eq!(group.now(&flow.meta), "DIRECT", "{report:?}");
        }
    }
    timed(1001).await;
    assert_eq!(group.now(&flow.meta), "DIRECT");
    timed(1001).await;
    assert_eq!(group.now(&flow.meta), "backup");
}

struct Resetting;

impl Stream for Resetting {}

impl AsyncRead for Resetting {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
    }
}

impl AsyncWrite for Resetting {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<io::Result<usize>> {
        Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn moves_the_site_after_a_reset(remote_resets: bool) -> bool {
    let (tunnel, runtime) = smart_tunnel(None).await;
    let group = runtime.outbounds.group("s").unwrap();
    let mut flow = crate::tcp::inner_flow(&Address::new("x.org", 443), Network::Tcp, None);
    let decision = crate::tcp::route_traced(&runtime, &mut flow, &runtime.live())
        .await
        .unwrap();
    let tap = classify(
        runtime
            .outbounds
            .smart_flow(&decision.chain, &Arc::from("x.org"))
            .unwrap(),
        &[TLS_RECORD],
    );
    let record = crate::tcp::new_record(&flow, &decision, String::new(), None);
    let registration = tunnel.inner().table.register(record, 0);
    let meter = SmartMeter {
        tracked: registration.tracked(),
        flow: &tap,
    };
    let (idle, _peer) = tokio::io::duplex(64);
    let (local, remote): (BoxStream, BoxStream) = if remote_resets {
        (Box::new(idle), Box::new(Resetting))
    } else {
        (Box::new(Resetting), Box::new(idle))
    };
    let outcome = concord_net::relay(local, remote, &meter, &meter.tracked.record.cancel).await;
    assert!(matches!(
        outcome.end,
        RelayEnd::Error(_) | RelayEnd::SecondFailed(_)
    ));
    tap.finish(flow_end(&outcome, registration.tracked().record.start));
    tokio::time::sleep(DIAL_TIMEOUT).await;
    group.now(&flow.meta) == "backup"
}

#[tokio::test(start_paused = true)]
async fn a_proxy_reset_before_the_reply_moves_the_site() {
    assert!(moves_the_site_after_a_reset(true).await);
}

#[tokio::test(start_paused = true)]
async fn a_client_reset_before_the_reply_leaves_the_site() {
    assert!(!moves_the_site_after_a_reset(false).await);
}

#[tokio::test(start_paused = true)]
async fn a_download_report_breaks_a_failure_streak_before_the_flow_ends() {
    let (tunnel, runtime) = smart_tunnel(None).await;
    let group = runtime.outbounds.group("s").unwrap();
    let mut flow = crate::tcp::inner_flow(&Address::new("x.org", 443), Network::Tcp, None);
    let decision = crate::tcp::route_traced(&runtime, &mut flow, &runtime.live())
        .await
        .unwrap();
    let tap = runtime
        .outbounds
        .smart_flow(&decision.chain, &Arc::from("x.org"))
        .unwrap()
        .with_tls(true);
    let record = crate::tcp::new_record(&flow, &decision, String::new(), None);
    let registration = tunnel.inner().table.register(record, 0);
    let meter = SmartMeter {
        tracked: registration.tracked(),
        flow: &tap,
    };
    let fail = || {
        runtime.outbounds.smart_dial_failed(
            runtime.outbounds.network_epoch(),
            &decision.chain,
            None,
            &io::ErrorKind::TimedOut.into(),
            DIAL_TIMEOUT,
            true,
        )
    };
    meter.on_upload(1);
    fail();
    meter.on_reported_download(3);
    for _ in 1..5 {
        fail();
    }
    assert_eq!(group.now(&flow.meta), "DIRECT");
    fail();
    assert_eq!(group.now(&flow.meta), "backup");
    tap.finish(FlowEnd {
        download: 3,
        remote_first: None,
        cancelled: false,
        remote_failed: None,
    });
}
