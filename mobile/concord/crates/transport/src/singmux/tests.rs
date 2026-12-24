use std::io;
use std::time::Duration;

use concord_common::sync::lock;
use concord_common::{Address, BoxStream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, duplex};

use super::h2mux::client_builder_within;
use super::padding::{encode_request, padding_conn, protocol_conn};
use super::wire::{MuxStreamKind, client_stream, encode_stream_request};
use super::{MuxDialFn, MuxProtocol, SingMuxClient, SingMuxOptions};

/// sing-mux's `EncodeStreamRequest` bytes (`protocol.go:151-164`).
#[test]
fn stream_requests_carry_all_three_address_families() {
    let v6 = [0x20, 1, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    for (host, port, wire) in [
        ("1.2.3.4", 80, vec![0, 0, 1, 1, 2, 3, 4, 0, 80]),
        (
            "2001:db8::1",
            443,
            [&[0, 0, 4][..], &v6, &[1, 187]].concat(),
        ),
        ("a.b", 65535, vec![0, 0, 3, 3, b'a', b'.', b'b', 255, 255]),
    ] {
        let destination = Address::new(host, port);
        let request = encode_stream_request(MuxStreamKind::Tcp, &destination).unwrap();
        assert_eq!(request, wire, "{host}");
    }
}

#[test]
fn session_request_layout() {
    assert_eq!(encode_request(0, 2, false), [0, 2]);
    let padded = encode_request(1, 1, true);
    assert_eq!(&padded[..3], [1, 1, 1]);
    let len = usize::from(u16::from_be_bytes([padded[3], padded[4]]));
    assert!((256..768).contains(&len));
    assert_eq!(padded.len(), 5 + len);
    assert_eq!(encode_request(1, 0, false), [1, 0, 0]);
}

#[tokio::test]
async fn padding_applies_to_the_first_sixteen_frames_each_way() {
    let (a, b) = duplex(1 << 20);
    let mut near = padding_conn(Box::new(a));
    let mut far = padding_conn(Box::new(b));
    for i in 0..40u8 {
        let payload = vec![i; 100 + usize::from(i)];
        near.write_all(&payload).await.unwrap();
        near.flush().await.unwrap();
        let mut got = vec![0u8; payload.len()];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(got, payload);
        far.write_all(&payload).await.unwrap();
        far.flush().await.unwrap();
        let mut back = vec![0u8; payload.len()];
        near.read_exact(&mut back).await.unwrap();
        assert_eq!(back, payload);
    }
}

#[tokio::test]
async fn padded_frames_grow_the_wire_only_at_the_start() {
    let (a, mut raw) = duplex(1 << 20);
    let mut near = padding_conn(Box::new(a));
    for _ in 0..17 {
        near.write_all(b"x").await.unwrap();
    }
    near.flush().await.unwrap();
    drop(near);
    let mut wire = Vec::new();
    raw.read_to_end(&mut wire).await.unwrap();
    let mut at = 0;
    for _ in 0..16 {
        assert_eq!(&wire[at..at + 2], [0, 1]);
        let pad = usize::from(u16::from_be_bytes([wire[at + 2], wire[at + 3]]));
        assert!((256..768).contains(&pad));
        at += 4 + 1 + pad;
    }
    assert_eq!(&wire[at..], b"x");
}

#[tokio::test]
async fn the_request_leads_the_first_write() {
    let (a, mut raw) = duplex(1 << 16);
    let mut conn = protocol_conn(Box::new(a), vec![9, 9]);
    conn.write_all(b"first").await.unwrap();
    conn.write_all(b"second").await.unwrap();
    drop(conn);
    let mut wire = Vec::new();
    raw.read_to_end(&mut wire).await.unwrap();
    assert_eq!(wire, b"\x09\x09firstsecond");
}

#[tokio::test]
async fn split_padding_halves_move_data_both_ways_at_once() {
    let (a, b) = duplex(1 << 20);
    let (mut near_read, near_write) = padding_conn(Box::new(a)).into_split();
    let (mut far_read, far_write) = padding_conn(Box::new(b)).into_split();
    let payload = vec![7u8; 3000];
    let send = |mut write: concord_common::BoxWrite| {
        let payload = payload.clone();
        tokio::spawn(async move {
            for chunk in payload.chunks(100) {
                write.write_all(chunk).await.unwrap();
            }
            write.shutdown().await.unwrap();
        })
    };
    let (s1, s2) = (send(near_write), send(far_write));
    let (mut got_far, mut got_near) = (Vec::new(), Vec::new());
    let (r1, r2) = tokio::join!(
        far_read.read_to_end(&mut got_far),
        near_read.read_to_end(&mut got_near)
    );
    r1.unwrap();
    r2.unwrap();
    s1.await.unwrap();
    s2.await.unwrap();
    assert_eq!(got_far, payload);
    assert_eq!(got_near, payload);
}

#[tokio::test]
async fn split_protocol_conn_still_leads_with_the_request() {
    let (a, b) = duplex(1 << 16);
    let (mut read, mut write) = protocol_conn(Box::new(a), vec![9, 9]).into_split();
    let (mut far_read, mut far_write) = tokio::io::split(b);
    let writer = tokio::spawn(async move {
        write.write_all(b"hi").await.unwrap();
        write.shutdown().await.unwrap();
    });
    far_write.write_all(b"yo").await.unwrap();
    far_write.shutdown().await.unwrap();
    let mut got = Vec::new();
    read.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"yo");
    let mut wire = Vec::new();
    far_read.read_to_end(&mut wire).await.unwrap();
    assert_eq!(wire, b"\x09\x09hi");
    writer.await.unwrap();
}

