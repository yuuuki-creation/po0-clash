#![allow(
    unsafe_code,
    reason = "count the heap still live while xhttp uploads wait for their bodies"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use concord_common::Tasks;
use concord_common::xhttp::{NonZeroRange, Range, XhttpServerOptions};
use concord_transport::XhttpServer;
use concord_transport::server::{HttpCarriers, OnStream, accept};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::{sleep, timeout};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: allocation and deallocation are delegated to System with unchanged arguments.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller satisfies GlobalAlloc's contract for this layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the block was allocated through System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const UPLOADS: usize = 8;
/// What a waiting upload may keep: over what it needs (an HTTP/1.1 one is mostly its connection's
/// task), under that plus any one of the oversized parts below.
const H1_BOUND: usize = UPLOADS * (200 << 10);
const H2_BOUND: usize = UPLOADS * (64 << 10);
const REFERER: &str = "https://x/xh/?x_padding=XXXXXXXXXXXX";

fn options() -> XhttpServerOptions {
    XhttpServerOptions {
        path: "/xh".into(),
        x_padding_bytes: Range::new(10, 20),
        ..XhttpServerOptions::default()
    }
}

fn carriers(options: XhttpServerOptions) -> HttpCarriers {
    HttpCarriers {
        ws_path: None,
        grpc_service_name: None,
        xhttp: Some(XhttpServer::new(options)),
    }
}

fn assert_released(before: usize, bound: usize, version: &str) {
    let held = LIVE.load(Ordering::Relaxed).saturating_sub(before);
    assert!(
        held < bound,
        "{version}: {held} bytes live for {UPLOADS} waiting uploads"
    );
}

/// Method, path, query and headers are each large. Even uploads are `packet-up`, odd ones
/// `stream-up`.
fn h1_request(upload: usize) -> String {
    let part = |byte: &str| byte.repeat(200 << 10);
    let (seq, framing) = if upload.is_multiple_of(2) {
        ("0", "Content-Length: 8")
    } else {
        ("", "Transfer-Encoding: chunked")
    };
    format!(
        "{} /xh/h1-{upload}/{seq}/{}?q={} HTTP/1.1\r\nHost: x\r\nReferer: {REFERER}\r\nX-Fill: {}\r\n{framing}\r\n\r\n",
        part("P"),
        part("p"),
        part("q"),
        part("h"),
    )
}

/// What a pipe to or from the server holds.
const PIPE: usize = 4096;

/// The stream the upload came on, its request read to the end. `unread` bytes already fill the
/// way back, ahead of anything the server answers.
async fn start_h1_upload(
    request: String,
    unread: usize,
    carriers: &HttpCarriers,
    tasks: &Tasks,
    on_stream: &OnStream,
) -> DuplexStream {
    let (mut client, mut served) = duplex(PIPE);
    served.write_all(&vec![0; unread]).await.unwrap();
    let writing = tokio::spawn(async move {
        client.write_all(request.as_bytes()).await.unwrap();
        client
    });
    accept(Box::new(served), carriers, tasks, on_stream.clone())
        .await
        .unwrap();
    writing.await.unwrap()
}

async fn h1_uploads(tasks: &Tasks, on_stream: &OnStream) {
    let carriers = carriers(options());
    let mut clients = Vec::with_capacity(UPLOADS + 1);
    let start = |upload| start_h1_upload(h1_request(upload), 0, &carriers, tasks, on_stream);

    // What the first upload allocates once for the process is not any upload's.
    clients.push(start(UPLOADS).await);
    sleep(Duration::from_secs(1)).await;
    let before = LIVE.load(Ordering::Relaxed);
    for upload in 0..UPLOADS {
        clients.push(start(upload).await);
    }
    sleep(Duration::from_secs(1)).await;
    assert_released(before, H1_BOUND, "HTTP/1.1");

    for (upload, client) in clients.iter_mut().skip(1).enumerate() {
        let mut answer = [0u8; 12];
        let read = timeout(Duration::from_millis(1), client.read_exact(&mut answer)).await;
        if upload.is_multiple_of(2) {
            assert!(read.is_err(), "upload {upload} is not waiting for its body");
        } else {
            read.unwrap().unwrap();
            assert_eq!(&answer, b"HTTP/1.1 200");
        }
    }
}

