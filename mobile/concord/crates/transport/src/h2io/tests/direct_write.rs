use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use concord_common::stream_buffer::ReadBufferOptions;
use concord_common::sync::lock;
use concord_common::{BoxRead, BoxStream, BoxWrite, Stream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};

use super::*;

mod events;
mod maturity;

#[derive(Clone)]
pub(super) struct WriteControl {
    state: Arc<Mutex<WriteControlInner>>,
}

struct WriteControlInner {
    paused: bool,
    flush_paused: bool,
    flush_paused_after_write: bool,
    panic_once: bool,
    max_chunk: usize,
    budget: Option<usize>,
    fail_with: Option<io::ErrorKind>,
    pending_every: usize,
    write_calls: usize,
    waker: Option<Waker>,
    pause_hit: Option<tokio::sync::oneshot::Sender<()>>,
}

impl WriteControl {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(WriteControlInner {
                paused: false,
                flush_paused: false,
                flush_paused_after_write: false,
                panic_once: false,
                max_chunk: usize::MAX,
                budget: None,
                fail_with: None,
                pending_every: 0,
                write_calls: 0,
                waker: None,
                pause_hit: None,
            })),
        }
    }

    fn set_paused(&self, paused: bool) {
        let waker = {
            let mut s = lock(&self.state);
            s.paused = paused;
            if !paused { s.waker.take() } else { None }
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn pause_and_notify(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut s = lock(&self.state);
        s.paused = true;
        s.pause_hit = Some(tx);
        rx
    }

    pub(super) fn set_flush_paused(&self, paused: bool) {
        let waker = {
            let mut s = lock(&self.state);
            s.flush_paused = paused;
            if !paused { s.waker.take() } else { None }
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub(super) fn pause_flush_and_notify(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut s = lock(&self.state);
        s.flush_paused = true;
        s.pause_hit = Some(tx);
        rx
    }

    /// Pauses flushing once more bytes are written, so a flush already on its way still ends.
    pub(super) fn pause_flush_of_next_write(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut s = lock(&self.state);
        s.flush_paused_after_write = true;
        s.pause_hit = Some(tx);
        rx
    }

    fn inject_panic_once(&self) {
        let mut s = lock(&self.state);
        s.panic_once = true;
    }

    fn set_budget(&self, bytes: usize) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut s = lock(&self.state);
        s.budget = Some(bytes);
        s.pause_hit = Some(tx);
        rx
    }

    fn clear_budget(&self) {
        let waker = {
            let mut s = lock(&self.state);
            s.budget = None;
            s.paused = false;
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn set_partial_and_pending(&self, max_chunk: usize, pending_every: usize) {
        let mut s = lock(&self.state);
        s.max_chunk = max_chunk;
        s.pending_every = pending_every;
    }

    fn inject_error(&self, kind: io::ErrorKind) {
        let waker = {
            let mut s = lock(&self.state);
            s.fail_with = Some(kind);
            s.paused = false;
            s.budget = None;
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// A waker a test hands to one poll, to see that very poll's wake.
struct Woken(tokio::sync::Notify);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

struct ControlledWrite {
    inner: BoxWrite,
    ctrl: WriteControl,
}

impl AsyncWrite for ControlledWrite {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let take = {
            let mut s = lock(&self.ctrl.state);
            if s.panic_once {
                s.panic_once = false;
                drop(s);
                panic!("injected write panic");
            }
            if let Some(kind) = s.fail_with {
                return Poll::Ready(Err(io::Error::from(kind)));
            }
            if s.paused {
                s.waker = Some(cx.waker().clone());
                if let Some(tx) = s.pause_hit.take() {
                    let _ = tx.send(());
                }
                return Poll::Pending;
            }
            if let Some(rem) = s.budget
                && rem == 0
            {
                s.paused = true;
                s.waker = Some(cx.waker().clone());
                if let Some(tx) = s.pause_hit.take() {
                    let _ = tx.send(());
                }
                return Poll::Pending;
            }
            s.write_calls += 1;
            if s.pending_every > 0 && s.write_calls.is_multiple_of(s.pending_every) {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let mut cap = buf.len().min(s.max_chunk);
            if let Some(rem) = s.budget {
                cap = cap.min(rem);
            }
            cap
        };
        let slice = &buf[..take];
        match Pin::new(&mut self.inner).poll_write(cx, slice) {
            Poll::Ready(Ok(n)) => {
                let mut s = lock(&self.ctrl.state);
                s.flush_paused |= std::mem::take(&mut s.flush_paused_after_write);
                if let Some(rem) = s.budget.as_mut() {
                    *rem = rem.saturating_sub(n);
                }
                Poll::Ready(Ok(n))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut s = lock(&self.ctrl.state);
        if let Some(kind) = s.fail_with {
            return Poll::Ready(Err(io::Error::from(kind)));
        }
        if s.paused || s.flush_paused {
            s.waker = Some(cx.waker().clone());
            if let Some(tx) = s.pause_hit.take() {
                let _ = tx.send(());
            }
            return Poll::Pending;
        }
        drop(s);
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct SplitPairStream {
    read: Option<BoxRead>,
    write: Option<BoxWrite>,
}

impl AsyncRead for SplitPairStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(self.read.as_mut().unwrap()).poll_read(cx, buf)
    }
}

impl AsyncWrite for SplitPairStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.write.as_mut().unwrap()).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.write.as_mut().unwrap()).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.write.as_mut().unwrap()).poll_shutdown(cx)
    }
}

impl Stream for SplitPairStream {
    concord_common::stream_policy!(own: into_split;
        default: read_requirements, write_requirements, poll_read_buffer, poll_write_buffer, tcp, peer_addr, needs_handshake, direct, into_tcp);

    fn into_split(mut self: Box<Self>) -> (BoxRead, BoxWrite) {
        (self.read.take().unwrap(), self.write.take().unwrap())
    }
}

pub(super) fn controlled_duplex(buf_size: usize) -> (BoxStream, DuplexStream, WriteControl) {
    let (near, far) = duplex(buf_size);
    let (read, write) = tokio::io::split(near);
    let ctrl = WriteControl::new();
    let stream = Box::new(SplitPairStream {
        read: Some(Box::new(read)),
        write: Some(Box::new(ControlledWrite {
            inner: Box::new(write),
            ctrl: ctrl.clone(),
        })),
    });
    (stream, far, ctrl)
}

#[tokio::test]
async fn split_direct_write_blocks_on_outbound_backpressure_without_buffering_ahead() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let (got_tx, got_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let (req, mut respond) = conn.accept().await.unwrap().unwrap();
        let _send = respond
            .send_response(http::Response::new(()), true)
            .unwrap();
        tokio::spawn(async move {
            let mut body = req.into_body();
            let mut got = Vec::new();
            while let Some(chunk) = body.data().await {
                let chunk = chunk.unwrap();
                body.flow_control().release_capacity(chunk.len()).unwrap();
                got.extend_from_slice(&chunk);
            }
            let _ = got_tx.send(got);
        });
        while conn.accept().await.is_some() {}
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (response, send) = sender
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let response = response.await.unwrap();
    let mut body = H2Body::new(send, Incoming::Body(response.into_body()));

    ctrl.set_paused(true);
    let payload = vec![0xABu8; 4096];
    // First write buffers at most one DATA frame in `sink` and returns `Ready(len)` per
    // `AsyncWrite` contract; the second write must wait until the outbound socket drains it.
    assert_eq!(body.write(&payload).await.unwrap(), payload.len());
    let mut write_fut = Box::pin(body.write(&payload));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut write_fut)
            .await
            .is_err(),
        "direct write must wait for outbound socket rather than buffering ahead past one frame"
    );

    ctrl.set_paused(false);
    let written = write_fut.await.unwrap();
    assert_eq!(written, payload.len());
    body.shutdown().await.unwrap();

    assert_eq!(got_rx.await.unwrap(), [payload.clone(), payload].concat());
    driver.abort();
    server.abort();
}

#[tokio::test]
async fn split_direct_write_frame_integrity_with_partial_writes_interleaved_control_and_hpack_order()
 {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    ctrl.set_partial_and_pending(113, 3);

    let (server_done_tx, server_done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::Builder::new()
            .initial_window_size(16_384)
            .handshake::<_, Bytes>(server_io)
            .await
            .unwrap();
        let mut ping_pong = conn.ping_pong().unwrap();
        let mut received: Vec<tokio::task::JoinHandle<(String, Vec<u8>)>> = Vec::new();
        let mut accepted = 0usize;

        while let Some(Ok((req, mut respond))) = conn.accept().await {
            accepted += 1;
            let tag = req
                .headers()
                .get("x-stream-tag")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            let shared = req
                .headers()
                .get("x-shared-hpack")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            assert_eq!(shared, "concord-hpack-dynamic-table-order-check");

            if tag == "reset-me" {
                respond.send_reset(h2::Reason::CANCEL);
                continue;
            }

            if tag == "server-push-data" {
                let mut send = respond
                    .send_response(http::Response::new(()), false)
                    .unwrap();
                tokio::spawn(async move {
                    let chunk = Bytes::from(vec![0x5Au8; 16_384]);
                    for _ in 0..8 {
                        send.reserve_capacity(chunk.len());
                        while send.capacity() < chunk.len() {
                            if std::future::poll_fn(|cx| send.poll_capacity(cx))
                                .await
                                .is_none()
                            {
                                return;
                            }
                        }
                        send.send_data(chunk.clone(), false).unwrap();
                    }
                    send.send_data(Bytes::new(), true).unwrap();
                });
                continue;
            }

            if accepted == 2 {
                let _ = conn.set_initial_window_size(32_768);
                let _ = ping_pong.send_ping(h2::Ping::opaque());
            }

            let mut send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            received.push(tokio::spawn(async move {
                let mut body = req.into_body();
                let mut got = Vec::new();
                while let Some(chunk) = body.data().await {
                    let chunk = chunk.unwrap();
                    body.flow_control().release_capacity(chunk.len()).unwrap();
                    got.extend_from_slice(&chunk);
                }
                send.send_data(Bytes::from_static(b"ok"), true).unwrap();
                (tag, got)
            }));

            if accepted == 6 {
                break;
            }
        }

        let mut results = std::collections::BTreeMap::new();
        let all_uploads = async move {
            for h in received {
                let (tag, data) = h.await.unwrap();
                results.insert(tag, data);
            }
            results
        };
        let results = tokio::select! {
            res = all_uploads => res,
            _ = async { while conn.accept().await.is_some() {} } => {
                panic!("server connection ended before uploads finished")
            }
        };
        conn.graceful_shutdown();
        // A client that closes right after its GOAWAY fails the final GOAWAY, and h2 then repeats that error.
        while let Some(Ok(_)) = conn.accept().await {}
        let _ = server_done_tx.send(results);
    });

    let mut builder = client_builder_within(None);
    builder.initial_window_size(32_768);
    let (sender, mut conn) = handshake_split(&builder, client_io).await.unwrap();
    let mut client_ping = conn.ping_pong().unwrap();
    let driver = tokio::spawn(conn);

    let ping_task = tokio::spawn(async move {
        let _ = client_ping.ping(h2::Ping::opaque()).await;
    });

    let mut handles = Vec::new();
    let expected: Arc<std::collections::BTreeMap<String, Vec<u8>>> = Arc::new(
        (0..4usize)
            .map(|i| {
                let tag = format!("upload-{i}");
                let data: Vec<u8> = (0..48 * 1024usize)
                    .map(|j| ((j.wrapping_mul(31).wrapping_add(i * 17)) & 0xFF) as u8)
                    .collect();
                (tag, data)
            })
            .collect(),
    );

    for (idx, tag) in [
        "upload-0",
        "server-push-data",
        "upload-1",
        "reset-me",
        "upload-2",
        "upload-3",
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = sender.clone().ready().await.unwrap();
        let req = http::Request::builder()
            .uri(format!("https://example.test/{tag}/{idx}"))
            .header("x-stream-tag", tag)
            .header("x-shared-hpack", "concord-hpack-dynamic-table-order-check")
            .header(format!("x-unique-{idx}"), format!("val-{idx}"))
            .body(())
            .unwrap();
        let (resp, send) = s.send_request(req, false).unwrap();
        let mut body = H2Body::new(send, Incoming::Response(resp));

        if tag == "server-push-data" {
            handles.push(tokio::spawn(async move {
                let mut total = 0usize;
                let mut buf = [0u8; 4096];
                while let Ok(n) = body.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    total += n;
                }
                assert_eq!(total, 8 * 16_384);
            }));
        } else if tag == "reset-me" {
            handles.push(tokio::spawn(async move {
                let mut buf = [0u8; 16];
                assert!(body.read(&mut buf).await.is_err());
            }));
        } else {
            let data = expected[tag].clone();
            let use_owned = idx % 2 == 0;
            handles.push(tokio::spawn(async move {
                if use_owned {
                    let opts = ReadBufferOptions::for_copy(Default::default(), Default::default())
                        .unwrap();
                    for chunk in data.chunks(4096) {
                        let mut buf = opts.take_for_read(chunk.len(), 0).unwrap();
                        buf.spare_mut()[..chunk.len()].copy_from_slice(chunk);
                        buf.advance(chunk.len()).unwrap();
                        while !buf.is_empty() {
                            let n = std::future::poll_fn(|cx| body.poll_write_buffer(cx, &mut buf))
                                .await
                                .unwrap();
                            assert!(n > 0);
                        }
                    }
                } else {
                    body.write_all(&data).await.unwrap();
                }
                body.shutdown().await.unwrap();
                let mut ack = Vec::new();
                body.read_to_end(&mut ack).await.unwrap();
                assert_eq!(ack, b"ok");
            }));
        }
    }

    for h in handles {
        h.await.unwrap();
    }
    drop(sender);
    let _ = ping_task.await;

    let got = tokio::time::timeout(Duration::from_secs(10), server_done_rx)
        .await
        .expect("server did not finish within timeout")
        .unwrap();
    assert_eq!(got.len(), expected.len());
    for (tag, exp) in expected.iter() {
        assert_eq!(got.get(tag).unwrap(), exp, "byte mismatch on {tag}");
    }
    let _ = driver.await;
    let _ = server.await;
}

