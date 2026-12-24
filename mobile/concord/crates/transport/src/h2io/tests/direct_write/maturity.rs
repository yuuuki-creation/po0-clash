//! Split-I/O maturity contracts (EVAL-H2-SPLIT gaps 1–7 + mutex poison recovery):
//! deterministic coordination via channels/notifies/paused time, without wall-clock sleeps.

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use concord_common::stream_buffer::StreamBuffer;
use concord_common::{BoxRead, BoxStream, Stream, Tasks};
use h2::Reason;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, duplex};
use tokio::sync::{Barrier, Notify, oneshot};

use super::*;

struct ReadFailStream {
    read: BoxRead,
    fail: Arc<Mutex<ReadFailState>>,
}

struct ReadFailState {
    err: Option<io::ErrorKind>,
    waker: Option<Waker>,
}

impl AsyncRead for ReadFailStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut s = lock(&self.fail);
        if let Some(kind) = s.err.take() {
            return Poll::Ready(Err(io::Error::from(kind)));
        }
        s.waker = Some(cx.waker().clone());
        drop(s);
        Pin::new(&mut *self.read).poll_read(cx, buf)
    }
}

struct DropSignalWrite {
    inner: BoxWrite,
    dropped: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl AsyncWrite for DropSignalWrite {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

impl Drop for DropSignalWrite {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }
}

fn echo_server(server_io: DuplexStream) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let Ok(mut send) = respond.send_response(http::Response::new(()), false) else {
                continue;
            };
            tokio::spawn(async move {
                let mut body = req.into_body();
                let mut got = Vec::new();
                while let Some(Ok(chunk)) = body.data().await {
                    let _ = body.flow_control().release_capacity(chunk.len());
                    got.extend_from_slice(&chunk);
                }
                let _ = send.send_data(Bytes::from(got), true);
            });
        }
    })
}

/// Gap 1 (Problem 1): abandoning a `Pending` write/flush while keeping `SendStream` alive must
/// not stall connection control frames, sibling streams, or `Closing`.
#[tokio::test]
async fn abandoned_pending_write_does_not_stall_control_sibling_or_closing() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let (ping_tx, ping_rx) = oneshot::channel::<()>();
    let (pong_tx, pong_rx) = oneshot::channel::<()>();
    let (close_tx, close_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let mut ping_pong = conn.ping_pong().unwrap();
        let (req1, mut resp1) = conn.accept().await.unwrap().unwrap();
        let _s1 = resp1.send_response(http::Response::new(()), false).unwrap();
        let mut body1 = req1.into_body();

        let (req2, mut resp2) = conn.accept().await.unwrap().unwrap();
        let mut s2 = resp2.send_response(http::Response::new(()), false).unwrap();
        let echo2 = tokio::spawn(async move {
            let mut b2 = req2.into_body();
            let mut got = Vec::new();
            while let Some(Ok(chunk)) = b2.data().await {
                let _ = b2.flow_control().release_capacity(chunk.len());
                got.extend_from_slice(&chunk);
            }
            s2.send_data(Bytes::from(got), true).unwrap();
        });

        let ping_task = tokio::spawn(async move {
            let _ = ping_rx.await;
            ping_pong.ping(h2::Ping::opaque()).await.unwrap();
            let _ = pong_tx.send(());
        });
        let drain1 = tokio::spawn(async move {
            if let Some(Ok(chunk)) = body1.data().await {
                let _ = body1.flow_control().release_capacity(chunk.len());
            }
        });

        let mut close_rx = close_rx;
        let mut closed = false;
        loop {
            tokio::select! {
                next = conn.accept() => {
                    if next.is_none() {
                        break;
                    }
                }
                _ = &mut close_rx, if !closed => {
                    closed = true;
                    conn.abrupt_shutdown(Reason::NO_ERROR);
                }
            }
        }
        let _ = ping_task.await;
        let _ = echo2.await;
        let _ = drain1.await;
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let (r1, s1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let (r2, s2) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body1 = H2Body::new(s1, Incoming::Body(r1.await.unwrap().into_body()));
    let mut body2 = H2Body::new(s2, Incoming::Body(r2.await.unwrap().into_body()));

    let paused = ctrl.pause_flush_and_notify();
    body1.write_all(b"abandoned-frame").await.unwrap();
    {
        let mut flush1 = Box::pin(body1.flush());
        tokio::select! {
            res = &mut flush1 => panic!("flush completed while paused: {res:?}"),
            _ = paused => {}
        }
        // Drop `flush1` while keeping `body1` (and its `SendStream`) alive!
    }
    ctrl.set_flush_paused(false);

    // Control frames (PING/PONG) must complete promptly without polling `body1`.
    ping_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), pong_rx)
        .await
        .expect("PONG stalled behind abandoned stream")
        .unwrap();

    // Sibling stream 2 must make full round-trip progress without polling `body1`.
    let got2 = tokio::time::timeout(Duration::from_secs(3), async {
        body2.write_all(b"sibling-ok").await.unwrap();
        body2.shutdown().await.unwrap();
        let mut got = Vec::new();
        body2.read_to_end(&mut got).await.unwrap();
        got
    })
    .await
    .expect("sibling stream stalled behind abandoned stream");
    assert_eq!(got2, b"sibling-ok");

    // Closing must finish without dropping or polling `body1`.
    close_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), driver)
        .await
        .expect("SplitConnection Closing stalled behind abandoned stream")
        .unwrap()
        .ok();

    drop(body1);
    drop(sender);
    let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
}