#[tokio::test]
async fn split_client_stream_reads_after_its_write_half_shuts() {
    let (a, b) = duplex(1 << 16);
    let stream = client_stream(
        Box::new(a),
        MuxStreamKind::Tcp,
        &Address::new("1.2.3.4", 80),
    )
    .unwrap();
    let (mut read, mut write) = (Box::new(stream) as BoxStream).into_split();
    let (mut far_read, mut far_write) = tokio::io::split(b);
    let writer = tokio::spawn(async move {
        write.write_all(b"ping").await.unwrap();
        write.shutdown().await.unwrap();
    });
    let mut wire = Vec::new();
    far_read.read_to_end(&mut wire).await.unwrap();
    assert!(wire.ends_with(b"ping"));
    writer.await.unwrap();
    far_write.write_all(&[0]).await.unwrap();
    far_write.write_all(b"pong").await.unwrap();
    far_write.shutdown().await.unwrap();
    let mut got = Vec::new();
    read.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"pong");
}

#[tokio::test]
async fn a_read_before_any_write_gets_the_request_out_with_a_zero_length_write() {
    let (a, mut far) = duplex(1 << 16);
    let destination = Address::new("1.2.3.4", 25);
    let mut stream = client_stream(Box::new(a), MuxStreamKind::Tcp, &destination).unwrap();
    assert_eq!(stream.write(&[]).await.unwrap(), 0);
    let request = encode_stream_request(MuxStreamKind::Tcp, &destination).unwrap();
    let mut wire = vec![0u8; request.len()];
    tokio::time::timeout(Duration::from_secs(5), far.read_exact(&mut wire))
        .await
        .expect("the request did not leave on a zero-length write")
        .unwrap();
    assert_eq!(wire, request);
    far.write_all(b"\x00220 ready").await.unwrap();
    let mut banner = [0u8; 9];
    stream.read_exact(&mut banner).await.unwrap();
    assert_eq!(&banner, b"220 ready");
    assert_eq!(stream.write(&[]).await.unwrap(), 0);
    stream.write_all(b"EHLO").await.unwrap();
    drop(stream);
    let mut rest = Vec::new();
    far.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest, b"EHLO");
}