#[tokio::test]
async fn split_direct_write_mid_frame_drop_abandons_and_completes_wire_frame_for_siblings() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);

    let (sib_tx, sib_rx) = tokio::sync::oneshot::channel();
    let (dropped_saw_reset_tx, dropped_saw_reset_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let mut count = 0;
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            count += 1;
            let tag = req
                .headers()
                .get("x-tag")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            let _send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            if tag == "drop-mid-frame" {
                let tx = dropped_saw_reset_tx;
                tokio::spawn(async move {
                    let mut body = req.into_body();
                    let mut got = 0usize;
                    let mut saw_err = false;
                    while let Some(item) = body.data().await {
                        match item {
                            Ok(chunk) => {
                                got += chunk.len();
                                let _ = body.flow_control().release_capacity(chunk.len());
                            }
                            Err(_) => {
                                saw_err = true;
                                break;
                            }
                        }
                    }
                    let _ = tx.send((got, saw_err));
                });
                break;
            }
        }
        if let Some(Ok((req, mut respond))) = conn.accept().await {
            assert_eq!(req.headers().get("x-tag").unwrap(), "sibling");
            let mut send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            tokio::spawn(async move {
                let mut body = req.into_body();
                let mut got = Vec::new();
                while let Some(chunk) = body.data().await {
                    let chunk = chunk.unwrap();
                    body.flow_control().release_capacity(chunk.len()).unwrap();
                    got.extend_from_slice(&chunk);
                }
                send.send_data(Bytes::from_static(b"sib-ok"), true).unwrap();
                let _ = sib_tx.send(got);
            });
        }
        assert_eq!(count, 1);
        while conn.accept().await.is_some() {}
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let req1 = http::Request::builder()
        .header("x-tag", "drop-mid-frame")
        .body(())
        .unwrap();
    let (resp1, send1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(req1, false)
        .unwrap();
    let resp1 = resp1.await.unwrap();
    let mut body1 = H2Body::new(send1, Incoming::Body(resp1.into_body()));

    // 20 bytes end mid-frame: the 9-byte DATA header and 11 bytes of payload.
    let hit_pause = ctrl.set_budget(20);
    let payload1 = vec![0xCDu8; 4096];
    assert_eq!(body1.write(&payload1).await.unwrap(), payload1.len());
    let mut flush1 = Box::pin(body1.flush());
    tokio::select! {
        biased;
        res = &mut flush1 => panic!("flush1 should have paused mid-frame: {res:?}"),
        _ = hit_pause => {}
    }
    drop(flush1);
    drop(body1);

    ctrl.clear_budget();

    let req2 = http::Request::builder()
        .header("x-tag", "sibling")
        .body(())
        .unwrap();
    let (resp2, send2) = sender
        .ready()
        .await
        .unwrap()
        .send_request(req2, false)
        .unwrap();
    let mut body2 = H2Body::new(send2, Incoming::Response(resp2));
    let payload2: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
    body2.write_all(&payload2).await.unwrap();
    body2.shutdown().await.unwrap();
    let mut ack = Vec::new();
    body2.read_to_end(&mut ack).await.unwrap();
    assert_eq!(ack, b"sib-ok");

    assert_eq!(sib_rx.await.unwrap(), payload2);
    let (dropped_bytes, saw_reset) = dropped_saw_reset_rx.await.unwrap();
    assert_eq!(dropped_bytes, payload1.len());
    assert!(
        saw_reset,
        "dropped stream should receive RST_STREAM after abandoned frame finishes"
    );

    driver.abort();
    server.abort();
}