/// Gap 2: read-half `ConnectionReset` while a writer is parked propagates the real error kind to
/// the driver and woken/next writers and drops the write half once `SplitConnection` ends.
#[tokio::test]
async fn read_half_connection_reset_propagates_error_and_closes_write_half() {
    let (client_near, server_io) = duplex(1 << 16);
    let (raw_read, raw_write) = tokio::io::split(client_near);
    let ctrl = WriteControl::new();
    let fail = Arc::new(Mutex::new(ReadFailState {
        err: None,
        waker: None,
    }));
    let write_dropped = Arc::new(AtomicBool::new(false));
    let drop_notify = Arc::new(Notify::new());

    let client_io: BoxStream = Box::new(SplitPairStream {
        read: Some(Box::new(ReadFailStream {
            read: Box::new(raw_read),
            fail: fail.clone(),
        })),
        write: Some(Box::new(DropSignalWrite {
            inner: Box::new(ControlledWrite {
                inner: Box::new(raw_write),
                ctrl: ctrl.clone(),
            }),
            dropped: write_dropped.clone(),
            notify: drop_notify.clone(),
        })),
    });

    let server = echo_server(server_io);
    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let mut conn = Box::pin(conn);
    let driver = tokio::spawn(async move {
        let result = (&mut conn).await;
        (conn, result)
    });

    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

    let paused = ctrl.pause_flush_and_notify();
    body.write_all(b"in-flight").await.unwrap();
    let flush_task = tokio::spawn(async move {
        let err = body
            .flush()
            .await
            .expect_err("flush must fail on read reset");
        (body, err)
    });
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("flush should park")
        .unwrap();

    // Inject ConnectionReset on the read half while the write flush is paused.
    {
        let mut s = lock(&fail);
        s.err = Some(io::ErrorKind::ConnectionReset);
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    let (conn, result) = tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("driver should exit on read reset")
        .unwrap();
    let driver_err = result.expect_err("driver should return ConnectionReset");
    assert_eq!(
        driver_err.get_io().map(io::Error::kind),
        Some(io::ErrorKind::ConnectionReset)
    );
    assert!(
        write_dropped.load(Ordering::Acquire),
        "the failed connection closes the write half before it is dropped"
    );
    drop(conn);

    let (_body, flush_err) = tokio::time::timeout(Duration::from_secs(2), flush_task)
        .await
        .expect("parked flush must wake after read reset")
        .unwrap();
    assert_eq!(flush_err.kind(), io::ErrorKind::ConnectionReset);

    drop(sender);
    server.abort();
}

/// Gap 3: `drive` periodic PING timeout drops `SplitConnection` and sends FIN to peer.
#[tokio::test(start_paused = true)]
async fn drive_periodic_ping_timeout_drops_connection_and_sends_fin() {
    let (near, mut far) = duplex(1 << 16);
    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        far.read_exact(&mut preface).await.unwrap();
        far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();
        let mut frames = Vec::new();
        while let Ok(frame) = read_raw_frame(&mut far).await {
            frames.push(frame);
        }
        frames
    });

    let tasks = Tasks::current(Default::default(), Default::default());
    let (sender, activity) = spawn_handshake(
        &client_builder_within(None),
        Box::new(near),
        &tasks,
        Some(Duration::from_secs(10)),
    )
    .await
    .unwrap();

    // Sleep under paused time so `drive` registers and fires its 10s idle timer (sending PING)
    // and then hits the 15s PONG timeout deterministically.
    tokio::time::sleep(Duration::from_secs(11)).await;
    tokio::time::sleep(Duration::from_secs(16)).await;

    let frames = tokio::time::timeout(Duration::from_secs(2), peer)
        .await
        .expect("peer should observe FIN after periodic PING timeout")
        .unwrap();
    assert!(activity.ended());
    assert!(
        frames
            .iter()
            .any(|(kind, flags, _)| *kind == 6 && *flags == 0),
        "expected outbound PING before timeout, frames={frames:?}"
    );
    drop(sender);
}