/// A refused upload's reply is padded to this, and held back while the 500 is written.
const REPLY_PADDING: usize = 200 << 10;

async fn h1_refused_uploads(tasks: &Tasks, on_stream: &OnStream) {
    // A post past the whole pre-auth budget.
    const LENGTH: usize = 40 << 20;
    let carriers = carriers(XhttpServerOptions {
        x_padding_bytes: Range::fixed(REPLY_PADDING),
        sc_max_each_post_bytes: NonZeroRange::new(Range::fixed(LENGTH)).unwrap(),
        ..options()
    });
    let request = |upload| {
        format!(
            "POST /xh/refused-{upload}/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding={}\r\nContent-Length: {LENGTH}\r\n\r\n",
            "X".repeat(REPLY_PADDING),
        )
    };
    // Eight bytes are left for the 500.
    const UNREAD: usize = PIPE - 8;
    let start = |upload| start_h1_upload(request(upload), UNREAD, &carriers, tasks, on_stream);
    let mut clients = Vec::with_capacity(UPLOADS + 1);
    clients.push(start(UPLOADS).await);
    sleep(Duration::from_secs(1)).await;
    let before = LIVE.load(Ordering::Relaxed);
    for upload in 0..UPLOADS {
        clients.push(start(upload).await);
    }
    sleep(Duration::from_secs(1)).await;
    assert_released(before, H1_BOUND, "refused HTTP/1.1");

    for client in &mut clients {
        let mut answer = vec![0u8; UNREAD + 12];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer[UNREAD..], b"HTTP/1.1 500");
    }
}

/// `:path` cannot pass 64 KiB, so the method and a header carry the rest.
fn h2_request(upload: usize) -> http::Request<()> {
    let method = http::Method::from_bytes("P".repeat(150 << 10).as_bytes()).unwrap();
    http::Request::builder()
        .method(method)
        .uri(format!(
            "https://x/xh/h2-{upload}/0/{}",
            "p".repeat(60 << 10)
        ))
        .header("referer", REFERER)
        .header("x-fill", "h".repeat(300 << 10))
        .header("content-length", "8")
        .body(())
        .unwrap()
}

async fn h2_uploads(tasks: &Tasks, on_stream: &OnStream) {
    let carriers = carriers(options());
    let (client, served) = duplex(1 << 16);
    let (requests, connection) = h2::client::handshake(client).await.unwrap();
    let driver = tokio::spawn(connection);
    accept(Box::new(served), &carriers, tasks, on_stream.clone())
        .await
        .unwrap();
    let mut requests = requests.ready().await.unwrap();
    let mut waiting = Vec::with_capacity(UPLOADS + 1);

    // The first upload brings the connection's own buffers to their size.
    waiting.push(requests.send_request(h2_request(UPLOADS), false).unwrap());
    sleep(Duration::from_secs(1)).await;
    let before = LIVE.load(Ordering::Relaxed);
    for upload in 0..UPLOADS {
        requests = requests.ready().await.unwrap();
        waiting.push(requests.send_request(h2_request(upload), false).unwrap());
        sleep(Duration::from_millis(100)).await;
    }
    sleep(Duration::from_secs(1)).await;
    assert_released(before, H2_BOUND, "HTTP/2");

    for (response, _body) in &mut waiting {
        assert!(
            timeout(Duration::from_millis(1), response).await.is_err(),
            "an upload is not waiting for its body"
        );
    }
    driver.abort();
}

// One test, since the count is the whole process's.
#[tokio::test(start_paused = true)]
async fn a_waiting_upload_holds_nothing_it_is_not_charged_for() {
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    h1_uploads(&tasks, &on_stream).await;
    h1_refused_uploads(&tasks, &on_stream).await;
    h2_uploads(&tasks, &on_stream).await;
}