/// Another stream's frame stuck in the sink must not hold back a flush whose own frame is out.
#[tokio::test]
async fn split_direct_write_flush_returns_once_its_own_frame_is_out() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let mut held = Vec::new();
        while let Some(Ok((request, mut respond))) = conn.accept().await {
            let send = respond.send_response(http::Response::new(()), false);
            held.push((request, send.unwrap()));
        }
    });
    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let mut conn = Box::pin(conn);
    let open = async {
        let mut open = Vec::new();
        for _ in 0..2 {
            let (response, send) = sender
                .clone()
                .ready()
                .await
                .unwrap()
                .send_request(http::Request::new(()), false)
                .unwrap();
            let body = response.await.unwrap().into_body();
            open.push(H2Body::new(send, Incoming::Body(body)));
        }
        <[H2Body; 2]>::try_from(open).ok().unwrap()
    };
    let [mut first, mut second] = tokio::select! {
        res = &mut conn => panic!("connection ended: {res:?}"),
        open = open => open,
    };
    let mut cx = Context::from_waker(Waker::noop());

    ctrl.set_flush_paused(true);
    assert!(matches!(
        Pin::new(&mut first).poll_write(&mut cx, b"first"),
        Poll::Ready(Ok(5))
    ));
    assert!(Pin::new(&mut first).poll_flush(&mut cx).is_pending());
    ctrl.set_flush_paused(false);
    // The connection finishes the frame.
    assert!(conn.as_mut().poll(&mut cx).is_pending());
    ctrl.set_flush_paused(true);
    assert!(matches!(
        Pin::new(&mut second).poll_write(&mut cx, b"second"),
        Poll::Ready(Ok(6))
    ));
    assert!(matches!(
        Pin::new(&mut first).poll_flush(&mut cx),
        Poll::Ready(Ok(()))
    ));

    server.abort();
}