/// Gap 4a (multi-thread, no sleep): concurrent `SplitConnection` close wakes active flush and
/// queued writer and closes the write half.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mt_drop_wakes_active_flush_and_queued_writers_without_sleep() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = echo_server(server_io);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (sender, activity) = checked_handshake(&client_builder_within(None), client_io, &tasks)
        .await
        .unwrap();

    let (r1, s1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let (r2, s2) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body1 = H2Body::new(s1, Incoming::Body(r1.await.unwrap().into_body()));
    let mut body2 = H2Body::new(s2, Incoming::Body(r2.await.unwrap().into_body()));

    let paused = ctrl.pause_and_notify();
    let t1 = tokio::spawn(async move {
        body1.write_all(&[1u8; 1024]).await?;
        body1.flush().await
    });
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("t1 should park on paused write")
        .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let b2 = barrier.clone();
    let t2 = tokio::spawn(async move {
        b2.wait().await;
        body2.write(&[2u8; 1024]).await
    });
    barrier.wait().await;
    activity.close();

    assert!(
        tokio::time::timeout(Duration::from_secs(2), t1)
            .await
            .expect("t1 must wake")
            .unwrap()
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(2), t2)
            .await
            .expect("t2 must wake")
            .unwrap()
            .is_err()
    );
    drop(sender);
    server.abort();
}

/// Gap 4b (multi-thread, no sleep): write I/O error on worker thread propagates its real
/// `ErrorKind` to `SplitConnection` rather than `BrokenPipe`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mt_write_io_error_reaches_driver_with_real_error_kind() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = echo_server(server_io);
    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

    let paused = ctrl.pause_flush_and_notify();
    body.write_all(&[9u8; 1024]).await.unwrap();
    let flush = tokio::spawn(async move { body.flush().await });
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("flush should park")
        .unwrap();

    ctrl.inject_error(io::ErrorKind::ConnectionReset);

    let flush_err = tokio::time::timeout(Duration::from_secs(2), flush)
        .await
        .expect("flush must fail")
        .unwrap()
        .expect_err("expected ConnectionReset on flush");
    assert_eq!(flush_err.kind(), io::ErrorKind::ConnectionReset);

    let driver_err = tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("driver must exit on write error")
        .unwrap()
        .expect_err("expected ConnectionReset on driver");
    assert_eq!(
        driver_err.get_io().map(io::Error::kind),
        Some(io::ErrorKind::ConnectionReset)
    );
    drop(sender);
    server.abort();
}

/// Gap 4c + NHP ① (multi-thread, no sleep): protocol error (`shut_out_streams`) records
/// `conn_error` BEFORE waking blocked writers so woken writers observe `FLOW_CONTROL_ERROR`
/// (never `BrokenPipe`) while `SETTINGS ACK` and `GOAWAY` still flush in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mt_protocol_error_records_conn_error_before_waking_writers() {
    let (near, mut far) = duplex(1 << 16);
    let (raw_read, raw_write) = tokio::io::split(near);
    let ctrl = WriteControl::new();
    let client_io: BoxStream = Box::new(SplitPairStream {
        read: Some(Box::new(raw_read)),
        write: Some(Box::new(ControlledWrite {
            inner: Box::new(raw_write),
            ctrl: ctrl.clone(),
        })),
    });

    let (idle_tx, idle_rx) = oneshot::channel::<()>();
    let (trigger_tx, trigger_rx) = oneshot::channel::<()>();
    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        far.read_exact(&mut preface).await.unwrap();
        far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();

        // Past its SETTINGS ACK and first DATA the client has nothing of its own left to write.
        let mut seen = Vec::new();
        while !(seen.iter().any(|(k, f, _)| *k == 4 && *f & 1 == 1)
            && seen.iter().any(|(k, _, _)| *k == 0))
        {
            seen.push(read_raw_frame(&mut far).await.unwrap());
        }
        idle_tx.send(()).unwrap();
        trigger_rx.await.unwrap();

        let inc: u32 = 0x7fff_ffff - 65_535;
        let mut wu = [0, 0, 4, 8, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        wu[9..13].copy_from_slice(&inc.to_be_bytes());
        far.write_all(&wu).await.unwrap();
        let mut settings = [0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0];
        settings[11..15].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
        far.write_all(&settings).await.unwrap();
        while let Ok(frame) = read_raw_frame(&mut far).await {
            seen.push(frame);
        }
        seen
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (_resp, mut send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();

    let step = Duration::from_secs(2);
    tokio::time::timeout(
        step,
        poll_fn(|cx| send.poll_write_direct(cx, 1, false, |_| Bytes::from_static(b"x"))),
    )
    .await
    .expect("first write")
    .unwrap();
    tokio::time::timeout(step, idle_rx)
        .await
        .expect("peer should read the SETTINGS ACK and the first DATA")
        .unwrap();

    let held = ctrl.pause_flush_of_next_write();
    tokio::time::timeout(
        step,
        poll_fn(|cx| send.poll_write_direct(cx, 4, false, |_| Bytes::from_static(b"abcd"))),
    )
    .await
    .expect("a held flush does not hold the write that filled it")
    .unwrap();
    tokio::time::timeout(step, held)
        .await
        .expect("that frame's flush should be held")
        .unwrap();

    let (parked_tx, parked_rx) = oneshot::channel::<()>();
    let (failed_tx, failed_rx) = oneshot::channel();
    // On a thread of its own, so the connection task's wake runs it while that task still runs;
    // on a worker it would wait in the waker's slot until the error had long been recorded.
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let mut parked_tx = Some(parked_tx);
            loop {
                let write = poll_fn(|cx| {
                    let polled = send.poll_write_direct(cx, 1, false, |_| Bytes::from_static(b"a"));
                    if polled.is_pending()
                        && let Some(tx) = parked_tx.take()
                    {
                        let _ = tx.send(());
                    }
                    polled
                });
                if let Err(err) = write.await {
                    let _ = failed_tx.send(err);
                    return;
                }
            }
        });
    });
    tokio::time::timeout(step, parked_rx)
        .await
        .expect("writer should park behind the held flush")
        .unwrap();

    trigger_tx.send(()).unwrap();
    ctrl.set_flush_paused(false);

    let writer_err = tokio::time::timeout(Duration::from_secs(2), failed_rx)
        .await
        .expect("writer must wake on protocol error")
        .unwrap();
    assert_eq!(
        writer_err.reason(),
        Some(Reason::FLOW_CONTROL_ERROR),
        "expected FLOW_CONTROL_ERROR (never BrokenPipe), got {writer_err:?}"
    );

    let driver_err = tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("driver must exit on protocol error")
        .unwrap()
        .expect_err("expected FLOW_CONTROL_ERROR from driver");
    assert_eq!(driver_err.reason(), Some(Reason::FLOW_CONTROL_ERROR));

    let frames = tokio::time::timeout(Duration::from_secs(2), peer)
        .await
        .expect("peer must observe EOF")
        .unwrap();
    let second_ack_pos = frames
        .iter()
        .enumerate()
        .filter(|(_, (k, f, p))| *k == 4 && (*f & 1) == 1 && p.is_empty())
        .nth(1)
        .expect("expected second SETTINGS ACK")
        .0;
    let goaway_pos = frames
        .iter()
        .enumerate()
        .find(|(_, (k, _, _))| *k == 7)
        .expect("expected GOAWAY")
        .0;
    assert!(goaway_pos > second_ack_pos);
    drop(sender);
}

