use std::io::Write;

use futures_util::StreamExt;

use super::*;
use crate::body_pool::{BodyLease, BodyPool};
use crate::rewrite::apply_rules;

fn decoded_capacity(content: &Content) -> usize {
    match content {
        Content::Encoded { decoded, .. } => decoded.capacity(),
        Content::Plain(_) => panic!("a plain body"),
    }
}
fn gzip(text: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text).unwrap();
    encoder.finish().unwrap()
}

fn deflate(text: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text).unwrap();
    encoder.finish().unwrap()
}

fn header(encoding: &str) -> HeaderMap {
    let mut map = HeaderMap::new();
    if !encoding.is_empty() {
        map.insert(http::header::CONTENT_ENCODING, encoding.parse().unwrap());
    }
    map
}

async fn drain(body: Body) -> Vec<u8> {
    body.collect().await.unwrap().to_bytes().to_vec()
}

fn replay(data: Bytes, trailers: Option<HeaderMap>) -> Body {
    ResumedBody::from_buffered(data, test_lease(1024), trailers, None).boxed_unsync()
}

fn test_lease(cap: usize) -> BodyLease {
    BodyLease::empty(BodyPool::new(cap.max(1)))
}

/// What a read left, as a caller after the decoded bytes sees it.
enum Buffered {
    Whole(Bytes, Option<HeaderMap>, BodyLease),
    Rest { body: Body, length: Option<u64> },
}

/// Judges the encoding as the callers of [`collect_body`] do.
async fn read_whole(
    header: &mut HeaderMap,
    source: ResumedBody,
    limit: i64,
) -> io::Result<Buffered> {
    let state = match Coding::for_body(header, source.length, u64::try_from(limit).unwrap_or(0)) {
        Some(coding) => collect_body(source, limit, coding).await?,
        None => BodyState::Open(source),
    };
    Ok(match state {
        BodyState::Whole {
            content,
            trailers,
            lease,
            ..
        } => Buffered::Whole(content.into_plain(header), trailers, lease),
        BodyState::Open(rest) => Buffered::Rest {
            length: rest.length,
            body: rest.into_body(),
        },
        BodyState::Sealed(_) => panic!("reading seals nothing"),
    })
}

#[tokio::test]
async fn a_prefix_past_the_limit_of_this_read_is_replayed_not_taken_whole() {
    let mut source = ResumedBody::stream(full(b"".as_slice()), None, test_lease(64));
    source.head = Bytes::from_static(b"12345678");
    let read = read_whole(&mut HeaderMap::new(), source, 4).await.unwrap();
    let Buffered::Rest { body, .. } = read else {
        panic!("a prefix past the limit is not the whole body");
    };
    assert_eq!(drain(body).await, b"12345678");
}

async fn rewrite_whole(
    header: &HeaderMap,
    body: Body,
    length: Option<u64>,
    limit: i64,
    lease: BodyLease,
) -> io::Result<BodyState> {
    match Coding::for_body(header, length, u64::try_from(limit).unwrap_or(0)) {
        Some(coding) => collect_body(ResumedBody::stream(body, length, lease), limit, coding).await,
        None => Ok(BodyState::Open(ResumedBody::stream(body, length, lease))),
    }
}

#[test]
fn only_a_single_readable_encoding_is_undone() {
    let of = |fields: &[&[u8]]| {
        let mut headers = HeaderMap::new();
        for field in fields {
            let value = http::HeaderValue::from_bytes(field).unwrap();
            headers.append(http::header::CONTENT_ENCODING, value);
        }
        Coding::for_body(&headers, None, 1024).is_some()
    };
    assert!(of(&[]) && of(&[b"gzip"]) && of(&[b"deflate"]));
    for fields in [
        &[b"br".as_slice()] as &[&[u8]],
        &[b"gzip, gzip"],
        &[b"gzip", b"gzip"],
        &[b"identity", b"gzip"],
        &[b"\xff"],
    ] {
        assert!(!of(fields), "{fields:?}");
    }
}

#[tokio::test]
async fn a_plain_body_is_read_whole() {
    let mut map = header("");
    let got = read_whole(
        &mut map,
        ResumedBody::stream(full("hello"), Some(5), test_lease(1024)),
        100,
    )
    .await
    .unwrap();
    assert!(matches!(got, Buffered::Whole(data, None, _) if data.as_ref() == b"hello"));
}