#[tokio::test]
async fn split_direct_write_dropped_while_its_flush_waits_leaves_the_connection_usable() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let mut send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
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
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let request = || http::Request::builder().body(()).unwrap();
    let (resp1, send1) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(request(), false)
        .unwrap();
    let resp1 = resp1.await.unwrap();
    let mut body1 = H2Body::new(send1, Incoming::Body(resp1.into_body()));

    let paused = ctrl.pause_flush_and_notify();
    {
        body1.write_all(b"written, flush pending").await.unwrap();
        let mut flush1 = Box::pin(body1.flush());
        tokio::select! {
            res = &mut flush1 => panic!("flush completed while paused: {res:?}"),
            _ = paused => {}
        }
    }
    drop(body1);
    ctrl.set_flush_paused(false);

    let (resp2, send2) = sender
        .ready()
        .await
        .unwrap()
        .send_request(request(), false)
        .unwrap();
    let mut body2 = H2Body::new(send2, Incoming::Response(resp2));
    let echoed = tokio::time::timeout(Duration::from_secs(5), async {
        body2.write_all(b"next stream").await?;
        body2.shutdown().await?;
        let mut got = Vec::new();
        body2.read_to_end(&mut got).await?;
        io::Result::Ok(got)
    })
    .await
    .expect("the next stream should finish");
    assert_eq!(echoed.unwrap(), b"next stream");
    assert!(
        !driver.is_finished(),
        "the connection should still be running"
    );

    driver.abort();
    server.abort();
}