/// Gap 5: remote error `GOAWAY(INTERNAL_ERROR)` with `last_stream_id` below an in-flight stream
/// rejects the newer stream while the accepted stream completes.
#[tokio::test]
async fn remote_error_goaway_below_in_flight_stream_fails_rejected_and_finishes_accepted() {
    let (near, mut far) = duplex(1 << 16);
    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        far.read_exact(&mut preface).await.unwrap();
        far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();

        let mut headers_seen = 0;
        let mut sent_goaway = false;
        while let Ok((kind, flags, payload)) = read_raw_frame(&mut far).await {
            if kind == 1 {
                headers_seen += 1;
            }
            if headers_seen == 2 && !sent_goaway {
                sent_goaway = true;
                // GOAWAY(last_stream_id = 1, INTERNAL_ERROR = 2)
                let mut goaway = [0, 0, 8, 7, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2];
                far.write_all(&goaway).await.unwrap();
                // Respond 200 OK + DATA "ok" + EOS on accepted stream 1.
                far.write_all(&[0, 0, 1, 1, 4, 0, 0, 0, 1, 0x88])
                    .await
                    .unwrap();
                far.write_all(&[0, 0, 2, 0, 1, 0, 0, 0, 1, b'o', b'k'])
                    .await
                    .unwrap();
                let _ = (&mut goaway, flags, payload);
            }
        }
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), Box::new(near))
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let (r1, s1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let (r3, mut s3) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body1 = H2Body::new(s1, Incoming::Response(r1));
    let mut got1 = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), body1.read_to_end(&mut got1))
        .await
        .expect("accepted stream 1 should receive response")
        .unwrap();
    assert_eq!(got1, b"ok");
    body1.shutdown().await.unwrap();

    // Stream 3 (> last_stream_id = 1) must fail with INTERNAL_ERROR GOAWAY.
    let res3 = tokio::time::timeout(Duration::from_secs(2), r3)
        .await
        .expect("rejected stream 3 must fail")
        .expect_err("stream 3 should receive GOAWAY error");
    assert_eq!(res3.reason(), Some(Reason::INTERNAL_ERROR));
    let write3 = poll_fn(|cx| s3.poll_write_direct(cx, 1, false, |_| Bytes::from_static(b"z")))
        .await
        .expect_err("direct write on rejected stream 3 must fail");
    assert_eq!(write3.reason(), Some(Reason::INTERNAL_ERROR));

    drop(s3);
    drop(body1);
    drop(sender);
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    peer.abort();
}