#[tokio::test]
async fn the_trailers_after_a_body_read_whole_are_kept_and_sent_on() {
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
    let mut map = header("");
    let got = read_whole(
        &mut map,
        ResumedBody::stream(
            replay(Bytes::from_static(b"hello"), Some(trailers.clone())),
            None,
            test_lease(1024),
        ),
        100,
    )
    .await
    .unwrap();
    let Buffered::Whole(data, Some(kept), _) = got else {
        panic!("no trailers");
    };
    assert_eq!((data.as_ref(), &kept), (&b"hello"[..], &trailers));
    let sent = replay(data, Some(kept)).collect().await.unwrap();
    assert_eq!(sent.trailers(), Some(&trailers));
    assert_eq!(sent.to_bytes(), "hello");
}

#[tokio::test]
async fn a_gzip_body_is_decoded_and_loses_its_coding() {
    let mut map = header("gzip");
    let got = read_whole(
        &mut map,
        ResumedBody::stream(full(gzip(b"hello ad")), None, test_lease(1024)),
        100,
    )
    .await
    .unwrap();
    assert!(matches!(got, Buffered::Whole(data, None, _) if data.as_ref() == b"hello ad"));
    assert!(map.get(http::header::CONTENT_ENCODING).is_none());
}

#[tokio::test]
async fn a_body_over_its_declared_length_passes_on_as_it_came() {
    let mut map = header("gzip");
    let got = read_whole(
        &mut map,
        ResumedBody::stream(full("0123456789"), Some(10), test_lease(1024)),
        5,
    )
    .await
    .unwrap();
    match got {
        Buffered::Rest { body, length } => {
            assert_eq!(length, Some(10));
            assert_eq!(drain(body).await, b"0123456789");
        }
        Buffered::Whole(..) => panic!("buffered"),
    }
    assert!(map.get(http::header::CONTENT_ENCODING).is_some());
}

#[tokio::test]
async fn an_unknown_coding_passes_on_untouched() {
    let mut map = header("br");
    let got = read_whole(
        &mut map,
        ResumedBody::stream(full("raw"), None, test_lease(1024)),
        100,
    )
    .await
    .unwrap();
    assert!(matches!(got, Buffered::Rest { length: None, .. }));
    assert!(map.get(http::header::CONTENT_ENCODING).is_some());
}

#[tokio::test]
async fn compressed_bodies_over_the_limit_pass_through_raw_with_encoding_intact() {
    let text = b"0123456789".repeat(1000);
    for (coding, encoded) in [("gzip", gzip(&text)), ("deflate", deflate(&text))] {
        for known_length in [Some(encoded.len() as u64), None] {
            let mut map = header(coding);
            // Split into multiple chunks so both prefix retention and remaining stream pass-through
            // are exercised.
            let mid = encoded.len() / 2;
            let frames = vec![
                Ok::<_, io::Error>(Frame::data(Bytes::copy_from_slice(&encoded[..mid]))),
                Ok::<_, io::Error>(Frame::data(Bytes::copy_from_slice(&encoded[mid..]))),
            ];
            let body =
                http_body_util::StreamBody::new(futures_util::stream::iter(frames)).boxed_unsync();
            let got = read_whole(
                &mut map,
                ResumedBody::stream(body, known_length, test_lease(1024)),
                100,
            )
            .await
            .unwrap();
            match got {
                Buffered::Rest { body, length } => {
                    assert_eq!(length, known_length);
                    assert_eq!(
                        map.get(http::header::CONTENT_ENCODING)
                            .and_then(|v| v.to_str().ok()),
                        Some(coding)
                    );
                    assert_eq!(drain(body).await, encoded);
                }
                Buffered::Whole(..) => panic!("expected raw passthrough for {coding}"),
            }
        }
    }
}

#[tokio::test]
async fn a_corrupt_gzip_body_is_an_error() {
    let mut map = header("gzip");
    assert!(
        read_whole(
            &mut map,
            ResumedBody::stream(full("not gzip at all, really"), None, test_lease(1024)),
            100
        )
        .await
        .is_err()
    );
}