#[tokio::test]
async fn split_direct_write_io_error_closes_connection_and_wakes_all_streams() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let mut holds = Vec::new();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            holds.push((req, send));
        }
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
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body1 = H2Body::new(s1, Incoming::Body(r1.await.unwrap().into_body()));
    let mut body2 = H2Body::new(s2, Incoming::Body(r2.await.unwrap().into_body()));

    let paused = ctrl.pause_and_notify();
    assert_eq!(body1.write(&[1u8; 1024]).await.unwrap(), 1024);
    let t1 = tokio::spawn(async move { body1.flush().await });
    let t2 = tokio::spawn(async move { body2.write(&[2u8; 1024]).await });
    tokio::time::timeout(Duration::from_secs(2), paused)
        .await
        .expect("write should park on paused outbound socket")
        .unwrap();
    tokio::task::yield_now().await;

    ctrl.inject_error(io::ErrorKind::BrokenPipe);

    let res1 = tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .expect("stream 1 must wake on write error")
        .unwrap();
    let res2 = tokio::time::timeout(Duration::from_secs(2), t2)
        .await
        .expect("stream 2 must wake on write error")
        .unwrap();
    let conn_res = tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("SplitConnection must terminate on fatal direct write error")
        .unwrap();

    assert!(res1.is_err());
    assert!(res2.is_err());
    assert!(conn_res.is_err());
    server.abort();
}

