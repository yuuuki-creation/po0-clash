use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use concord_common::{Stream, Tasks};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::sync::mpsc;
use tokio::time::{Instant, advance, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::super::{H2Body, ResponseCheck, client_builder_within, handshake_split};
use super::direct_write::controlled_duplex;

fn any_status() -> ResponseCheck {
    Box::new(|_| Ok(()))
}

/// Serves `io`, answering each request with 200 when `answer` holds, and reports each stream's
/// reset in order.
fn serve<T>(io: T, answer: bool) -> mpsc::UnboundedReceiver<h2::Reason>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (resets, reports) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut conn = h2::server::handshake(io).await.unwrap();
        while let Some(Ok((_request, mut respond))) = conn.accept().await {
            let resets = resets.clone();
            if !answer {
                tokio::spawn(async move {
                    if let Ok(reason) = std::future::poll_fn(|cx| respond.poll_reset(cx)).await {
                        let _ = resets.send(reason);
                    }
                });
            } else if let Ok(mut send) = respond.send_response(http::Response::new(()), false) {
                tokio::spawn(async move {
                    if let Ok(reason) = std::future::poll_fn(|cx| send.poll_reset(cx)).await {
                        let _ = resets.send(reason);
                    }
                });
            }
        }
    });
    reports
}

async fn server(
    answer: bool,
) -> (
    h2::client::SendRequest<Bytes>,
    mpsc::UnboundedReceiver<h2::Reason>,
) {
    let (near, far) = duplex(1 << 16);
    let resets = serve(far, answer);
    let (sender, conn) = h2::client::handshake(near).await.unwrap();
    tokio::spawn(conn);
    (sender, resets)
}

async fn reset_seen(resets: &mut mpsc::UnboundedReceiver<h2::Reason>) -> Option<h2::Reason> {
    timeout(Duration::from_secs(1), resets.recv())
        .await
        .ok()
        .flatten()
}

/// Another request's response is the barrier: once it is in, so is the first one's, and the
/// owner has not run yet.
#[tokio::test(start_paused = true)]
async fn a_response_in_before_its_owner_runs_past_the_deadline_fails_the_open_and_resets_it() {
    for late in [false, true] {
        let (mut sender, mut resets) = server(true).await;
        let (response, send) = sender.send_request(http::Request::new(()), false).unwrap();
        let (marker, _marker_send) = sender.send_request(http::Request::new(()), false).unwrap();
        marker.await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let (mut body, owner) = H2Body::opening(send, response, deadline, any_status(), || {});
        if late {
            advance(Duration::from_secs(2)).await;
        }
        owner.await;
        let read = timeout(Duration::from_secs(1), body.read(&mut [0u8; 1])).await;
        if late {
            assert_eq!(read.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert_eq!(reset_seen(&mut resets).await, Some(h2::Reason::CANCEL));
        } else {
            assert!(read.is_err(), "{read:?}");
            assert_eq!(reset_seen(&mut resets).await, None);
        }
    }
}

/// The write half waits on the paused transport, not on the stream, when the open fails; it
/// still gets the open's own error, and the transport stays paused.
#[tokio::test(start_paused = true)]
async fn an_open_that_fails_reaches_a_write_half_held_up_by_the_transport() {
    for stop in [false, true] {
        let (client, far, control) = controlled_duplex(1 << 16);
        let mut resets = serve(far, false);
        let (sender, conn) = handshake_split(&client_builder_within(None), client)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut sender = sender.ready().await.unwrap();
        let (response, send) = sender.send_request(http::Request::new(()), false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let (body, owner) = H2Body::opening(send, response, deadline, any_status(), || {});
        let halt = CancellationToken::new();
        let tasks = Tasks::current(TaskTracker::new(), halt.clone());
        drop(tasks.spawn(owner));
        let (mut read, mut write) = Box::new(body).into_split();
        let paused = control.pause_flush_and_notify();
        let writer = tokio::spawn(async move {
            write.write_all(b"early").await?;
            write.flush().await
        });
        timeout(Duration::from_secs(1), paused)
            .await
            .unwrap()
            .unwrap();
        assert!(!writer.is_finished());
        if stop {
            halt.cancel();
        } else {
            advance(Duration::from_secs(6)).await;
        }
        let kind = if stop {
            io::ErrorKind::BrokenPipe
        } else {
            io::ErrorKind::TimedOut
        };
        let written = timeout(Duration::from_secs(1), writer).await;
        assert_eq!(written.unwrap().unwrap().unwrap_err().kind(), kind);
        let got = timeout(Duration::from_secs(1), read.read(&mut [0u8; 1])).await;
        assert_eq!(got.unwrap().unwrap_err().kind(), kind);
        control.set_flush_paused(false);
        assert_eq!(reset_seen(&mut resets).await, Some(h2::Reason::CANCEL));
    }
}

/// A stream given up before its owner runs is never checked, and the owner cancels it, not h2's
/// last reference, which a handle the test holds keeps alive. Tokio's unbiased select would take
/// the ready response half the time, so the case runs often enough to catch it.
#[tokio::test(start_paused = true)]
async fn a_stream_given_up_before_its_owner_runs_is_cancelled_unchecked() {
    for _ in 0..32 {
        let (mut sender, mut resets) = server(true).await;
        let (response, send) = sender.send_request(http::Request::new(()), false).unwrap();
        let (marker, _marker_send) = sender.send_request(http::Request::new(()), false).unwrap();
        marker.await.unwrap();
        let _held = send.reset_handle();
        let checked = Arc::new(AtomicBool::new(false));
        let seen = checked.clone();
        let check: ResponseCheck = Box::new(move |_| {
            seen.store(true, Ordering::SeqCst);
            Ok(())
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let (body, owner) = H2Body::opening(send, response, deadline, check, || {});
        drop(body);
        owner.await;
        assert!(!checked.load(Ordering::SeqCst));
        assert_eq!(reset_seen(&mut resets).await, Some(h2::Reason::CANCEL));
    }
}

#[tokio::test(start_paused = true)]
async fn stopping_the_task_that_owns_an_open_fails_the_read_and_resets_the_stream() {
    let (mut sender, mut resets) = server(false).await;
    let (response, send) = sender.send_request(http::Request::new(()), false).unwrap();
    let stop = CancellationToken::new();
    let tasks = Tasks::current(TaskTracker::new(), stop.clone());
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut body, owner) = H2Body::opening(send, response, deadline, any_status(), || {});
    drop(tasks.spawn(owner));
    stop.cancel();
    let read = timeout(Duration::from_secs(1), body.read(&mut [0u8; 1])).await;
    assert_eq!(read.unwrap().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(reset_seen(&mut resets).await, Some(h2::Reason::CANCEL));
}