/// Buffers a deflate body that ends in trailers and decodes past `cap`; returns the raw wire
/// bytes it then yields, its headers, and its trailers, which must come last.
async fn fallback_with_trailers(text: &[u8], cap: i64) -> (Vec<u8>, HeaderMap, HeaderMap) {
    let mut trailers = HeaderMap::new();
    trailers.insert("x-trailer", http::HeaderValue::from_static("kept"));
    let frames = [
        Frame::data(Bytes::from(deflate(text))),
        Frame::trailers(trailers),
    ];
    let stream = futures_util::stream::iter(frames).map(Ok::<_, io::Error>);
    let body = http_body_util::StreamBody::new(stream).boxed_unsync();
    let mut headers = header("deflate");
    let Buffered::Rest { mut body, .. } = read_whole(
        &mut headers,
        ResumedBody::stream(body, None, test_lease(64 * 1024)),
        cap,
    )
    .await
    .unwrap() else {
        panic!("expected a fallback");
    };
    let mut raw = Vec::new();
    let mut trailers = None;
    while let Some(frame) = body.frame().await {
        match frame.unwrap().into_data() {
            Ok(data) => {
                assert!(trailers.is_none(), "data after the trailers");
                raw.extend_from_slice(&data);
            }
            Err(frame) => trailers = frame.into_trailers().ok(),
        }
    }
    (raw, headers, trailers.expect("no trailers"))
}

#[tokio::test]
async fn a_decode_overflow_sends_trailers_after_the_raw_data() {
    let text = b"0123456789".repeat(6000);
    let (raw, headers, trailers) = fallback_with_trailers(&text, 100).await;
    assert_eq!(headers[http::header::CONTENT_ENCODING], "deflate");
    assert_eq!(raw, deflate(&text));
    assert_eq!(trailers["x-trailer"], "kept");
}

#[tokio::test]
async fn unknown_length_compressed_body_over_wire_limit_passes_through_without_feeding_overflow_frame()
 {
    use flate2::{Compression, GzBuilder};
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut enc = GzBuilder::new()
        .comment(vec![b'x'; 300])
        .write(Vec::new(), Compression::default());
    enc.write_all(b"ok").unwrap();
    let wire = enc.finish().unwrap();
    assert!(wire.len() > 300);

    let mut headers = HeaderMap::new();
    headers.insert(http::header::CONTENT_ENCODING, "gzip".parse().unwrap());
    let mut trailer_map = HeaderMap::new();
    trailer_map.insert("x-trailer", "wire-limit".parse().unwrap());

    // Frame 1 (60 B) fits within limit=100; Frame 2 (80 B) crosses limit; Frame 3 + trailers
    // must remain unread until passthrough consumes Buffered::Rest.
    let f1 = Bytes::copy_from_slice(&wire[..60]);
    let f2 = Bytes::copy_from_slice(&wire[60..140]);
    let f3 = Bytes::copy_from_slice(&wire[140..]);
    let pulled = Arc::new(AtomicUsize::new(0));
    let pulled_stream = pulled.clone();
    let frames = vec![
        Ok(Frame::data(f1.clone())),
        Ok(Frame::data(f2)),
        Ok(Frame::data(f3)),
        Ok(Frame::trailers(trailer_map)),
    ];
    let stream = futures_util::stream::iter(frames).inspect(move |_| {
        pulled_stream.fetch_add(1, Ordering::SeqCst);
    });
    let body: Body = http_body_util::StreamBody::new(stream).boxed_unsync();

    let collected = collect_body(
        ResumedBody::stream(body, None, test_lease(1024)),
        100,
        Coding::for_body(&headers, None, 100).unwrap(),
    )
    .await
    .unwrap();
    let BodyState::Open(resumed) = collected else {
        panic!("wire bytes exceeding limit must pass through as Rest");
    };
    let length = resumed.length;
    let mut rest = resumed.into_body();
    assert_eq!(length, None);
    assert_eq!(headers[http::header::CONTENT_ENCODING], "gzip");
    assert_eq!(
        pulled.load(Ordering::SeqCst),
        2,
        "frame 3 must not be polled from upstream until passthrough"
    );

    let mut got_raw = Vec::new();
    let mut got_trailers = HeaderMap::new();
    while let Some(frame) = rest.frame().await {
        let frame = frame.unwrap();
        match frame.into_data() {
            Ok(data) => got_raw.extend_from_slice(&data),
            Err(frame) => {
                if let Ok(tr) = frame.into_trailers() {
                    got_trailers.extend(tr);
                }
            }
        }
    }
    assert_eq!(pulled.load(Ordering::SeqCst), 4);
    assert_eq!(got_raw, wire);
    assert_eq!(got_trailers["x-trailer"], "wire-limit");
}