#[tokio::test]
async fn split_direct_write_fifo_fairness_under_concurrent_bulk_and_rr() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    ctrl.set_partial_and_pending(1024, 2);

    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let tag = req
                .headers()
                .get("x-kind")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            let mut send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            tokio::spawn(async move {
                let mut body = req.into_body();
                if tag == "bulk" {
                    while let Some(Ok(chunk)) = body.data().await {
                        let _ = body.flow_control().release_capacity(chunk.len());
                    }
                    let _ = send.send_data(Bytes::new(), true);
                } else {
                    while let Some(Ok(chunk)) = body.data().await {
                        let _ = body.flow_control().release_capacity(chunk.len());
                        send.reserve_capacity(chunk.len());
                        while send.capacity() < chunk.len() {
                            if std::future::poll_fn(|cx| send.poll_capacity(cx))
                                .await
                                .is_none()
                            {
                                return;
                            }
                        }
                        if send.send_data(chunk, false).is_err() {
                            return;
                        }
                    }
                    let _ = send.send_data(Bytes::new(), true);
                }
            });
        }
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), client_io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);

    let req_bulk = http::Request::builder()
        .header("x-kind", "bulk")
        .body(())
        .unwrap();
    let (rb, sb) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(req_bulk, false)
        .unwrap();
    let mut bulk = H2Body::new(sb, Incoming::Body(rb.await.unwrap().into_body()));

    let req_rr = http::Request::builder()
        .header("x-kind", "rr")
        .body(())
        .unwrap();
    let (rr, sr) = sender
        .ready()
        .await
        .unwrap()
        .send_request(req_rr, false)
        .unwrap();
    let mut rr_stream = H2Body::new(sr, Incoming::Body(rr.await.unwrap().into_body()));

    let bulk_done = Arc::new(AtomicBool::new(false));
    let bulk_frames = Arc::new(AtomicUsize::new(0));
    let bd = bulk_done.clone();
    let bf = bulk_frames.clone();
    let bulk_task = tokio::spawn(async move {
        let chunk = vec![0xEEu8; 8192];
        while !bd.load(Ordering::Relaxed) {
            bulk.write_all(&chunk).await.unwrap();
            bf.fetch_add(1, Ordering::Relaxed);
        }
        bulk.shutdown().await.unwrap();
    });

    for round in 0..10u8 {
        let msg = [round; 32];
        rr_stream.write_all(&msg).await.unwrap();
        let mut reply = [0u8; 32];
        tokio::time::timeout(Duration::from_secs(2), rr_stream.read_exact(&mut reply))
            .await
            .expect("RR stream starved behind bulk stream")
            .unwrap();
        assert_eq!(reply, msg);
    }
    assert!(
        bulk_frames.load(Ordering::Relaxed) > 0,
        "bulk stream should have been running concurrently"
    );

    bulk_done.store(true, Ordering::Relaxed);
    bulk_task.await.unwrap();
    rr_stream.shutdown().await.unwrap();
    driver.abort();
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_direct_write_max_concurrent_streams_pending_open_does_not_spin_or_leak() {
    let (client_io, server_io, _ctrl) = controlled_duplex(1 << 20);
    let server = tokio::spawn(async move {
        let mut sb = h2::server::Builder::new();
        sb.max_concurrent_streams(2);
        let mut conn = sb.handshake::<_, Bytes>(server_io).await.unwrap();
        let mut tasks = Vec::new();
        while let Some(next) = conn.accept().await {
            let (req, mut respond) = next.unwrap();
            let mut body = req.into_body();
            let mut send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            tasks.push(tokio::spawn(async move {
                while let Some(chunk) = body.data().await {
                    let bytes = chunk.unwrap();
                    let _ = body.flow_control().release_capacity(bytes.len());
                    send.send_data(bytes, false).unwrap();
                }
                send.send_data(Bytes::new(), true).unwrap();
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    });

    let mut builder = h2::client::Builder::new();
    builder.enable_push(false);
    let (sender, conn) = handshake_split(&builder, client_io).await.unwrap();
    let driver = tokio::spawn(conn);

    // Complete one stream first so the server's SETTINGS(max_concurrent_streams = 2)
    // is applied on the client before launching the burst.
    {
        let mut s = sender.clone().ready().await.unwrap();
        let (resp, send) = s.send_request(http::Request::new(()), false).unwrap();
        let mut body = H2Body::new(send, Incoming::Response(resp));
        body.write_all(b"init").await.unwrap();
        body.shutdown().await.unwrap();
        let mut got = Vec::new();
        body.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"init");
    }

    let mut handles = Vec::new();
    for i in 0..5u8 {
        let mut s = sender.clone().ready().await.unwrap();
        let (resp, send) = s.send_request(http::Request::new(()), false).unwrap();
        let mut body = H2Body::new(send, Incoming::Response(resp));
        handles.push(tokio::spawn(async move {
            let payload = vec![i + 1; 64];
            body.write_all(&payload).await.unwrap();
            body.shutdown().await.unwrap();
            let mut got = Vec::new();
            body.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, payload);
        }));
    }

    for h in handles {
        tokio::time::timeout(Duration::from_secs(3), h)
            .await
            .expect("pending_open stream stalled (possible SplitConnection spin)")
            .unwrap();
    }

    drop(sender);
    tokio::time::timeout(Duration::from_secs(3), driver)
        .await
        .expect("SplitConnection failed to drain cleanly after all streams closed")
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("server did not finish")
        .unwrap();
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "loopback test peer")]
async fn split_connection_drop_closes_write_half_while_handles_live() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut conn = h2::server::handshake(tcp).await.unwrap();
        let mut holds = Vec::new();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            holds.push((req, send));
        }
        let _ = closed_tx.send(());
    });

    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let (sender, activity) = checked_handshake(&client_builder_within(None), Box::new(tcp), &tasks)
        .await
        .unwrap();
    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

    activity.close();
    tokio::time::timeout(Duration::from_secs(2), closed_rx)
        .await
        .expect("peer must observe EOF once SplitConnection drops even while handles live")
        .unwrap();
    assert!(body.write(b"after close").await.is_err());

    drop((body, sender));
    server.abort();
}

