use super::*;
use crate::body::{BodyState, Content, empty};
use crate::body_pool::BodyLease;
use crate::rules::parse_body_rewrite;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

async fn apply_off_runtime(
    data: Bytes,
    rules: Vec<Arc<BodyRewrite>>,
    max_bytes: usize,
    budget: Duration,
) -> Bytes {
    let pool = crate::body_pool::BodyPool::new(max_bytes.max(1));
    let initial = data.len().min(max_bytes);
    let lease = match pool.try_acquire(initial) {
        Some(permit) if initial > 0 => BodyLease::from_permit(permit),
        _ => BodyLease::empty(pool),
    };
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let length = Some(data.len() as u64);
    let mut body = ExchangeBody::open(full(data), length, lease);
    rewrite_body(
        &mut HeaderMap::new(),
        &mut body,
        RewriteInput {
            limit: i64::try_from(max_bytes).unwrap(),
            rules,
            coding: crate::body::Coding::Identity,
            jq: crate::limits::JqGate::new(2, crate::limits::JQ_MEMORY),
        },
        &tasks,
        budget,
    )
    .await
    .unwrap();
    body.into_body(&HeaderMap::new())
        .collect()
        .await
        .unwrap()
        .to_bytes()
}

fn rules(lines: &[&str]) -> Vec<Arc<BodyRewrite>> {
    lines
        .iter()
        .map(|line| Arc::new(parse_body_rewrite(line).unwrap()))
        .collect()
}

const SLOW: &str = r"http-response-jq ^http:// '.n = (reduce range(3000000) as $i (0; . + $i))'";