#[tokio::test]
async fn the_first_write_carries_all_its_data_and_later_writes_pass_through() {
    let (a, mut far) = duplex(1 << 20);
    let destination = Address::new("1.2.3.4", 80);
    let mut stream = client_stream(Box::new(a), MuxStreamKind::Tcp, &destination).unwrap();
    let first: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(stream.write(&first).await.unwrap(), first.len());
    let second = vec![5u8; 100_000];
    assert_eq!(stream.write(&second).await.unwrap(), second.len());
    let request = encode_stream_request(MuxStreamKind::Tcp, &destination).unwrap();
    let mut wire = vec![0u8; request.len() + first.len() + second.len()];
    far.read_exact(&mut wire).await.unwrap();
    let (head, rest) = wire.split_at(request.len());
    assert_eq!(head, request);
    assert_eq!(&rest[..first.len()], &first[..]);
    assert_eq!(&rest[first.len()..], &second[..]);
}

#[tokio::test]
async fn h2mux_advertises_the_sing_mux_frame_size_and_go_connection_window() {
    let (near, mut far) = duplex(1 << 16);
    let observed = tokio::spawn(async move { crate::h2io::tests::client_settings(&mut far).await });
    let io = Box::new(near) as BoxStream;
    let (sender, conn) = client_builder_within(None)
        .handshake::<_, bytes::Bytes>(io)
        .await
        .unwrap();
    let driver = tokio::spawn(conn);
    let (settings, update) = observed.await.unwrap();
    assert_eq!(settings.get(&2), Some(&0));
    assert_eq!(settings.get(&4), Some(&(4 << 20)));
    assert_eq!(settings.get(&5), Some(&(32 << 10)));
    assert_eq!(update, 1 << 30);
    drop(sender);
    driver.abort();
}

#[tokio::test]
async fn a_closed_client_dials_a_new_session_for_the_next_stream() {
    let peers = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dial: MuxDialFn = {
        let peers = peers.clone();
        std::sync::Arc::new(move |_| {
            let (near, far) = duplex(1 << 16);
            lock(&peers).push(far);
            Box::pin(async move { Ok(Box::new(near) as BoxStream) })
        })
    };
    let options = SingMuxOptions {
        protocol: MuxProtocol::Smux,
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        concord_common::Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);
    client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    client.reset();
    client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    assert_eq!(lock(&peers).len(), 2);
}