#[tokio::test]
async fn split_connection_drop_wakes_active_flush_and_queued_writers() {
    let (client_io, server_io, ctrl) = controlled_duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(server_io).await.unwrap();
        let mut holds = Vec::new();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            holds.push((req, send));
        }
    });

    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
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
        .expect("writer 1 should park on paused write")
        .unwrap();
    let t2 = tokio::spawn(async move { body2.write(&[2u8; 1024]).await });
    tokio::task::yield_now().await;

    activity.close();

    let res1 = tokio::time::timeout(Duration::from_secs(2), t1)
        .await
        .expect("active flushing writer must wake on SplitConnection drop")
        .unwrap();
    let res2 = tokio::time::timeout(Duration::from_secs(2), t2)
        .await
        .expect("queued writer must wake on SplitConnection drop")
        .unwrap();
    assert!(res1.is_err());
    assert!(res2.is_err());
    drop(sender);
    server.abort();
}

#[tokio::test]
async fn split_connection_drop_wakes_flow_control_window_waiter() {
    let (client_io, server_io) = duplex(1 << 16);
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut sb = h2::server::Builder::new();
        sb.initial_window_size(0);
        let mut conn = sb.handshake::<_, Bytes>(server_io).await.unwrap();
        let mut holds = Vec::new();
        while let Some(Ok((req, mut respond))) = conn.accept().await {
            let send = respond
                .send_response(http::Response::new(()), false)
                .unwrap();
            holds.push((req, send));
        }
        let _ = closed_tx.send(());
    });

    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let (sender, activity) =
        checked_handshake(&client_builder_within(None), Box::new(client_io), &tasks)
            .await
            .unwrap();
    let (resp, send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();
    let mut body = H2Body::new(send, Incoming::Body(resp.await.unwrap().into_body()));

    let parked =
        std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut body).poll_write(cx, &[9u8; 1024])))
            .await;
    assert!(
        parked.is_pending(),
        "writer should wait while peer grants zero window"
    );
    let write_task = tokio::spawn(async move { body.write(&[9u8; 1024]).await });

    activity.close();

    tokio::time::timeout(Duration::from_secs(2), closed_rx)
        .await
        .expect("peer must observe FIN immediately on SplitConnection drop while sender lives")
        .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(2), write_task)
        .await
        .expect("window-blocked writer must wake on SplitConnection drop")
        .unwrap();
    assert!(res.is_err());
    drop(sender);
    server.abort();
}