#[tokio::test]
async fn a_long_rewrite_leaves_the_runtime_free() {
    let ticks = Arc::new(AtomicUsize::new(0));
    let ticker = tokio::spawn({
        let ticks = ticks.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(1)).await;
                ticks.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    let started = Instant::now();
    let out = apply_off_runtime(
        Bytes::from_static(b"{}"),
        rules(&[SLOW]),
        1 << 20,
        Duration::from_secs(600),
    )
    .await;
    ticker.abort();
    assert_eq!(&out[..], br#"{"n":4499998500000}"#);
    assert!(
        ticks.load(Ordering::Relaxed) > 0,
        "the ticker on the same thread never ran in {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_rewrite_past_its_budget_keeps_the_body() {
    let out = apply_off_runtime(
        Bytes::from_static(b"{}"),
        rules(&[SLOW]),
        1 << 20,
        Duration::from_millis(1),
    )
    .await;
    assert_eq!(&out[..], b"{}");
    let out = apply_off_runtime(
        Bytes::from_static(b"{\"ad\":1}"),
        rules(&[
            r"http-response ^http:// ad noad",
            "http-response-jq ^http:// '.x = 1'",
        ]),
        1 << 20,
        Duration::from_secs(600),
    )
    .await;
    assert_eq!(&out[..], br#"{"noad":1,"x":1}"#);
    let raw = Bytes::from_static(&[0xff, 0xfe]);
    assert_eq!(
        apply_off_runtime(
            raw.clone(),
            rules(&[SLOW]),
            1 << 20,
            Duration::from_secs(600)
        )
        .await,
        raw
    );

    // Replacement and jq outputs exceeding max_bytes are rejected without growing past the cap.
    let regex_over = apply_off_runtime(
        Bytes::from_static(b"aaaa"),
        rules(&[r"http-response ^http:// a bbbbbbbb"]),
        16,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(&regex_over[..], b"aaaa");
    let jq_over = apply_off_runtime(
        Bytes::from_static(br#"{"a":"1234"}"#),
        rules(&[r#"http-response-jq ^http:// '.a = "01234567890123456789"'"#]),
        16,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(&jq_over[..], br#"{"a":"1234"}"#);
}

#[test]
fn a_request_adapts_to_http1_and_http2() {
    let mut out = http::Request::new(empty());
    *out.method_mut() = http::Method::GET;
    adapt(&mut out, true, true, "example.test:8443", "/p?q=1").unwrap();
    assert_eq!(out.uri().to_string(), "https://example.test:8443/p?q=1");
    assert!(out.headers().get(HOST).is_none());
    adapt(&mut out, false, true, "example.test:8443", "/p?q=1").unwrap();
    assert_eq!(out.uri().to_string(), "/p?q=1");
    assert_eq!(out.headers().get(HOST).unwrap(), "example.test:8443");
    assert_eq!(out.version(), Version::HTTP_11);
}

#[tokio::test]
async fn zero_hit_body_rewrite_leaves_the_bytes_as_they_were() {
    let input = Bytes::from("plain text without any token".repeat(64));
    let out = apply_off_runtime(
        input.clone(),
        rules(&[
            r"http-response ^http:// never_matches replaced",
            "http-response-jq ^http:// '.x = 1'",
        ]),
        1 << 20,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(out, input);

    let chained = apply_off_runtime(
        Bytes::from_static(b"alpha beta"),
        rules(&[
            r"http-response ^http:// missing hit",
            r"http-response ^http:// beta gamma",
            r"http-response ^http:// also_missing hit",
        ]),
        1 << 20,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(&chained[..], b"alpha gamma");
}

#[tokio::test]
async fn small_known_length_concurrent_growth_and_chained_overflow_and_timeout_lease() {
    // 1. Small known-length bodies growing concurrently charge the shared body pool.
    let pool = crate::body_pool::BodyPool::new(64);
    let make_work = |pool: &Arc<crate::body_pool::BodyPool>, text: &'static [u8]| {
        let p = pool.try_acquire(text.len()).unwrap();
        (
            Content::Plain(Bytes::from_static(text)),
            BodyLease::from_permit(p),
        )
    };
    let expand_rule = rules(&[r"http-response ^http:// a bbbbbbbbbbbb"]);
    let (content, lease) = make_work(&pool, b"aaaa");
    let (first_outcome, first_lease) = apply_rules(content, &expand_rule, 64, lease);
    match first_outcome {
        RewriteOutcome::Rewritten(out) => assert_eq!(out.len(), 48),
        _ => panic!("first small body must acquire extra permits and expand"),
    }
    assert!(first_lease.accounted() >= 48);
    assert!(pool.available_permits() <= 16);

    let (content, lease) = make_work(&pool, b"aaaa");
    let (second_outcome, second_lease) = apply_rules(content, &expand_rule, 64, lease);
    assert!(
        matches!(second_outcome, RewriteOutcome::Overflow),
        "second concurrent growth must overflow once shared pool cannot cover capacity"
    );
    drop((first_lease, second_lease));
    assert_eq!(pool.available_permits(), 64);

    // 2. Chained rules: rule 1 rewrites, rule 2 overflows -> entire exchange overflows and
    // discards rule 1's partial rewrite.
    let (content, lease) = make_work(&pool, b"alpha beta");
    let chained = rules(&[
        r"http-response ^http:// alpha ALPHA",
        r"http-response ^http:// beta 01234567890123456789",
    ]);
    let (chained_over, _) = apply_rules(content, &chained, 16, lease);
    assert!(matches!(chained_over, RewriteOutcome::Overflow));

    // 3. Timeout abandons waiting only; the work keeps BOTH its BodyLease permits AND its
    //    jq_slots concurrency permit until the dedicated "mitm-jq" thread actually exits.
    let timeout_pool = crate::body_pool::BodyPool::new(1024);
    let jq = crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY);
    let p = timeout_pool.try_acquire(512).unwrap();
    let (held_content, entered, release) = crate::testing::content_held_at_first_rewrite(b"{}");
    let test_tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let timed = tokio::time::timeout(
        Duration::from_secs(10),
        run_work_off_runtime(
            held_content,
            rules(&[
                r"http-response-jq ^http:// '.n = 1'",
                r"http-response-jq ^http:// '.m = 2'",
            ]),
            1024,
            BodyLease::from_permit(p),
            Duration::from_millis(1),
            jq.clone(),
            &test_tasks,
        ),
    )
    .await
    .expect("the caller stops waiting at its budget");
    assert!(timed.is_none());
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .expect("the jq thread reached its work")
        .unwrap();
    assert!(
        timeout_pool.available_permits() <= 512,
        "body permits must remain held while timed-out jq thread is still running"
    );
    assert_eq!(
        jq.slots.used(),
        1,
        "timed-out jq job must keep occupying its jq_slots permit until thread exit"
    );
    assert!(
        jq.memory.used() > 0,
        "its parse tree stays charged until the thread exits"
    );

    // While the timed-out job still holds the sole jq slot, a second jq rewrite bypasses
    // without spawning another thread.
    let (content, lease) = make_work(&timeout_pool, b"{}");
    let busy = run_work_off_runtime(
        content,
        rules(&[r"http-response-jq ^http:// '.'"]),
        64,
        lease,
        Duration::from_millis(20),
        jq.clone(),
        &test_tasks,
    )
    .await;
    assert!(
        busy.is_none(),
        "second jq rewrite must bypass when jq_slots are saturated"
    );

    drop(release);
    tokio::time::timeout(Duration::from_secs(10), async {
        while timeout_pool.available_permits() < 1024 || jq.slots.used() > 0 || jq.memory.used() > 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both body and jq_slots permits released once jq thread actually finished");

    // 4. The production jq dispatcher evaluates the full accepted depth (127).
    let ok_arr = format!(
        "{}1{}",
        "[".repeat(crate::jq::MAX_PARSE_DEPTH - 1),
        "]".repeat(crate::jq::MAX_PARSE_DEPTH - 1)
    );
    let ok_obj = format!(
        "{}1{}",
        r#"{"a":"#.repeat(crate::jq::MAX_PARSE_DEPTH - 1),
        "}".repeat(crate::jq::MAX_PARSE_DEPTH - 1)
    );
    let deep_pool = crate::body_pool::BodyPool::new(64 * 1024);
    for deep in [ok_arr, ok_obj] {
        let expected = Bytes::from(deep);
        let permit = deep_pool.try_acquire(expected.len()).unwrap();
        let done = run_work_off_runtime(
            Content::Plain(expected.clone()),
            rules(&[r"http-response-jq ^http:// '.'"]),
            16 * 1024,
            BodyLease::from_permit(permit),
            Duration::from_secs(5),
            jq.clone(),
            &test_tasks,
        )
        .await
        .expect("full accepted depth must succeed through production jq dispatcher");
        assert!(matches!(done.0, RewriteOutcome::Rewritten(ref bytes) if bytes == &expected));
    }
}

#[tokio::test]
async fn a_body_too_large_once_inflated_declares_no_trailer_that_never_came() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &[b'a'; 4096]).unwrap();
    let wire = gz.finish().unwrap();
    let length = wire.len() as u64;
    let lease = crate::body_pool::BodyLease::empty(crate::body_pool::BodyPool::new(8192));
    let mut body = ExchangeBody::open(crate::body::full(wire), Some(length), lease);
    body.read_whole(Coding::Gzip, 128).await.unwrap();
    assert!(matches!(body.state, BodyState::Open(_)));
    let mut headers = HeaderMap::new();
    headers.insert(http::header::TRAILER, HeaderValue::from_static("x-sum"));
    crate::rewrite::finalize_outbound_headers(&mut headers, &body);
    assert!(!headers.contains_key(http::header::TRAILER));
    assert_eq!(headers[http::header::CONTENT_LENGTH], length.to_string());
}

#[test]
fn a_failed_rewrite_declares_no_trailer_that_never_came() {
    let pool = crate::body_pool::BodyPool::new(64);
    let mut body = ExchangeBody::open(empty(), None, BodyLease::empty(pool.clone()));
    body.state = BodyState::Sealed(crate::body::ResumedBody::from_buffered(
        Bytes::from_static(b"as it came"),
        BodyLease::empty(pool),
        None,
        Some(10),
    ));
    let mut headers = HeaderMap::new();
    headers.insert(http::header::TRAILER, "x-sum".parse().unwrap());
    headers.insert(http::header::CONTENT_LENGTH, "10".parse().unwrap());
    crate::rewrite::finalize_outbound_headers(&mut headers, &body);
    assert!(!headers.contains_key(http::header::TRAILER));
    assert_eq!(headers[http::header::CONTENT_LENGTH], "10");
}

#[tokio::test]
async fn an_overflow_frame_keeps_its_charge_after_eof() {
    use http_body_util::BodyExt;
    use hyper::body::Body as _;

    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let jq = crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY);

    let pool = crate::body_pool::BodyPool::new(64);
    let raw_bytes = Bytes::from_static(b"aaaaaaaaaaaaaaaa");
    let permit = pool.try_acquire(raw_bytes.len()).unwrap();
    let mut body = ExchangeBody::open(
        full(raw_bytes.clone()),
        Some(raw_bytes.len() as u64),
        BodyLease::from_permit(permit),
    );
    let rewritten = rewrite_body(
        &mut HeaderMap::new(),
        &mut body,
        RewriteInput {
            limit: 64,
            rules: rules(&[r"http-response ^http:// a bbbbbbbbbbbb"]),
            coding: crate::body::Coding::Identity,
            jq,
        },
        &tasks,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!rewritten);
    assert!(matches!(body.state, BodyState::Sealed(_)));
    assert_eq!(
        pool.used(),
        raw_bytes.len(),
        "overflow must retain raw-frame permit until exchange finishes sending"
    );
    let mut sent = body.into_body(&HeaderMap::new());
    assert_eq!(sent.size_hint().exact(), Some(raw_bytes.len() as u64));
    let frame = sent.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(frame, raw_bytes);
    assert_eq!(sent.size_hint().exact(), Some(0));
    assert!(sent.is_end_stream());
    assert_eq!(pool.used(), raw_bytes.len(), "held with the last frame out");
    assert!(sent.frame().await.is_none());
    assert_eq!(pool.used(), raw_bytes.len());
    drop(frame);
    assert_eq!(pool.used(), 0);
}

#[test]
fn a_timeout_frame_keeps_its_charge_after_the_worker_and_body_end() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(timeout_frame_keeps_its_charge());
}

async fn timeout_frame_keeps_its_charge() {
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let blocker = tokio::task::spawn_blocking(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });
    entered.await.unwrap();
    let tracker = tokio_util::task::TaskTracker::new();
    let tasks =
        concord_common::Tasks::current(tracker.clone(), tokio_util::sync::CancellationToken::new());
    let jq = crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY);
    let tpool = crate::body_pool::BodyPool::new(1024);
    let tpermit = tpool.try_acquire(128).unwrap();
    let mut tbody = ExchangeBody::open(
        full(Bytes::from_static(b"{}")),
        Some(2),
        BodyLease::from_permit(tpermit),
    );
    let rewritten = tokio::time::timeout(
        Duration::from_secs(10),
        rewrite_body(
            &mut HeaderMap::new(),
            &mut tbody,
            RewriteInput {
                limit: 1024,
                rules: rules(&[r"http-response ^http:// no-match replacement"]),
                coding: crate::body::Coding::Identity,
                jq,
            },
            &tasks,
            Duration::from_millis(5),
        ),
    )
    .await
    .expect("the caller stops waiting at its budget")
    .unwrap();
    assert!(!rewritten);
    assert!(matches!(tbody.state, BodyState::Sealed(_)));
    assert_eq!(tracker.len(), 1, "the timed-out rewrite has yet to run");
    drop(release);
    tokio::time::timeout(Duration::from_secs(10), async {
        blocker.await.unwrap();
        // Runs on the sole worker only after the rewrite before it has dropped its output.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
    })
    .await
    .expect("timed-out rewrite exited");
    assert!(tracker.is_empty());
    assert_eq!(
        tpool.used(),
        128,
        "raw-frame permit must stay accounted after worker exit while the body is held"
    );
    let mut sent = tbody.into_body(&HeaderMap::new());
    let frame = sent.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(&frame[..], b"{}");
    assert_eq!(tpool.used(), 128, "held with the last frame out");
    drop(sent);
    assert_eq!(tpool.used(), 128);
    drop(frame);
    assert_eq!(tpool.used(), 0);
}

#[tokio::test]
async fn an_unchanged_body_returns_its_charge_when_discarded() {
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let jq = crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY);
    let upool = crate::body_pool::BodyPool::new(256);
    let ubytes = Bytes::from_static(b"unchanged-body");
    let upermit = upool.try_acquire(ubytes.len()).unwrap();
    let mut ubody = ExchangeBody::open(
        full(ubytes.clone()),
        Some(ubytes.len() as u64),
        BodyLease::from_permit(upermit),
    );
    let rewritten = rewrite_body(
        &mut HeaderMap::new(),
        &mut ubody,
        RewriteInput {
            limit: 256,
            rules: rules(&[r"http-response ^http:// no-match replacement"]),
            coding: crate::body::Coding::Identity,
            jq,
        },
        &tasks,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!rewritten);
    match &ubody.state {
        BodyState::Whole {
            content: Content::Plain(data),
            ..
        } => assert_eq!(data, &ubytes),
        _ => panic!("expected a whole plain body on Unchanged"),
    }
    assert_eq!(upool.used(), ubytes.len());
    drop(ubody);
    assert_eq!(upool.used(), 0);
}

#[test]
fn run_work_off_runtime_non_jq_registers_blocking_work_in_tasks_tracker() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // Occupy the sole blocking worker so the non-jq Tasks::spawn_blocking rewrite stays
        // deterministically queued in the tracker across timeout with zero timing race.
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
        let pool = crate::body_pool::BodyPool::new(1024);
        let payload = Bytes::from_static(b"hello world");
        let permit = pool.try_acquire(payload.len()).unwrap();
        let mut body =
            ExchangeBody::open(full(payload.clone()), None, BodyLease::from_permit(permit));
        rewrite_body(
            &mut HeaderMap::new(),
            &mut body,
            RewriteInput {
                limit: 1024,
                rules: rules(&[r"http-response ^http:// hello hi"]),
                coding: crate::body::Coding::Identity,
                jq: crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY),
            },
            &tasks,
            Duration::from_millis(5),
        )
        .await
        .unwrap();
        assert!(matches!(body.state, BodyState::Sealed(_)));
        let mut sent = body.into_body(&HeaderMap::new());
        let frame = sent.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(frame, payload);
        drop((sent, frame));
        assert_eq!(pool.used(), payload.len());
        assert_eq!(
            tracker.len(),
            1,
            "non-jq spawn_blocking work must stay tracked by Tasks::tracker"
        );

        drop(release_tx);
        blocker.await.unwrap();
        tracker.close();
        tokio::time::timeout(Duration::from_secs(5), tracker.wait())
            .await
            .expect("tracked blocking rewrite drained cleanly");
        assert_eq!(tracker.len(), 0);
        // The tracker token is released before tokio drops the abandoned output, which holds
        // the lease; the sole worker takes the next job only after that drop.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        assert_eq!(pool.used(), 0);
    });
}

#[tokio::test]
async fn body_lease_accounting_and_multiframe_rewritten_without_precopy() {
    use futures_util::stream;
    use http_body_util::BodyExt;
    use hyper::body::Frame;

    // 1. BodyLease -> BodyLease accounted() always equals live BodyPool::used().
    let pool = crate::body_pool::BodyPool::new(256);
    let mut lease = BodyLease::empty(pool.clone());
    assert_eq!(lease.accounted(), 0);
    assert_eq!(pool.used(), 0);
    assert!(lease.ensure(24));
    assert_eq!(lease.accounted(), 24);
    assert_eq!(pool.used(), 24);
    let shared_raw = lease.clone();
    let mut work_lease = lease;
    assert_eq!(shared_raw.accounted(), 24);
    assert!(work_lease.ensure(60));
    assert_eq!(work_lease.accounted(), 60);
    assert_eq!(pool.used(), 60);
    // Dropping BodyLease releases rewrite-phase extra (36 B) while shared_raw retains 24 B.
    drop(work_lease);
    assert_eq!(pool.used(), 24);
    drop(shared_raw);
    assert_eq!(pool.used(), 0);

    // 2. Real multi-frame Rewritten through the single production rewrite_body entry point.
    let frames = vec![
        Ok::<Frame<Bytes>, io::Error>(Frame::data(Bytes::from_static(b"alpha "))),
        Ok(Frame::data(Bytes::from_static(b"beta "))),
        Ok(Frame::data(Bytes::from_static(b"gamma"))),
    ];
    let body: Body = http_body_util::StreamBody::new(stream::iter(frames)).boxed_unsync();
    let initial = pool.try_acquire(16).unwrap();
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let mut exchange = ExchangeBody::open(body, Some(16), BodyLease::from_permit(initial));
    let rewritten = rewrite_body(
        &mut HeaderMap::new(),
        &mut exchange,
        RewriteInput {
            limit: 128,
            rules: rules(&[r"http-response ^http:// beta BETA"]),
            coding: crate::body::Coding::Identity,
            jq: crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY),
        },
        &tasks,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(rewritten);
    let BodyState::Whole {
        content: Content::Plain(data),
        ..
    } = &exchange.state
    else {
        panic!("expected a whole plain body");
    };
    let ptr = data.as_ptr();
    assert_eq!(&data[..], b"alpha BETA gamma");
    assert_eq!(pool.used(), 32, "the joined input and the output");
    let collected = exchange
        .into_body(&HeaderMap::new())
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert_eq!(&collected[..], b"alpha BETA gamma");
    assert_eq!(
        collected.as_ptr(),
        ptr,
        "Rewritten output and what a script borrows must share the same Bytes allocation"
    );
    assert_eq!(pool.used(), 32);
    drop(collected);
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn an_unmatched_multiframe_body_gives_the_script_the_bytes_the_wire_carries() {
    use futures_util::stream;
    use hyper::body::Frame;

    let frames = [&b"alpha "[..], b"gamma"]
        .map(|part| Ok::<Frame<Bytes>, io::Error>(Frame::data(Bytes::from_static(part))));
    let mut trailers = HeaderMap::new();
    trailers.insert("x-end", HeaderValue::from_static("1"));
    let frames = frames
        .into_iter()
        .chain([Ok(Frame::trailers(trailers.clone()))]);
    let body: Body = http_body_util::StreamBody::new(stream::iter(frames)).boxed_unsync();
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let pool = crate::body_pool::BodyPool::new(1024);
    let mut exchange = ExchangeBody::open(body, None, BodyLease::empty(pool.clone()));
    rewrite_body(
        &mut HeaderMap::new(),
        &mut exchange,
        RewriteInput {
            limit: 128,
            rules: rules(&[r"http-response ^http:// beta BETA"]),
            coding: crate::body::Coding::Identity,
            jq: crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY),
        },
        &tasks,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let BodyState::Whole {
        content: Content::Plain(data),
        trailers: ended,
        ..
    } = &exchange.state
    else {
        panic!("expected a whole plain body");
    };
    assert_eq!(ended.as_ref(), Some(&trailers));
    let ptr = data.as_ptr();
    let sent = exchange
        .into_body(&HeaderMap::new())
        .collect()
        .await
        .unwrap();
    assert_eq!(sent.trailers(), Some(&trailers));
    let sent = sent.to_bytes();
    assert_eq!(&sent[..], b"alpha gamma");
    assert_eq!(sent.as_ptr(), ptr);
    assert!(pool.used() >= sent.len());
    drop(sent);
    assert_eq!(pool.used(), 0);
}

#[test]
#[should_panic(expected = "BodyPermit belongs to a different BodyPool")]
fn body_lease_rejects_cross_pool_permit() {
    let pool_a = crate::body_pool::BodyPool::new(64);
    let pool_b = crate::body_pool::BodyPool::new(64);
    let mut lease = BodyLease::from_permit(pool_a.try_acquire(16).unwrap());
    lease.add_permit(pool_b.try_acquire(16).unwrap());
}

async fn first_field(
    jq: &crate::limits::JqGate,
    budget: Duration,
) -> Option<(RewriteOutcome, BodyLease)> {
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    run_work_off_runtime(
        Content::Plain(Bytes::from_static(br#"{"a":1}"#)),
        rules(&[r"http-response-jq ^http:// '.a'"]),
        64,
        BodyLease::for_test(64),
        budget,
        jq.clone(),
        &tasks,
    )
    .await
}

#[tokio::test]
async fn a_jq_rewrite_waits_for_room_for_its_parse_tree() {
    let jq = crate::limits::JqGate::new(2, 1 << 20);
    let all = jq.memory.try_acquire(1 << 20).unwrap();
    assert!(
        first_field(&jq, Duration::from_millis(20)).await.is_none(),
        "with no room the body goes on as it came"
    );
    assert_eq!(jq.slots.used(), 0, "giving up frees the slot");

    let waiting = first_field(&jq, Duration::from_secs(10));
    tokio::pin!(waiting);
    let early = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
    assert!(early.is_err(), "it must not start while there is no room");
    drop(all);
    assert!(matches!(
        waiting.await,
        Some((RewriteOutcome::Rewritten(_), _))
    ));

    let smaller_than_the_tree = crate::limits::JqGate::new(2, 16);
    assert!(
        matches!(
            first_field(&smaller_than_the_tree, Duration::from_secs(10)).await,
            Some((RewriteOutcome::Rewritten(_), _))
        ),
        "a tree larger than the whole quota runs alone"
    );
}

#[test]
fn a_rewrite_whose_caller_goes_away_keeps_its_charge_until_the_work_ends() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered.await.unwrap();

        let tracker = tokio_util::task::TaskTracker::new();
        let tasks = concord_common::Tasks::current(
            tracker.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        let pool = crate::body_pool::BodyPool::new(1024);
        let mut body = ExchangeBody::open(
            full(Bytes::from_static(b"{}")),
            Some(2),
            BodyLease::from_permit(pool.try_acquire(128).unwrap()),
        );
        let mut headers = HeaderMap::new();
        let mut caller = Box::pin(rewrite_body(
            &mut headers,
            &mut body,
            RewriteInput {
                limit: 1024,
                rules: rules(&[r"http-response ^http:// no-match replacement"]),
                coding: crate::body::Coding::Identity,
                jq: crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY),
            },
            &tasks,
            Duration::from_secs(600),
        ));
        assert!(futures_util::poll!(caller.as_mut()).is_pending());
        assert_eq!(tracker.len(), 1, "the rewrite is queued behind the worker");
        drop(caller);
        drop(body);
        assert_eq!(pool.used(), 128, "the queued rewrite holds its input");

        drop(release);
        blocker.await.unwrap();
        // The sole worker takes this only after it has dropped the abandoned output.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        assert_eq!(pool.used(), 0);
    });
}

#[tokio::test]
async fn an_overflow_of_a_joined_body_sends_the_allocation_it_was_read_into() {
    use futures_util::stream;
    use hyper::body::Frame;

    let frames = [&b"aaaa"[..], b"aaaa"]
        .map(|part| Ok::<Frame<Bytes>, io::Error>(Frame::data(Bytes::from_static(part))));
    let source: Body = http_body_util::StreamBody::new(stream::iter(frames)).boxed_unsync();
    let pool = crate::body_pool::BodyPool::new(256);
    let mut body = ExchangeBody::open(source, Some(8), BodyLease::empty(pool));
    body.read_whole(crate::body::Coding::Identity, 16)
        .await
        .unwrap();
    let BodyState::Whole {
        content: Content::Plain(data),
        ..
    } = &body.state
    else {
        panic!("expected a whole plain body");
    };
    let read_into = data.as_ptr();

    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let rewritten = rewrite_body(
        &mut HeaderMap::new(),
        &mut body,
        RewriteInput {
            limit: 16,
            rules: rules(&[r"http-response ^http:// a bbbbbbbb"]),
            coding: crate::body::Coding::Identity,
            jq: crate::limits::JqGate::new(1, crate::limits::JQ_MEMORY),
        },
        &tasks,
        Duration::from_secs(600),
    )
    .await
    .unwrap();
    assert!(!rewritten);
    assert!(matches!(body.state, BodyState::Sealed(_)));
    let mut sent = body.into_body(&HeaderMap::new());
    let frame = sent.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(&frame[..], b"aaaaaaaa");
    assert_eq!(frame.as_ptr(), read_into);
}