#[tokio::test]
async fn h2mux_opens_another_session_at_peer_stream_limit() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let connections = Arc::new(AtomicUsize::new(0));
    let dial: MuxDialFn = {
        let connections = connections.clone();
        Arc::new(move |_| {
            let connections = connections.clone();
            Box::pin(async move {
                let (near, mut far) = duplex(1 << 20);
                connections.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut req = [0u8; 2];
                    if far.read_exact(&mut req).await.is_err() {
                        return;
                    }
                    let Ok(mut conn) = h2::server::Builder::new()
                        .max_concurrent_streams(2)
                        .handshake::<_, bytes::Bytes>(far)
                        .await
                    else {
                        return;
                    };
                    while let Some(Ok((request, mut respond))) = conn.accept().await {
                        tokio::spawn(async move {
                            let mut body = request.into_body();
                            let Ok(mut send) = respond.send_response(
                                http::Response::builder().status(200).body(()).unwrap(),
                                false,
                            ) else {
                                return;
                            };
                            let _ = send.send_data(bytes::Bytes::from_static(&[0]), false);
                            while let Some(Ok(chunk)) = body.data().await {
                                let _ = body.flow_control().release_capacity(chunk.len());
                                if send.send_data(chunk, false).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });
                Ok(Box::new(near) as BoxStream)
            })
        })
    };
    let options = SingMuxOptions {
        protocol: MuxProtocol::H2Mux,
        max_streams: 10,
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        concord_common::Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);
    let mut streams = Vec::new();
    for idx in 0..3u8 {
        let stream = tokio::time::timeout(Duration::from_secs(2), async {
            let mut s = client
                .connect_tcp(&target, &Default::default())
                .await
                .unwrap();
            s.write_all(&[idx]).await.unwrap();
            s.flush().await.unwrap();
            let mut header = [0u8; 10];
            s.read_exact(&mut header).await.unwrap();
            s
        })
        .await
        .expect("h2mux stream stalled past peer concurrent-stream limit");
        streams.push(stream);
    }
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    drop(streams);
}

#[tokio::test]
async fn h2mux_evicts_a_session_whose_h2_streams_lock_is_poisoned() {
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Context;
    use tokio::io::ReadBuf;

    let connections = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let dial: MuxDialFn = {
        let connections = connections.clone();
        let release = release.clone();
        Arc::new(move |_| {
            let connections = connections.clone();
            let release = release.clone();
            Box::pin(async move {
                let (near, mut far) = duplex(1 << 20);
                let idx = connections.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut req = [0u8; 2];
                    if far.read_exact(&mut req).await.is_err() {
                        return;
                    }
                    let Ok(mut conn) = h2::server::Builder::new()
                        .handshake::<_, bytes::Bytes>(far)
                        .await
                    else {
                        return;
                    };
                    if idx == 0 {
                        if let Some(Ok((_req, mut respond))) = conn.accept().await {
                            let Ok(mut send) = respond.send_response(
                                http::Response::builder().status(200).body(()).unwrap(),
                                false,
                            ) else {
                                return;
                            };
                            let _ = send.send_data(bytes::Bytes::from_static(&[0, 7]), false);
                            let mut released = std::pin::pin!(release.notified());
                            loop {
                                tokio::select! {
                                    () = &mut released => break,
                                    next = conn.accept() => if next.is_none() {
                                        return;
                                    },
                                }
                            }
                            let _ = send.send_data(bytes::Bytes::from_static(&[1]), false);
                            while conn.accept().await.is_some() {}
                        }
                        return;
                    }
                    while let Some(Ok((request, mut respond))) = conn.accept().await {
                        tokio::spawn(async move {
                            let mut body = request.into_body();
                            let Ok(mut send) = respond.send_response(
                                http::Response::builder().status(200).body(()).unwrap(),
                                false,
                            ) else {
                                return;
                            };
                            let _ = send.send_data(bytes::Bytes::from_static(&[0]), false);
                            while let Some(Ok(chunk)) = body.data().await {
                                let _ = body.flow_control().release_capacity(chunk.len());
                                if send.send_data(chunk, false).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });
                Ok(Box::new(near) as BoxStream)
            })
        })
    };
    let options = SingMuxOptions {
        protocol: MuxProtocol::H2Mux,
        max_streams: 10,
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        concord_common::Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);
    let mut first = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    first.read_exact(&mut [0u8; 1]).await.unwrap();
    let waker = crate::h2io::tests::panic_waker();
    let mut cx = Context::from_waker(&waker);
    let mut byte = [0u8; 1];
    let mut buf = ReadBuf::new(&mut byte);
    assert!(
        Pin::new(&mut first)
            .poll_read(&mut cx, &mut buf)
            .is_pending()
    );
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut second = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    second.write_all(b"z").await.unwrap();
    second.flush().await.unwrap();
    let mut reply = [0u8; 10];
    second.read_exact(&mut reply).await.unwrap();
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(first)));
}

#[tokio::test]
async fn reusable_session_offer_does_not_wait_on_a_dial() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let connections = Arc::new(AtomicUsize::new(0));
    let (dial2_entered_tx, dial2_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (dial2_release_tx, dial2_release_rx) = tokio::sync::oneshot::channel::<()>();
    let dial2_entered = Arc::new(std::sync::Mutex::new(Some(dial2_entered_tx)));
    let dial2_release = Arc::new(std::sync::Mutex::new(Some(dial2_release_rx)));
    let dial: MuxDialFn = {
        let connections = connections.clone();
        let dial2_entered = dial2_entered.clone();
        let dial2_release = dial2_release.clone();
        Arc::new(move |_| {
            let idx = connections.fetch_add(1, Ordering::SeqCst);
            let dial2_entered = dial2_entered.clone();
            let dial2_release = dial2_release.clone();
            Box::pin(async move {
                if idx == 1 {
                    let tx = lock(&dial2_entered).take();
                    if let Some(tx) = tx {
                        let _ = tx.send(());
                    }
                    let rx = lock(&dial2_release).take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                }
                let (near, far) = duplex(1 << 16);
                tokio::spawn(async move {
                    let _ = super::serve_session(
                        Box::new(far),
                        false,
                        &concord_common::Tasks::current(Default::default(), Default::default()),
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
                });
                Ok(Box::new(near) as BoxStream)
            })
        })
    };

    let options = SingMuxOptions {
        protocol: MuxProtocol::Smux,
        max_connections: 2,
        min_streams: 1,
        ..SingMuxOptions::default()
    };
    let client = SingMuxClient::with_windows(
        options,
        dial,
        concord_common::Tasks::current(Default::default(), Default::default()),
        None,
    );
    let target = Address::new("1.2.3.4", 80);

    // First stream dials session #0.
    let first = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    drop(first);
    assert_eq!(connections.load(Ordering::SeqCst), 1);

    for _ in 0..64 {
        let s = client
            .connect_tcp(&target, &Default::default())
            .await
            .unwrap();
        drop(s);
    }
    assert_eq!(connections.load(Ordering::SeqCst), 1);

    // While a second stream is dialing session #1, dropping the active stream on session #0
    // lets an open reuse it without waiting for that dial.
    let held = client
        .connect_tcp(&target, &Default::default())
        .await
        .unwrap();
    let slow_dial = tokio::spawn({
        let c = client.clone();
        let t = target.clone();
        async move { c.connect_tcp(&t, &Default::default()).await }
    });
    tokio::time::timeout(Duration::from_secs(5), dial2_entered_rx)
        .await
        .expect("second dial entered and paused")
        .unwrap();
    drop(held);
    let fast_reuse = tokio::time::timeout(
        Duration::from_secs(2),
        client.connect_tcp(&target, &Default::default()),
    )
    .await
    .expect("reusable open bypassed the dial in flight")
    .unwrap();
    drop(fast_reuse);
    let _ = dial2_release_tx.send(());
    let second = tokio::time::timeout(Duration::from_secs(5), slow_dial)
        .await
        .expect("second dial completed")
        .unwrap()
        .unwrap();
    drop(second);
}

struct OneStream(std::sync::Mutex<Option<BoxStream>>);

impl super::MuxSession for OneStream {
    fn reserve(&self) -> crate::h2io::StreamGuard {
        crate::h2io::reserve_stream(&std::sync::Arc::default())
    }

    fn open_reserved(
        &self,
        _: crate::h2io::StreamGuard,
    ) -> futures_util::future::BoxFuture<'_, io::Result<BoxStream>> {
        let stream = lock(&self.0)
            .take()
            .ok_or_else(|| io::Error::other("opened twice"));
        Box::pin(async move { stream })
    }

    fn streams(&self) -> usize {
        0
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn close(&self) {}
}

fn uvarint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

/// What the peer sends, then the end of what it sends.
async fn peer_sends(wire: Vec<u8>) -> (BoxStream, tokio::io::DuplexStream) {
    let (near, mut far) = duplex(1 << 20);
    far.write_all(&wire).await.unwrap();
    far.shutdown().await.unwrap();
    (Box::new(near), far)
}

async fn stream_error(wire: Vec<u8>) -> io::Error {
    let (near, _far) = peer_sends([vec![1], wire].concat()).await;
    let mut stream = client_stream(near, MuxStreamKind::Tcp, &Address::new("1.2.3.4", 80)).unwrap();
    stream.read(&mut [0u8; 8]).await.unwrap_err()
}

/// The reserved name is sing-mux's `BrutalExchangeDomain` (`brutal.go:14`).
#[tokio::test]
async fn the_brutal_exchange_asks_sing_mux_by_its_reserved_name() {
    let (near, mut far) = peer_sends([&[0, 1][..], &7u64.to_be_bytes()].concat()).await;
    let session = OneStream(std::sync::Mutex::new(Some(near)));
    assert_eq!(super::brutal_exchange(&session, 5).await.unwrap(), 7);
    let mut sent = Vec::new();
    far.read_to_end(&mut sent).await.unwrap();
    let wire = [
        &[0, 0, 3, 17][..],
        b"_BrutalBwExchange",
        &[0, 0],
        &5u64.to_be_bytes(),
    ]
    .concat();
    assert_eq!(sent, wire);
}

async fn brutal_error(wire: Vec<u8>) -> io::Error {
    let (near, _far) = peer_sends([vec![0, 0], wire].concat()).await;
    let session = OneStream(std::sync::Mutex::new(Some(near)));
    super::brutal_exchange(&session, 1).await.unwrap_err()
}

#[tokio::test]
async fn both_error_messages_take_their_length_as_go_reads_a_uvarint() {
    let overflow = [vec![0xFF; 9], vec![0x02]].concat();
    let unterminated = [vec![0x80; 10], vec![0x00]].concat();
    for wire in [overflow, unterminated] {
        assert_eq!(
            stream_error(wire.clone()).await.kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(brutal_error(wire).await.kind(), io::ErrorKind::InvalidData);
    }
}

#[tokio::test]
async fn both_error_messages_must_arrive_whole() {
    let short = vec![5, b'a', b'b', b'c'];
    assert_eq!(
        stream_error(short.clone()).await.kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        brutal_error(short).await.kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[tokio::test]
async fn both_error_messages_keep_at_most_one_sing_buffer_of_text() {
    let long = 40 * 1024;
    let wire = [uvarint(long as u64), vec![b'x'; long]].concat();
    let limit = "remote error: ".len() + super::SING_BUFFER as usize;
    for err in [stream_error(wire.clone()).await, brutal_error(wire).await] {
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(err.to_string().len(), limit);
    }
}

#[tokio::test]
async fn a_failed_error_message_read_again_gives_the_same_error() {
    let overflow = [vec![1, 0xFF], vec![0xFF; 8], vec![0x02], vec![0x80; 4]].concat();
    let (near, _far) = peer_sends(overflow).await;
    let mut stream = client_stream(near, MuxStreamKind::Tcp, &Address::new("1.2.3.4", 80)).unwrap();
    let first = stream.read(&mut [0u8; 8]).await.unwrap_err();
    let again = stream.read(&mut [0u8; 8]).await.unwrap_err();
    assert_eq!(first.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        (again.kind(), again.to_string()),
        (first.kind(), first.to_string())
    );
}

/// Reads `wire` with a fresh decoder twice, then what follows it on the stream.
async fn decode_then_tail(wire: &[u8]) -> (io::Error, io::Error, Vec<u8>) {
    use super::wire::ErrorMessage;

    let (mut near, mut far) = duplex(1 << 20);
    far.write_all(wire).await.unwrap();
    far.write_all(b"tail").await.unwrap();
    let mut message = ErrorMessage::default();
    let first = std::future::poll_fn(|cx| message.poll_read(&mut near, cx)).await;
    let again = std::future::poll_fn(|cx| message.poll_read(&mut near, cx)).await;
    let mut tail = [0u8; 4];
    let read = tokio::time::timeout(Duration::from_secs(1), near.read_exact(&mut tail)).await;
    assert!(matches!(read, Ok(Ok(_))), "{read:?}");
    (first, again, tail.to_vec())
}

#[tokio::test]
async fn an_error_message_reads_exactly_its_own_bytes() {
    let long = 40 * 1024;
    let whole = [uvarint(long as u64), vec![b'x'; long]].concat();
    let overflow = [vec![0xFF; 9], vec![0x02]].concat();
    for wire in [whole, overflow] {
        let (first, again, tail) = decode_then_tail(&wire).await;
        assert_eq!(
            (again.kind(), again.to_string()),
            (first.kind(), first.to_string())
        );
        assert_eq!(tail, b"tail");
    }
}

#[tokio::test]
async fn both_error_messages_keep_at_most_one_sing_buffer_of_text_that_is_not_utf8() {
    let long = 40 * 1024;
    let wire = [uvarint(long as u64), vec![0xFF; long]].concat();
    let limit = "remote error: ".len() + super::SING_BUFFER as usize;
    for err in [stream_error(wire.clone()).await, brutal_error(wire).await] {
        let text = err.to_string();
        assert!(text.len() <= limit, "{}", text.len());
        assert!(text.ends_with('\u{FFFD}'));
    }
}

#[tokio::test(start_paused = true)]
async fn both_error_messages_are_read_to_their_end() {
    let long = 40 * 1024;
    let message = [uvarint(long as u64), vec![b'x'; long]].concat();
    for brutal in [false, true] {
        let head = if brutal { vec![0, 0] } else { vec![1] };
        let wire = [head, message.clone()].concat();
        let (near, mut far) = duplex(1024);
        let writer = tokio::spawn(async move { far.write_all(&wire).await });
        let near: BoxStream = Box::new(near);
        let err = if brutal {
            let session = OneStream(std::sync::Mutex::new(Some(near)));
            super::brutal_exchange(&session, 1).await.unwrap_err()
        } else {
            let mut stream =
                client_stream(near, MuxStreamKind::Tcp, &Address::new("1.2.3.4", 80)).unwrap();
            stream.read(&mut [0u8; 8]).await.unwrap_err()
        };
        assert_eq!(err.kind(), io::ErrorKind::Other);
        let written = tokio::time::timeout(Duration::from_secs(1), writer).await;
        assert!(
            matches!(written, Ok(Ok(Ok(())))),
            "brutal {brutal}: {written:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_error_message_holds_no_more_than_its_text_while_it_is_read() {
    use super::wire::ErrorMessage;

    let long = 40 * 1024;
    let (mut near, mut far) = duplex(1 << 20);
    far.write_all(&uvarint(long as u64)).await.unwrap();
    far.write_all(&vec![b'x'; long - 1024]).await.unwrap();
    let mut message = ErrorMessage::default();
    let read = std::future::poll_fn(|cx| message.poll_read(&mut near, cx));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), read)
            .await
            .is_err()
    );
    let ErrorMessage::Body { left, text } = &message else {
        panic!("not reading the body");
    };
    assert_eq!((*left, text.len()), (1024, super::SING_BUFFER as usize));
}

/// Admits no stream the first time it is asked, and every time after.
/// Once the stream request is out, an owned write moves its storage into the HTTP/2 DATA
/// frame instead of being copied through `poll_write`.
#[tokio::test]
async fn an_owned_write_reaches_the_h2_stream_once_the_request_is_out() {
    use concord_common::Stream;
    use concord_common::stream_buffer::ReadBufferOptions;
    use tokio::io::AsyncWrite;

    use crate::h2io::{H2Body, Incoming};

    let (near, far) = duplex(1 << 16);
    let (received_tx, received_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut conn = h2::server::handshake(far).await.unwrap();
        let (request, mut respond) = conn.accept().await.unwrap().unwrap();
        respond
            .send_response(http::Response::new(()), false)
            .unwrap();
        tokio::spawn(async move {
            let mut body = request.into_body();
            let mut got = Vec::new();
            while let Some(data) = body.data().await {
                let data = data.unwrap();
                got.extend_from_slice(&data);
                body.flow_control().release_capacity(data.len()).unwrap();
            }
            let _ = received_tx.send(got);
        });
        while conn.accept().await.is_some() {}
    });
    let (mut sender, connection) = h2::client::handshake(near).await.unwrap();
    let client = tokio::spawn(connection);
    let (response, send) = sender.send_request(http::Request::new(()), false).unwrap();
    let response = response.await.unwrap();
    let body: BoxStream = Box::new(H2Body::new(send, Incoming::Body(response.into_body())));
    let destination = Address::new("1.2.3.4", 80);
    let mut stream = client_stream(body, MuxStreamKind::Tcp, &destination).unwrap();
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_write(cx, &[]))
        .await
        .unwrap();
    let options =
        ReadBufferOptions::for_copy(Default::default(), stream.write_requirements()).unwrap();
    let mut buffer = options.take();
    buffer.spare_mut()[..4].copy_from_slice(b"data");
    buffer.advance(4).unwrap();
    let n = std::future::poll_fn(|cx| stream.poll_write_buffer(cx, &mut buffer))
        .await
        .unwrap();
    assert_eq!(n, 4);
    assert_eq!(
        buffer.tailroom(),
        0,
        "the buffer kept its storage, so the write was copied"
    );
    stream.shutdown().await.unwrap();
    let request = encode_stream_request(MuxStreamKind::Tcp, &destination).unwrap();
    assert_eq!(received_rx.await.unwrap(), [&request[..], b"data"].concat());
    client.abort();
    server.abort();
}

/// Takes plain writes up to a byte budget and appends owned buffers whole, so the order the
/// bytes arrive in shows which path each write took.
struct Budgeted {
    budget: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl AsyncRead for Budgeted {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Pending
    }
}

impl tokio::io::AsyncWrite for Budgeted {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        use std::sync::atomic::Ordering;
        let take = data.len().min(self.budget.load(Ordering::Relaxed));
        if take == 0 {
            return std::task::Poll::Pending;
        }
        self.budget.fetch_sub(take, Ordering::Relaxed);
        lock(&self.written).extend_from_slice(&data[..take]);
        std::task::Poll::Ready(Ok(take))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl concord_common::Stream for Budgeted {
    fn poll_write_buffer(
        &mut self,
        _: &mut std::task::Context<'_>,
        buffer: &mut concord_common::stream_buffer::StreamBuffer,
    ) -> std::task::Poll<io::Result<usize>> {
        let n = buffer.len();
        lock(&self.written).extend_from_slice(buffer.take_owned().as_slice());
        std::task::Poll::Ready(Ok(n))
    }
}

#[test]
fn an_owned_write_waits_for_the_request_and_first_write_to_drain() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Waker};

    use concord_common::Stream;
    use concord_common::stream_buffer::{ReadBufferOptions, StreamBuffer};
    use tokio::io::AsyncWrite;

    fn owned<S: Stream>(stream: &S, data: &[u8]) -> StreamBuffer {
        let options =
            ReadBufferOptions::for_copy(Default::default(), stream.write_requirements()).unwrap();
        let mut buffer = options.take();
        buffer.spare_mut()[..data.len()].copy_from_slice(data);
        buffer.advance(data.len()).unwrap();
        buffer
    }

    let destination = Address::new("1.2.3.4", 80);
    let request = encode_stream_request(MuxStreamKind::Tcp, &destination).unwrap();
    let budget = Arc::new(AtomicUsize::new(request.len() + 2));
    let written = Arc::new(std::sync::Mutex::new(Vec::new()));
    let inner: BoxStream = Box::new(Budgeted {
        budget: budget.clone(),
        written: written.clone(),
    });
    let mut stream = client_stream(inner, MuxStreamKind::Tcp, &destination).unwrap();
    let mut cx = Context::from_waker(Waker::noop());

    let mut first = owned(&stream, b"first");
    let wrote = stream.poll_write_buffer(&mut cx, &mut first);
    assert!(
        matches!(wrote, std::task::Poll::Ready(Ok(5))),
        "got {wrote:?}"
    );
    budget.store(usize::MAX, Ordering::Relaxed);
    let mut second = owned(&stream, b"second");
    let wrote = stream.poll_write_buffer(&mut cx, &mut second);
    assert!(
        matches!(wrote, std::task::Poll::Ready(Ok(6))),
        "got {wrote:?}"
    );
    let flushed = std::pin::Pin::new(&mut stream).poll_flush(&mut cx);
    assert!(
        matches!(flushed, std::task::Poll::Ready(Ok(()))),
        "got {flushed:?}"
    );

    assert_eq!(
        *lock(&written),
        [&request[..], b"first", b"second"].concat()
    );
}
