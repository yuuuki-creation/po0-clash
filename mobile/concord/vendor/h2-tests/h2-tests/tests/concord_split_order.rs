//! Concord-owned wire-order contracts for `handshake_split`: `SplitConnection` flushes
//! connection control frames (`SETTINGS ACK`) ahead of queued stream `HEADERS`.

#![cfg(feature = "split-client")]

use futures::{StreamExt, TryStreamExt};
use h2_support::prelude::*;

#[tokio::test]
async fn split_send_recv_data_writes_settings_ack_before_headers() {
    h2_support::trace_init!();

    let mock = mock_io::Builder::new()
        .handshake()
        .write(frames::SETTINGS_ACK)
        .write(&[
            0, 0, 16, 1, 4, 0, 0, 0, 1, 131, 135, 65, 139, 157, 41, 172, 75, 143, 168, 233, 25,
            151, 33, 233, 132,
        ])
        .write(&[0, 0, 5, 0, 1, 0, 0, 0, 1, 104, 101, 108, 108, 111])
        .read(&[
            0, 0, 1, 1, 4, 0, 0, 0, 1, 136, 0, 0, 5, 0, 1, 0, 0, 0, 1, 119, 111, 114, 108, 100,
        ])
        .build();

    let (mut client, mut h2) = client::Builder::new().handshake(mock).await.unwrap();

    let request = Request::builder()
        .method(Method::POST)
        .uri("https://http2.akamai.com/")
        .body(())
        .unwrap();

    let (response, mut stream) = client.send_request(request, false).unwrap();
    stream.reserve_capacity(5);
    let mut stream = h2.drive(util::wait_for_capacity(stream, 5)).await;
    stream.send_data("hello".into(), true).unwrap();

    let resp = h2.run(response).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let (_, body) = resp.into_parts();
    let bytes: Vec<_> = h2.run(body.try_collect()).await.unwrap();
    assert_eq!(bytes.len(), 1);
    assert_eq!(bytes[0], &b"world"[..]);

    h2.await.unwrap();
}

#[tokio::test]
async fn split_send_trailers_immediately_writes_settings_ack_before_headers() {
    h2_support::trace_init!();

    let mock = mock_io::Builder::new()
        .handshake()
        .write(frames::SETTINGS_ACK)
        .write(&[
            0, 0, 0x10, 1, 4, 0, 0, 0, 1, 0x82, 0x87, 0x41, 0x8B, 0x9D, 0x29, 0xAC, 0x4B, 0x8F,
            0xA8, 0xE9, 0x19, 0x97, 0x21, 0xE9, 0x84, 0, 0, 0x0A, 1, 5, 0, 0, 0, 1, 0x40, 0x83,
            0xF6, 0x7A, 0x66, 0x84, 0x9C, 0xB4, 0x50, 0x7F,
        ])
        .read(&[
            0, 0, 1, 1, 4, 0, 0, 0, 1, 0x88, 0, 0, 0x0B, 0, 1, 0, 0, 0, 1, 0x68, 0x65, 0x6C, 0x6C,
            0x6F, 0x20, 0x77, 0x6F, 0x72, 0x6C, 0x64,
        ])
        .build();

    let (mut client, mut h2) = client::handshake(mock).await.unwrap();

    let request = Request::builder()
        .uri("https://http2.akamai.com/")
        .body(())
        .unwrap();

    let (response, mut stream) = client.send_request(request, false).unwrap();

    let mut trailers = HeaderMap::new();
    trailers.insert("zomg", "hello".parse().unwrap());
    stream.send_trailers(trailers).unwrap();

    let response = h2.run(response).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (_, mut body) = response.into_parts();
    let _ = h2.run(body.next()).await.unwrap().unwrap();
    assert!(h2.run(body.next()).await.is_none());
    assert!(h2
        .run(poll_fn(|cx| body.poll_trailers(cx)))
        .await
        .unwrap()
        .is_none());

    h2.await.unwrap();
}

#[tokio::test]
async fn split_client_settings_header_table_size_zero_stops_indexing() {
    h2_support::trace_init!();

    let io = mock_io::Builder::new()
        .handshake_read_settings(&[0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 0x1, 0, 0, 0, 0])
        .write(frames::SETTINGS_ACK)
        .write(&[
            0, 0, 0x11, 1, 5, 0, 0, 0, 1, 0x20, 0x82, 0x87, 0x1, 0x8B, 0x9D, 0x29, 0xAC, 0x4B,
            0x8F, 0xA8, 0xE9, 0x19, 0x97, 0x21, 0xE9, 0x84,
        ])
        .read(&[0, 0, 1, 1, 5, 0, 0, 0, 1, 137])
        .write(&[
            0, 0, 0x10, 1, 5, 0, 0, 0, 3, 0x82, 0x87, 0x1, 0x8B, 0x9D, 0x29, 0xAC, 0x4B, 0x8F,
            0xA8, 0xE9, 0x19, 0x97, 0x21, 0xE9, 0x84,
        ])
        .read(&[0, 0, 1, 1, 5, 0, 0, 0, 3, 137])
        .build();

    let (mut client, mut conn) = client::handshake(io).await.expect("handshake");

    let req1 = client.get("https://http2.akamai.com");
    conn.drive(req1).await.expect("req1");

    let req2 = client.get("https://http2.akamai.com");
    conn.drive(req2).await.expect("req2");
}