#[tokio::test]
async fn the_tap_reports_data_and_its_end_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let seen = Arc::new(AtomicUsize::new(0));
    let ended = Arc::new(AtomicUsize::new(0));
    let (s, e) = (seen.clone(), ended.clone());
    let tap = Tap::new(
        full("abcd"),
        Some(Box::new(move |data| {
            s.fetch_add(data.len(), Ordering::SeqCst);
        })),
        Some(Box::new(move || {
            e.fetch_add(1, Ordering::SeqCst);
        })),
    );
    assert_eq!(drain(tap.boxed_unsync()).await, b"abcd");
    assert_eq!(
        (seen.load(Ordering::SeqCst), ended.load(Ordering::SeqCst)),
        (4, 1)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn elevated_file_body_refuses_post_compile_symlink_parent_swap_and_hard_link() {
    use std::os::unix::fs::{MetadataExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let sub = dir.path().join("mitm/resources/sub");
    std::fs::create_dir_all(&sub).unwrap();
    let file_path = sub.join("big.bin");
    let payload = vec![b'a'; LOCAL_PIECE + 16];
    std::fs::write(&file_path, &payload).unwrap();

    let meta = std::fs::metadata(dir.path()).unwrap();
    let home = Arc::new(HomeDir::with_owner(dir.path(), meta.uid(), meta.gid()));
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );

    let body = file_body(home.clone(), file_path.clone(), None, &tasks)
        .await
        .unwrap();
    assert_eq!(drain(body).await, payload);

    // Replace target with a hard link after compile.
    std::fs::remove_file(&file_path).unwrap();
    let secret = dir.path().join("secret.bin");
    std::fs::write(&secret, b"secret-bytes").unwrap();
    std::fs::hard_link(&secret, &file_path).unwrap();
    let Err(err) = file_body(home.clone(), file_path.clone(), None, &tasks).await else {
        panic!("hard-linked file_body must be rejected when elevated");
    };
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    // Replace parent directory with a symlink to outside after compile.
    std::fs::remove_dir_all(&sub).unwrap();
    std::fs::write(outside.path().join("big.bin"), b"outside-secret").unwrap();
    symlink(outside.path(), &sub).unwrap();
    let Err(err) = file_body(home, file_path, None, &tasks).await else {
        panic!("symlink-parent file_body must be rejected");
    };
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
}

#[tokio::test]
async fn gzip_header_fields_multi_member_and_irregular_chunks_cap_exact() {
    use flate2::Compression;
    use flate2::GzBuilder;
    use std::io::Write;

    let mut gz = Vec::new();
    {
        let mut enc = GzBuilder::new()
            .extra(vec![0xAA; 1024])
            .filename("ignored-long-filename.bin")
            .comment("ignored-long-comment-field")
            .write(&mut gz, Compression::default());
        enc.write_all(b"member-one-").unwrap();
        enc.finish().unwrap();
    }
    {
        let mut enc = GzBuilder::new()
            .extra(b"xy".to_vec())
            .write(&mut gz, Compression::default());
        enc.write_all(b"member-two").unwrap();
        enc.finish().unwrap();
    }
    let chunks: Vec<Bytes> = gz.chunks(7).map(Bytes::copy_from_slice).collect();
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_ENCODING,
        http::HeaderValue::from_static("gzip"),
    );
    let pool = crate::body_pool::BodyPool::new(1 << 16);
    let lease = BodyLease::empty(pool.clone());
    let BodyState::Whole { content, lease, .. } =
        rewrite_whole(&headers, stream_chunks(chunks), None, 4096, lease)
            .await
            .unwrap()
    else {
        panic!("expected Whole");
    };
    assert_eq!(content.bytes(), b"member-one-member-two");
    assert!(headers.contains_key(http::header::CONTENT_ENCODING));
    drop((content, lease));
    assert_eq!(pool.available_permits(), 1 << 16);

    // Irregular uncompressed chunks are joined into the one frame every reader shares.
    let odd_chunks = vec![
        Bytes::from(vec![b'a'; 17]),
        Bytes::from(vec![b'b'; 31]),
        Bytes::from(vec![b'c'; 19]),
        Bytes::from(vec![b'd'; 23]),
    ];
    let plain_headers = HeaderMap::new();
    let lease = BodyLease::empty(pool.clone());
    let BodyState::Whole { content, lease, .. } =
        rewrite_whole(&plain_headers, stream_chunks(odd_chunks), None, 256, lease)
            .await
            .unwrap()
    else {
        panic!("expected Whole");
    };
    assert!(matches!(content, Content::Plain(_)));
    assert_eq!(content.bytes().len(), 90);
    assert_eq!(lease.accounted(), 96, "the capacity of the joined buffer");
    drop((content, lease));
    assert_eq!(pool.available_permits(), 1 << 16);

    // Single-frame uncompressed body avoids allocating `decoded`.
    let lease = BodyLease::empty(pool.clone());
    let BodyState::Whole { content, .. } = rewrite_whole(
        &plain_headers,
        full(Bytes::from_static(b"single-frame")),
        Some(12),
        256,
        lease,
    )
    .await
    .unwrap() else {
        panic!("expected Whole");
    };
    assert!(matches!(content, Content::Plain(_)));
    assert_eq!(content.bytes(), b"single-frame");
}