/// Gap 6: 200 concurrent streams dropping and resetting while some are mid-flush never panic or
/// deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_hundred_concurrent_streams_drop_and_reset_cleanly() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 20);
    ctrl.set_partial_and_pending(256, 3);
    let server = tokio::spawn(async move {
        let mut sb = h2::server::Builder::new();
        sb.max_concurrent_streams(256);
        sb.max_pending_accept_reset_streams(256);
        let mut conn = sb.handshake::<_, Bytes>(server_io).await.unwrap();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let _ = respond.send_response(http::Response::new(()), true);
            tokio::spawn(async move {
                let mut body = req.into_body();
                while let Some(Ok(chunk)) = body.data().await {
                    let _ = body.flow_control().release_capacity(chunk.len());
                }
            });
        }
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    // Wait for server SETTINGS(max_concurrent_streams = 256) by completing 1 probe stream.
    {
        let (resp, send) = sender
            .clone()
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), true)
            .unwrap();
        let _ = resp.await.unwrap();
        drop(send);
    }

    let barrier = Arc::new(Barrier::new(200));
    let mut handles = Vec::with_capacity(200);
    for i in 0..200usize {
        let sender = sender.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            let mut s = sender.ready().await.unwrap();
            let (resp, send) = s.send_request(http::Request::new(()), false).unwrap();
            barrier.wait().await;
            let mut body = H2Body::new(send, Incoming::Response(resp));
            let _ = body.write(&[i as u8; 512]).await;
            if i % 2 == 0 {
                drop(body);
            } else {
                let _ = body.shutdown().await;
            }
        }));
    }

    for h in handles {
        tokio::time::timeout(Duration::from_secs(10), h)
            .await
            .expect("concurrent stream task stalled")
            .unwrap();
    }
    drop(sender);
    tokio::time::timeout(Duration::from_secs(5), driver)
        .await
        .expect("SplitConnection must drain after 200 concurrent stream closes")
        .unwrap()
        .unwrap();
    server.abort();
}

/// Gap 7 (Problem 2): contract-correct `AsyncWrite` and `poll_write_buffer`:
/// - `poll_write(&[])` returns `Ready(Ok(0))` even while a prior frame is mid-flush;
/// - canceling a `Pending` write and retrying with DIFFERENT bytes neither duplicates nor drops.
#[tokio::test]
async fn async_write_replace_buffer_after_pending_and_empty_write_in_flight() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = echo_server(server_io);
    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    // 1. Slice `AsyncWrite::poll_write` contract.
    {
        let (resp, send) = sender
            .clone()
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), false)
            .unwrap();
        let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

        ctrl.set_flush_paused(true);
        // Frame 1 is accepted into `sink` and returns Ready(4) even while flush is paused.
        let n1 = poll_fn(|cx| Pin::new(&mut body).poll_write(cx, b"AAAA"))
            .await
            .unwrap();
        assert_eq!(n1, 4);

        // Empty write while frame 1 is mid-flush must return Ready(Ok(0)).
        let empty = poll_fn(|cx| Pin::new(&mut body).poll_write(cx, &[]))
            .await
            .unwrap();
        assert_eq!(empty, 0);

        // Next non-empty write sees `sink` busy -> returns Pending WITHOUT consuming "BBBB".
        let second_poll = poll_fn(|cx| {
            let p = Pin::new(&mut body).poll_write(cx, b"BBBB");
            Poll::Ready(p)
        })
        .await;
        assert!(matches!(second_poll, Poll::Pending));

        // Unpause and retry with DIFFERENT data "CCCC": must deliver "AAAACCCC" exactly!
        ctrl.set_flush_paused(false);
        body.write_all(b"CCCC").await.unwrap();
        body.shutdown().await.unwrap();
        let mut got = Vec::new();
        body.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"AAAACCCC");
    }

    // 2. Owned `Stream::poll_write_buffer` contract.
    {
        let make_stream_buf = |data: &[u8]| {
            let mut buf = concord_common::stream_buffer::ReadBufferOptions::for_copy(
                Default::default(),
                Default::default(),
            )
            .unwrap()
            .take();
            buf.append(data.len()).unwrap().copy_from_slice(data);
            buf
        };
        let (resp, send) = sender
            .clone()
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), false)
            .unwrap();
        let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

        ctrl.set_flush_paused(true);
        let mut b1 = make_stream_buf(b"1111");
        let n1 = poll_fn(|cx| Pin::new(&mut body).poll_write_buffer(cx, &mut b1))
            .await
            .unwrap();
        assert_eq!(n1, 4);
        assert!(b1.is_empty());

        let mut empty_buf = StreamBuffer::default();
        let n0 = poll_fn(|cx| Pin::new(&mut body).poll_write_buffer(cx, &mut empty_buf))
            .await
            .unwrap();
        assert_eq!(n0, 0);

        let mut b2 = make_stream_buf(b"2222");
        let p2 =
            poll_fn(|cx| Poll::Ready(Pin::new(&mut body).poll_write_buffer(cx, &mut b2))).await;
        assert!(matches!(p2, Poll::Pending));
        assert_eq!(
            b2.as_slice(),
            b"2222",
            "Pending must not consume StreamBuffer"
        );

        ctrl.set_flush_paused(false);
        let mut b3 = make_stream_buf(b"3333");
        let n3 = poll_fn(|cx| Pin::new(&mut body).poll_write_buffer(cx, &mut b3))
            .await
            .unwrap();
        assert_eq!(n3, 4);
        body.shutdown().await.unwrap();
        let mut got = Vec::new();
        body.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"11113333");
    }

    drop(sender);
    tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("driver should finish")
        .unwrap()
        .unwrap();
    server.abort();
}