#[tokio::test]
async fn split_connection_sends_ack_and_goaway_on_settings_window_overflow() {
    let (near, mut far) = duplex(1 << 16);
    let peer = tokio::spawn(async move {
        let mut preface = [0u8; 24];
        far.read_exact(&mut preface).await.unwrap();
        far.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();

        let mut seen = Vec::new();
        let mut sent_overflow = false;
        while let Ok(frame) = read_raw_frame(&mut far).await {
            let is_headers = frame.0 == 1;
            seen.push(frame);
            if is_headers && !sent_overflow {
                sent_overflow = true;
                let inc: u32 = 0x7fff_ffff - 65_535;
                let mut wu = [0, 0, 4, 8, 0, 0, 0, 0, 1, 0, 0, 0, 0];
                wu[9..13].copy_from_slice(&inc.to_be_bytes());
                far.write_all(&wu).await.unwrap();

                let mut settings = [0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0];
                settings[11..15].copy_from_slice(&65_536u32.to_be_bytes());
                far.write_all(&settings).await.unwrap();
            }
        }
        seen
    });

    let (sender, conn) = handshake_split(&client_builder_within(None), Box::new(near))
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (_resp, _send) = sender
        .clone()
        .ready()
        .await
        .unwrap()
        .send_request(http::Request::new(()), false)
        .unwrap();

    let driver_err = tokio::time::timeout(Duration::from_secs(2), driver)
        .await
        .expect("SplitConnection must terminate on SETTINGS window overflow")
        .unwrap()
        .expect_err("expected FLOW_CONTROL_ERROR from SplitConnection");
    assert_eq!(driver_err.reason(), Some(h2::Reason::FLOW_CONTROL_ERROR));

    let frames = tokio::time::timeout(Duration::from_secs(2), peer)
        .await
        .expect("peer must observe EOF after GOAWAY")
        .unwrap();
    let second_ack_pos = frames
        .iter()
        .enumerate()
        .filter(|(_, (kind, flags, payload))| *kind == 4 && (*flags & 1) == 1 && payload.is_empty())
        .nth(1)
        .expect("peer must receive SETTINGS ACK for overflow SETTINGS")
        .0;
    let (goaway_pos, goaway) = frames
        .iter()
        .enumerate()
        .find(|(_, (kind, _, _))| *kind == 7)
        .expect("peer must receive GOAWAY(FLOW_CONTROL_ERROR)");
    assert!(
        goaway_pos > second_ack_pos,
        "GOAWAY must arrive after the overflow SETTINGS ACK, frames={frames:?}"
    );
    assert!(goaway.2.len() >= 8);
    let code = u32::from_be_bytes([goaway.2[4], goaway.2[5], goaway.2[6], goaway.2[7]]);
    assert_eq!(code, u32::from(h2::Reason::FLOW_CONTROL_ERROR));
    drop(sender);
}