fn stream_chunks(chunks: Vec<Bytes>) -> Body {
    use futures_util::stream;
    let frames = chunks
        .into_iter()
        .map(|c| Ok::<Frame<Bytes>, io::Error>(Frame::data(c)));
    http_body_util::StreamBody::new(stream::iter(frames)).boxed_unsync()
}

fn whole(pool: &Arc<BodyPool>) -> Body {
    let lease = BodyLease::from_permit(pool.try_acquire(4).unwrap());
    let mut body = ExchangeBody::open(empty(), None, lease);
    body.replace("data", None);
    body.into_body(&HeaderMap::new())
}

#[test]
fn an_empty_replay_discards_the_allocation_behind_the_empty_view() {
    let pool = BodyPool::new(4);
    let lease = BodyLease::from_permit(pool.try_acquire(4).unwrap());
    let head = Bytes::from(Vec::<u8>::with_capacity(4));
    assert!(head.is_empty() && head.is_unique());
    let replay = ResumedBody::from_buffered(head, lease, None, Some(0));
    assert_eq!(pool.used(), 0);
    assert!(replay.head.is_empty() && !replay.head.is_unique());
}

#[test]
fn an_empty_whole_body_drops_its_storage_before_returning_the_charge() {
    struct Storage(Arc<BodyPool>, std::sync::mpsc::Sender<usize>);

    impl AsRef<[u8]> for Storage {
        fn as_ref(&self) -> &[u8] {
            &[]
        }
    }

    impl Drop for Storage {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.used());
        }
    }

    let pool = BodyPool::new(4);
    let lease = BodyLease::from_permit(pool.try_acquire(4).unwrap());
    let mut body = ExchangeBody::open(empty(), None, lease);
    let (tx, at_drop) = std::sync::mpsc::channel();
    body.replace(Bytes::from_owner(Storage(pool.clone(), tx)), None);
    let sent = body.into_body(&HeaderMap::new());
    assert_eq!(at_drop.try_recv(), Ok(4));
    assert_eq!(pool.used(), 0);
    drop(sent);
}

#[tokio::test]
async fn a_trailers_only_body_returns_its_charge_before_the_first_poll() {
    let pool = BodyPool::new(4);
    let lease = BodyLease::from_permit(pool.try_acquire(4).unwrap());
    let mut body = ExchangeBody::open(empty(), None, lease);
    body.replace("data", None);
    let mut trailers = HeaderMap::new();
    trailers.insert("x-end", http::HeaderValue::from_static("1"));
    body.replace(Bytes::new(), Some(trailers.clone()));
    let mut sent = body.into_body(&HeaderMap::new());
    let before = pool.used();
    let frame = sent.frame().await.unwrap().unwrap();
    assert_eq!(frame.into_trailers().unwrap(), trailers);
    let after = pool.used();
    assert!(sent.frame().await.is_none());
    assert_eq!((before, after, pool.used()), (0, 0, 0));
    assert!(pool.try_acquire(4).is_some());
}