/// The first to find the mutex poisoned closes the write half; here that is the connection's
/// drop.
#[tokio::test]
async fn poisoned_direct_writer_mutex_still_closes_write_half_on_connection_drop() {
    poisoned_direct_writer(false).await;
}

/// Here it is a sibling's write; the connection, polled afterwards, fails the streams on finding
/// the writer gone.
#[tokio::test]
async fn poisoned_direct_writer_mutex_fails_a_sibling_write() {
    poisoned_direct_writer(true).await;
}

async fn poisoned_direct_writer(sibling_first: bool) {
    let (client_near, mut server_far) = duplex(1 << 16);
    let (raw_read, raw_write) = tokio::io::split(client_near);
    let ctrl = WriteControl::new();
    let write_dropped = Arc::new(AtomicBool::new(false));
    let drop_notify = Arc::new(Notify::new());

    let client_io: BoxStream = Box::new(SplitPairStream {
        read: Some(Box::new(raw_read)),
        write: Some(Box::new(DropSignalWrite {
            inner: Box::new(ControlledWrite {
                inner: Box::new(raw_write),
                ctrl: ctrl.clone(),
            }),
            dropped: write_dropped.clone(),
            notify: drop_notify.clone(),
        })),
    });

    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        server_far.read_exact(&mut preface).await.unwrap();
        // The client may be gone already.
        let _ = server_far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await;
        let mut rest = Vec::new();
        server_far.read_to_end(&mut rest).await.unwrap();
        rest
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let (_resp1, mut send1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let (resp2, mut send2) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();

    // `send1` stays alive, so its drop cannot be what recovers the mutex.
    ctrl.inject_panic_once();
    poll_fn(|cx| {
        let write = || send1.poll_write_direct(cx, 4, false, |_| Bytes::from_static(b"boom"));
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(write)).is_err());
        Poll::Ready(())
    })
    .await;
    assert!(!write_dropped.load(Ordering::Acquire));

    if sibling_first {
        poll_fn(|cx| send2.poll_write_direct(cx, 4, false, |_| Bytes::from_static(b"next")))
            .await
            .expect_err("a poisoned writer takes no more frames");
        assert!(write_dropped.load(Ordering::Acquire));
        let driver = tokio::spawn(conn);
        tokio::time::timeout(Duration::from_secs(2), resp2)
            .await
            .expect("the connection must fail the streams")
            .expect_err("the connection is broken");
        driver.await.unwrap().expect_err("the writer is gone");
    } else {
        drop(conn);
        assert!(write_dropped.load(Ordering::Acquire));
    }

    tokio::time::timeout(Duration::from_secs(2), peer)
        .await
        .expect("peer must observe EOF after SplitConnection drop despite poisoned mutex")
        .unwrap();
    drop(send1);
    drop(send2);
    drop(sender);
}

/// If a stream's EOS frame is already buffered in `sink` when `SplitConnection` enters `Closing`,
/// `poll_shutdown` waits for `Closing` to flush that EOS frame and returns `Ok(())` rather than
/// failing with `BrokenPipe`.
#[tokio::test]
async fn poll_shutdown_waits_for_in_flight_eos_during_closing_and_returns_ok() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let (close_tx, close_rx) = oneshot::channel::<()>();
    let (eos_tx, eos_rx) = oneshot::channel::<Vec<u8>>();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let (req, mut resp) = conn.accept().await.unwrap().unwrap();
        let _send = resp.send_response(http::Response::new(()), false).unwrap();
        let drain = tokio::spawn(async move {
            let mut body = req.into_body();
            let mut got = Vec::new();
            while let Some(Ok(chunk)) = body.data().await {
                let _ = body.flow_control().release_capacity(chunk.len());
                got.extend_from_slice(&chunk);
            }
            let _ = eos_tx.send(got);
        });
        let mut close_rx = close_rx;
        let mut closed = false;
        loop {
            tokio::select! {
                next = conn.accept() => {
                    if next.is_none() {
                        break;
                    }
                }
                _ = &mut close_rx, if !closed => {
                    closed = true;
                    conn.abrupt_shutdown(Reason::NO_ERROR);
                }
            }
        }
        let _ = drain.await;
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));
    body.write_all(b"payload").await.unwrap();

    // Pause flush, then call `shutdown()` so the empty EOS DATA frame is buffered in `sink`
    // and parked mid-flush.
    let paused = ctrl.pause_flush_and_notify();
    let shutdown_task = tokio::spawn(async move { body.shutdown().await });
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("shutdown should park on paused EOS flush")
        .unwrap();

    // Trigger Closing while the EOS frame is still in `sink`, then release the flush.
    close_tx.send(()).unwrap();
    tokio::task::yield_now().await;
    ctrl.set_flush_paused(false);

    tokio::time::timeout(Duration::from_secs(2), shutdown_task)
        .await
        .expect("poll_shutdown should finish once Closing flushes EOS")
        .unwrap()
        .expect("poll_shutdown must return Ok(()) when EOS flushed before close");

    let got = tokio::time::timeout(Duration::from_secs(2), eos_rx)
        .await
        .expect("server must receive EOS")
        .unwrap();
    assert_eq!(got, b"payload");

    drop(sender);
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    server.abort();
}

/// Dropping a split `without_half_close` tunnel (NaiveProxy path) while a direct DATA frame is
/// mid-flush still queues Chromium-style padded empty `END_STREAM` + `RST_STREAM(CANCEL)`,
/// flushed cleanly after the in-flight DATA frame.
#[tokio::test]
async fn split_without_half_close_drop_mid_flush_still_sends_padded_reset() {
    let (near, mut far) = duplex(1 << 16);
    let (raw_read, raw_write) = tokio::io::split(near);
    let ctrl = WriteControl::new();
    let client_io: BoxStream = Box::new(SplitPairStream {
        read: Some(Box::new(raw_read)),
        write: Some(Box::new(ControlledWrite {
            inner: Box::new(raw_write),
            ctrl: ctrl.clone(),
        })),
    });

    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        far.read_exact(&mut preface).await.unwrap();
        far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();
        let mut frames = Vec::new();
        while let Ok(frame) = read_raw_frame(&mut far).await {
            frames.push(frame);
        }
        frames
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Response(resp)).without_half_close();

    // Flush stream 1 HEADERS first so the next write enters `DirectAction::WriteData`.
    body.write_all(b"open").await.unwrap();

    // Pause flush so the direct DATA frame stays mid-flush in `sink` when `body` is dropped.
    let paused = ctrl.pause_flush_and_notify();
    body.write_all(b"in-flight-naive").await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("direct DATA frame should park mid-flush")
        .unwrap();

    drop(body);
    ctrl.set_flush_paused(false);
    drop(sender);

    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    let frames = tokio::time::timeout(Duration::from_secs(2), peer)
        .await
        .expect("peer should observe EOF")
        .unwrap();

    let data_pos = frames
        .iter()
        .position(|(k, f, p)| *k == 0 && (*f & 1) == 0 && p == b"in-flight-naive")
        .unwrap_or_else(|| panic!("missing in-flight DATA frame: {frames:?}"));
    let padded_eos_pos = frames
        .iter()
        .enumerate()
        .skip(data_pos + 1)
        .find_map(|(i, (k, f, _))| (*k == 0 && (*f & 0x09) == 0x09).then_some(i))
        .unwrap_or_else(|| panic!("missing padded END_STREAM after in-flight DATA: {frames:?}"));
    let rst_pos = frames
        .iter()
        .enumerate()
        .skip(padded_eos_pos + 1)
        .find_map(|(i, (k, _, p))| {
            (*k == 3 && p.as_slice() == u32::from(Reason::CANCEL).to_be_bytes()).then_some(i)
        })
        .unwrap_or_else(|| panic!("missing RST_STREAM(CANCEL) after padded EOS: {frames:?}"));
    assert!(data_pos < padded_eos_pos && padded_eos_pos < rst_pos);
}

/// If stream B parks as a write waiter (while `SplitConnection` watches `IoFanout`) and its
/// caller abandons the write future while keeping `H2Body`/`SendStream` alive, stream C queued
/// behind B must still wake and complete when the sink drains and the connection goes idle.
#[tokio::test]
async fn abandoned_queued_write_waiter_does_not_stall_following_sibling_when_conn_idle() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = echo_server(server_io);

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let open_body = |sender: h2::client::SendRequest<Bytes>| async move {
        let (resp, send) = sender
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), false)
            .unwrap();
        let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));
        // Flush HEADERS so subsequent writes enter `DirectAction::WriteData`.
        body.write_all(b"init").await.unwrap();
        body
    };

    let mut body_a = open_body(sender.clone()).await;
    let mut body_b = open_body(sender.clone()).await;
    let mut body_c = open_body(sender.clone()).await;

    // 1. Stream A buffers one frame into `sink`, hits `flush_paused`, and wakes `SplitConnection`.
    ctrl.set_flush_paused(true);
    body_a.write_all(b"frame-a").await.unwrap();

    // 2. Wait deterministically until `SplitConnection::poll_finish_in_flight` parks on
    //    `flush_paused` (setting `conn_io_epoch`).
    let conn_parked = ctrl.pause_flush_and_notify();
    tokio::time::timeout(Duration::from_secs(2), conn_parked)
        .await
        .expect("SplitConnection should park on paused in-flight flush")
        .unwrap();
    tokio::task::yield_now().await;

    // 3. Stream B queues as a write waiter (not registered in `IoFanout`), then
    //    its write future is abandoned while `body_b` stays alive.
    let b_poll =
        poll_fn(|cx| Poll::Ready(Pin::new(&mut body_b).poll_write(cx, b"abandoned-b"))).await;
    assert!(matches!(b_poll, Poll::Pending));

    // 4. Stream C queues behind B, under a waker of its own.
    let woken = Arc::new(Woken(Notify::new()));
    let waker = std::task::Waker::from(woken.clone());
    let mut cx = Context::from_waker(&waker);
    assert!(
        Pin::new(&mut body_c)
            .poll_write(&mut cx, b"sibling-c")
            .is_pending()
    );

    // 5. Unpause flush: `SplitConnection` finishes flushing frame A and goes idle, which must
    //    wake C without anyone touching `body_b` or sending another frame.
    ctrl.set_flush_paused(false);
    tokio::time::timeout(Duration::from_secs(3), woken.0.notified())
        .await
        .expect("sibling stream C stalled behind abandoned write waiter B");
    body_c.write_all(b"sibling-c").await.unwrap();
    body_c.shutdown().await.unwrap();
    let mut got_c = Vec::new();
    body_c.read_to_end(&mut got_c).await.unwrap();
    assert_eq!(got_c, b"initsibling-c");

    drop(body_b);
    drop(body_a);
    drop(sender);
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    server.abort();
}