#[tokio::test]
async fn an_empty_replay_releases_only_the_senders_share() {
    let pool = BodyPool::new(4);
    let worker = BodyLease::from_permit(pool.try_acquire(4).unwrap());
    let replay = ResumedBody::from_buffered(Bytes::new(), worker.clone(), None, Some(0));
    let mut sent = BodyState::Sealed(replay).into_body();
    assert_eq!(sent.size_hint().exact(), Some(0));
    assert_eq!(pool.used(), 4);
    drop(worker);
    assert_eq!(pool.used(), 0);
    assert!(sent.frame().await.is_none());
}

#[tokio::test]
async fn a_request_slice_keeps_the_charge_after_upload_cancellation() {
    let pool = BodyPool::new(4);
    let mut request = whole(&pool);
    let data = request.frame().await.unwrap().unwrap().into_data().unwrap();
    let slice = data.slice(1..);
    drop((request, data));
    assert_eq!(slice, "ata");
    assert!(pool.try_acquire(1).is_none());
    drop(slice);
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn a_response_clone_keeps_the_charge_past_the_taps_end() {
    let pool = BodyPool::new(4);
    let mut response = Tap::new(whole(&pool), None, None);
    let data = response
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let copy = data.clone();
    assert!(response.frame().await.is_none());
    drop((response, data));
    assert!(pool.try_acquire(1).is_none());
    drop(copy);
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn a_prefix_handed_out_leaves_nothing_charged_while_the_tail_is_slow() {
    let pool = BodyPool::new(64);
    let lease = BodyLease::from_permit(pool.try_acquire(8).unwrap());
    let tail = http_body_util::StreamBody::new(futures_util::stream::pending::<
        io::Result<Frame<Bytes>>,
    >());
    let mut resumed =
        ResumedBody::from_buffered(Bytes::from_static(b"12345678"), lease, None, None);
    resumed.tail = Some(tail.boxed_unsync());
    assert!(resumed.frame().await.unwrap().is_ok());
    assert_eq!(pool.used(), 0);
    assert!(futures_util::FutureExt::now_or_never(resumed.frame()).is_none());
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn a_first_frame_past_the_limit_leaves_nothing_charged() {
    let pool = BodyPool::new(64);
    let lease = BodyLease::from_permit(pool.try_acquire(8).unwrap());
    let source = ResumedBody::stream(full(b"0123456789".as_slice()), None, lease);
    let read = collect_body(source, 4, Coding::Identity).await.unwrap();
    assert!(matches!(read, BodyState::Open(_)));
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn a_declared_length_past_the_lease_takes_no_more_of_the_pool_before_its_bytes() {
    let pool = BodyPool::new(4096);
    let lease = BodyLease::from_permit(pool.try_acquire(8).unwrap());
    let none = http_body_util::StreamBody::new(futures_util::stream::pending::<
        io::Result<Frame<Bytes>>,
    >());
    let source = ResumedBody::stream(none.boxed_unsync(), Some(1024), lease);
    let mut read = std::pin::pin!(collect_body(source, 4096, Coding::Gzip));
    assert!(futures_util::FutureExt::now_or_never(read.as_mut()).is_none());
    assert_eq!(pool.used(), 8);
}

#[test]
fn an_append_past_the_cap_changes_nothing() {
    let pool = BodyPool::new(64);
    let mut lease = BodyLease::empty(pool.clone());
    let mut buf = Vec::new();
    assert!(!append(&mut buf, b"12345", 4, 0, &mut lease));
    assert_eq!((buf.capacity(), pool.used()), (0, 0));
}

#[tokio::test]
async fn decoded_output_is_charged_beside_the_wire() {
    const LIMIT: usize = 16 * 1024;
    let wire = deflate(&[b'A'; LIMIT]);
    for (pooled, whole) in [(LIMIT, false), (LIMIT + wire.len(), true)] {
        let lease = BodyLease::empty(BodyPool::new(pooled));
        let source = ResumedBody::stream(stream_chunks(vec![wire.clone().into()]), None, lease);
        match collect_body(source, LIMIT as i64, Coding::Deflate)
            .await
            .unwrap()
        {
            BodyState::Whole { .. } => assert!(whole, "{pooled}"),
            BodyState::Open(rest) => {
                assert!(!whole, "{pooled}");
                assert_eq!(drain(rest.into_body()).await, wire);
            }
            BodyState::Sealed(_) => panic!("reading seals nothing"),
        }
    }
}

#[tokio::test]
async fn many_small_frames_are_kept_in_one_charged_buffer() {
    let chunks = vec![Bytes::from_static(b"x"); 100];
    let pool = BodyPool::new(1024);
    let lease = BodyLease::empty(pool.clone());
    let source = ResumedBody::stream(stream_chunks(chunks), None, lease);
    let Buffered::Whole(data, _, lease) = read_whole(&mut HeaderMap::new(), source, 128)
        .await
        .unwrap()
    else {
        panic!("expected Whole");
    };
    assert_eq!(data.len(), 100);
    assert!(pool.used() >= data.len(), "{}", pool.used());
    drop(lease);
    assert_eq!(pool.used(), 0);
}

#[test]
fn each_replacement_of_a_rule_is_charged_beside_the_one_it_reads() {
    let pool = BodyPool::new(8192);
    let mut lease = BodyLease::empty(pool.clone());
    assert!(lease.ensure(400));
    let fallback = lease.clone();
    let input = Bytes::from(vec![b'a'; 400]);
    let rule = crate::rules::parse_body_rewrite("http-response ^http:// a bb bb cc").unwrap();
    let (_, lease) = apply_rules(Content::Plain(input), &[Arc::new(rule)], 4096, lease);
    // The input, the first output of 800 and the second of 800 were alive together.
    assert!(pool.used() >= 400 + 800 + 800, "{}", pool.used());
    drop((lease, fallback));
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn the_buffers_of_one_body_are_charged_together() {
    let text = vec![b'a'; 400];
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    std::io::Write::write_all(&mut encoder, &text).unwrap();
    let wire = encoder.finish().unwrap();
    let wire_len = wire.len();
    let pool = BodyPool::new(8192);
    let BodyState::Whole { content, lease, .. } = rewrite_whole(
        &header("gzip"),
        full(wire),
        None,
        1024,
        BodyLease::empty(pool.clone()),
    )
    .await
    .unwrap() else {
        panic!("expected Whole");
    };
    let fallback = lease.clone();
    let alive = wire_len + decoded_capacity(&content);
    assert!(pool.used() >= alive, "{} < {alive}", pool.used());

    let rule = crate::rules::parse_body_rewrite("http-response ^http:// a bb c d").unwrap();
    let (outcome, lease) = apply_rules(content, &[Arc::new(rule)], 1024, lease);
    let crate::rewrite::RewriteOutcome::Rewritten(out) = outcome else {
        panic!("expected Rewritten");
    };
    // The decoded input was alive while the output grew.
    let alive = wire_len + text.len() + out.len();
    assert!(pool.used() >= alive, "{} < {alive}", pool.used());
    drop((lease, fallback));
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn rest_fallback_retains_prefix_permit_until_drained_or_cancelled() {
    let headers = HeaderMap::new();

    let pool = crate::body_pool::BodyPool::new(128);
    let initial = pool.try_acquire(30).unwrap();
    let f1 = Bytes::from(vec![b'a'; 30]);
    let f2 = Bytes::from(vec![b'b'; 25]);
    let f3 = Bytes::from(vec![b'c'; 20]);
    let f4 = Bytes::from(vec![b'd'; 10]);
    let BodyState::Open(resumed) = rewrite_whole(
        &headers,
        stream_chunks(vec![f1.clone(), f2.clone(), f3.clone(), f4.clone()]),
        None,
        60,
        BodyLease::from_permit(initial),
    )
    .await
    .unwrap() else {
        panic!("expected Rest on wire-cap overflow");
    };
    assert_eq!(resumed.length, None);
    let mut body = resumed.into_body();
    assert_eq!(
        pool.used(),
        60,
        "a fallback must keep the buffered prefix's permit"
    );
    let got1 = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(got1, [&f1[..], &f2[..]].concat());
    assert_eq!(pool.used(), 60, "permit stays held while prefix remains");
    let got3 = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(got3, f3);
    assert_eq!(pool.used(), 60);
    drop(got1);
    assert_eq!(pool.used(), 0);
    let got4 = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(got4, f4);
    assert!(body.frame().await.is_none());
    assert_eq!(pool.used(), 0);

    let p2 = pool.try_acquire(30).unwrap();
    let BodyState::Open(resumed) = rewrite_whole(
        &headers,
        stream_chunks(vec![f1.clone(), f2.clone(), f3.clone()]),
        None,
        60,
        BodyLease::from_permit(p2),
    )
    .await
    .unwrap() else {
        panic!("expected Rest");
    };
    let mut body = resumed.into_body();
    assert_eq!(pool.used(), 60);
    let prefix = body.frame().await.unwrap().unwrap();
    drop(body);
    assert_eq!(pool.used(), 60);
    drop(prefix);
    assert_eq!(pool.used(), 0);

    // First frame alone exceeds cap (even after empty data frames): no approved prefix was
    //    buffered, so unused initial permit releases immediately while triggering frame streams.
    let p3 = pool.try_acquire(60).unwrap();
    let big = Bytes::from(vec![b'x'; 80]);
    let BodyState::Open(resumed) = rewrite_whole(
        &headers,
        stream_chunks(vec![Bytes::new(), big.clone()]),
        None,
        60,
        BodyLease::from_permit(p3),
    )
    .await
    .unwrap() else {
        panic!("expected Rest");
    };
    assert_eq!(pool.used(), 0);
    assert_eq!(drain(resumed.into_body()).await, big);

    let gz = gzip(&b"0123456789".repeat(100));
    let mid = gz.len() / 2;
    let gz_headers = header("gzip");
    let p4 = pool.try_acquire(64).unwrap();
    let BodyState::Open(resumed) = rewrite_whole(
        &gz_headers,
        stream_chunks(vec![
            Bytes::copy_from_slice(&gz[..mid]),
            Bytes::copy_from_slice(&gz[mid..]),
        ]),
        None,
        64,
        BodyLease::from_permit(p4),
    )
    .await
    .unwrap() else {
        panic!("expected Rest on gzip decode overflow");
    };
    let body = resumed.into_body();
    assert!(pool.used() >= 64);
    assert_eq!(drain(body).await, gz);
    assert_eq!(pool.used(), 0);
}

#[test]
fn file_body_tracks_blocking_open_in_tasks_tracker() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("tracked.txt");
        std::fs::write(&file_path, b"hello-file-body").unwrap();
        let home = Arc::new(HomeDir::new(dir.path()));

        // Occupy the sole blocking worker so the queued Tasks::spawn_blocking call stays
        // deterministically parked in the tracker with zero timing race.
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx.await.unwrap();

        let tracker = tokio_util::task::TaskTracker::new();
        let tasks = concord_common::Tasks::current(
            tracker.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        let fut = tokio::spawn(async move { file_body(home, file_path, None, &tasks).await });
        tokio::task::yield_now().await;
        assert_eq!(
            tracker.len(),
            1,
            "file_body must register its blocking open in Tasks::tracker"
        );

        drop(release_tx);
        blocker.await.unwrap();
        let body = fut.await.unwrap().unwrap();
        assert_eq!(drain(body).await, b"hello-file-body");
        tracker.close();
        tracker.wait().await;
        assert_eq!(tracker.len(), 0);
    });
}

#[tokio::test]
async fn a_second_read_replays_the_prefix_then_the_frame_it_has_no_room_for() {
    // The cached prefix fits the cap, the frame held after it does not.
    let encoded = gzip(&b"A".repeat(400));
    let split = encoded.len() - 8;
    let f1 = Bytes::copy_from_slice(&encoded[..split]);
    let f2 = Bytes::copy_from_slice(&encoded[split..]);

    let pool = BodyPool::new(512);
    let mut lease = BodyLease::empty(pool.clone());
    assert!(lease.ensure(256));
    let mut resumed = ResumedBody::from_buffered(f1.clone(), lease, None, None);
    resumed.overflow = Some(f2.clone());

    let mut headers = header("gzip");
    let cap = encoded.len() as i64 - 1;
    let Buffered::Rest { mut body, .. } = read_whole(&mut headers, resumed, cap).await.unwrap()
    else {
        panic!("a second read past the cap must fall back to Rest");
    };
    assert_eq!(headers[http::header::CONTENT_ENCODING], "gzip");

    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(first, f1);
    assert!(pool.used() >= 256);
    drop(first);
    assert_eq!(pool.used(), 0);
    let second = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(second, f2);
    assert_eq!(pool.used(), 0, "released before the overflow frame");
    assert!(body.frame().await.is_none());
    assert_eq!(pool.used(), 0);
}