/// A frame the sink took is reported as written even when the same poll's write fails; the
/// error reaches the flush after it.
#[tokio::test]
async fn an_accepted_frame_is_reported_written_when_its_write_fails_at_once() {
    for owned in [false, true] {
        let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
        let server = echo_server(server_io);
        let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
            .await
            .unwrap();
        let driver = tokio::spawn(conn);
        let (resp, send) = sender
            .clone()
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), false)
            .unwrap();
        let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));
        body.write_all(b"opened").await.unwrap();
        body.flush().await.unwrap();

        ctrl.inject_error(io::ErrorKind::ConnectionReset);
        let written = if owned {
            let mut buf = concord_common::stream_buffer::ReadBufferOptions::for_copy(
                Default::default(),
                Default::default(),
            )
            .unwrap()
            .take();
            buf.append(4).unwrap().copy_from_slice(b"last");
            let written = poll_fn(|cx| Pin::new(&mut body).poll_write_buffer(cx, &mut buf)).await;
            assert!(buf.is_empty());
            written
        } else {
            body.write(b"last").await
        };
        assert_eq!(written.expect("the frame was accepted"), 4);
        let err = body.flush().await.expect_err("the frame never left");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);

        drop(body);
        drop(sender);
        let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
        server.abort();
    }
}

/// A shutdown that failed to end the stream keeps failing.
#[tokio::test]
async fn a_failed_plain_shutdown_does_not_succeed_on_retry() {
    let (client_io, server_io) = duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let (_request, mut respond) = conn.accept().await.unwrap().unwrap();
        respond.send_reset(h2::Reason::REFUSED_STREAM);
        while conn.accept().await.is_some() {}
    });
    let (sender, conn) = h2::client::handshake(client_io).await.unwrap();
    let driver = tokio::spawn(conn);
    let (resp, send) = sender
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    resp.await.expect_err("the server resets the stream");

    let mut writer = H2Writer::new(send);
    writer.shutdown().await.expect_err("the stream is reset");
    writer.shutdown().await.expect_err("nothing ended it since");

    driver.abort();
    server.abort();
}

/// An END_STREAM lost to a write error keeps failing, however often shutdown is retried.
#[tokio::test]
async fn a_split_shutdown_that_lost_its_eos_keeps_failing() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = echo_server(server_io);
    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));
    body.write_all(b"opened").await.unwrap();
    body.flush().await.unwrap();

    ctrl.inject_error(io::ErrorKind::ConnectionReset);
    for _ in 0..3 {
        let err = body
            .shutdown()
            .await
            .expect_err("the END_STREAM never left");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
    }

    drop(body);
    drop(sender);
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    server.abort();
}

/// A direct write takes no more than the smaller of the stream's and the connection's window.
#[tokio::test]
async fn split_direct_writes_stop_at_either_send_window() {
    const CONNECTION_WINDOW: usize = 65_535;
    for (stream_window, accepted) in [(16_384, 16_384), (1 << 20, CONNECTION_WINDOW)] {
        let (client_io, server_io) = duplex(1 << 20);
        let server = tokio::spawn(async move {
            let mut conn = h2::server::Builder::new()
                .initial_window_size(stream_window)
                .handshake::<_, Bytes>(server_io)
                .await
                .unwrap();
            let mut held = Vec::new();
            while let Some(Ok((request, mut respond))) = conn.accept().await {
                let send = respond.send_response(http::Response::new(()), false);
                held.push((request, send.unwrap()));
            }
        });
        let (sender, conn) = handshake_split(&client_builder_within(None), Box::new(client_io))
            .await
            .unwrap();
        let driver = tokio::spawn(conn);
        let (resp, send) = sender
            .clone()
            .ready()
            .await
            .unwrap()
            .send_request(http::Request::new(()), false)
            .unwrap();
        let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

        let data = vec![7u8; accepted];
        body.write_all(&data).await.unwrap();
        let more = tokio::time::timeout(Duration::from_millis(100), body.write(b"over")).await;
        assert!(more.is_err(), "{stream_window}: {more:?}");

        driver.abort();
        server.abort();
    }
}
