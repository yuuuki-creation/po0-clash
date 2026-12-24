//! The sing-mux server against the client, and against raw frames where the server's side
//! of a protocol differs from the client's.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use concord_common::sync::lock;
use concord_common::{Address, BoxStream, Tasks};
use concord_transport::{
    MuxDialFn, MuxProtocol, MuxStreamKind, MuxStreamRequest, OnMuxStream, SingMuxClient,
    SingMuxOptions, serve_mux_session,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex, split};

const PROTOCOLS: [MuxProtocol; 3] = [MuxProtocol::Smux, MuxProtocol::Yamux, MuxProtocol::H2Mux];

/// Each stream's flags and destination, as the server's stream handler read them.
type Requests = Arc<Mutex<Vec<(u16, Address)>>>;

/// Echoes every stream after its request.
fn echo(requests: &Requests) -> OnMuxStream {
    let requests = requests.clone();
    Arc::new(move |request: MuxStreamRequest, stream: BoxStream| {
        let requests = requests.clone();
        Box::pin(async move {
            let flags = match request.kind {
                MuxStreamKind::Tcp => 0,
                MuxStreamKind::Udp => 1,
                MuxStreamKind::UdpAddr => 3,
            };
            lock(&requests).push((flags, request.destination));
            let (mut read, mut write) = split(stream);
            let _ = tokio::io::copy(&mut read, &mut write).await;
            let _ = write.shutdown().await;
        })
    })
}

struct Harness {
    client: Arc<SingMuxClient>,
    requests: Requests,
    sessions: Arc<AtomicUsize>,
}

fn harness(opts: SingMuxOptions, server_padding: bool) -> Harness {
    let requests = Requests::default();
    let sessions = Arc::new(AtomicUsize::new(0));
    let tasks = Tasks::current(Default::default(), Default::default());
    let dial: MuxDialFn = {
        let (requests, sessions) = (requests.clone(), sessions.clone());
        Arc::new(move |_| {
            let (near, far) = duplex(1 << 20);
            let on_stream = echo(&requests);
            let (sessions, tasks) = (sessions.clone(), tasks.clone());
            tokio::spawn(async move {
                let served = serve_mux_session(Box::new(far), server_padding, &tasks, on_stream);
                if served.await.is_ok() {
                    sessions.fetch_add(1, Ordering::SeqCst);
                }
            });
            Box::pin(async move { Ok(Box::new(near) as BoxStream) })
        })
    };
    Harness {
        client: SingMuxClient::with_windows(
            opts,
            dial,
            Tasks::current(Default::default(), Default::default()),
            None,
        ),
        requests,
        sessions,
    }
}

fn options(protocol: MuxProtocol, padding: bool) -> SingMuxOptions {
    SingMuxOptions {
        protocol,
        padding,
        max_connections: 1,
        ..SingMuxOptions::default()
    }
}

fn target() -> Address {
    Address::new("example.com", 443)
}

#[tokio::test]
async fn every_protocol_echoes_with_and_without_padding() {
    for protocol in PROTOCOLS {
        for padding in [false, true] {
            let h = harness(options(protocol, padding), false);
            let mut io = h
                .client
                .connect_tcp(&target(), &Default::default())
                .await
                .unwrap();
            io.write_all(b"hello").await.unwrap();
            let mut got = [0u8; 5];
            io.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"hello", "{protocol:?} padding={padding}");
            assert_eq!(lock(&h.requests).clone(), [(0, target())]);
        }
    }
}

#[tokio::test]
async fn a_server_that_pads_refuses_a_client_that_does_not() {
    for protocol in PROTOCOLS {
        let h = harness(options(protocol, false), true);
        let refused = async {
            let mut io = h.client.connect_tcp(&target(), &Default::default()).await?;
            io.write_all(b"hello").await?;
            io.read_u8().await
        };
        assert!(refused.await.is_err(), "{protocol:?}");
        assert!(lock(&h.requests).is_empty());
        let h = harness(options(protocol, true), true);
        let mut io = h
            .client
            .connect_tcp(&target(), &Default::default())
            .await
            .unwrap();
        io.write_all(b"x").await.unwrap();
        assert_eq!(io.read_u8().await.unwrap(), b'x', "{protocol:?}");
    }
}

#[tokio::test]
async fn streams_of_one_session_carry_their_own_bytes_both_ways() {
    for protocol in PROTOCOLS {
        let h = harness(options(protocol, false), false);
        let mut ios = Vec::new();
        for _ in 0..5 {
            ios.push(
                h.client
                    .connect_tcp(&target(), &Default::default())
                    .await
                    .unwrap(),
            );
        }
        for (i, io) in ios.iter_mut().enumerate() {
            io.write_all(&[i as u8]).await.unwrap();
        }
        for (i, io) in ios.iter_mut().enumerate() {
            assert_eq!(io.read_u8().await.unwrap(), i as u8, "{protocol:?}");
        }
        assert_eq!(lock(&h.requests).len(), 5);
    }
}

#[tokio::test]
async fn large_transfers_cross_the_flow_control_windows() {
    for protocol in PROTOCOLS {
        let h = harness(options(protocol, false), false);
        let io = h
            .client
            .connect_tcp(&target(), &Default::default())
            .await
            .unwrap();
        let data: Vec<u8> = (0..900_000u32).map(|i| (i % 253) as u8).collect();
        let (mut read, mut write) = split(io);
        let send = {
            let data = data.clone();
            async move {
                for chunk in data.chunks(9000) {
                    write.write_all(chunk).await.unwrap();
                }
                write
            }
        };
        let mut echoed = vec![0u8; data.len()];
        let (_, got) = tokio::join!(send, read.read_exact(&mut echoed));
        got.unwrap();
        assert!(echoed == data, "{protocol:?}");
    }
}

#[tokio::test]
async fn a_half_closed_stream_still_gets_its_echo_where_the_protocol_has_half_close() {
    for protocol in [MuxProtocol::Yamux, MuxProtocol::H2Mux] {
        let h = harness(options(protocol, false), false);
        let mut io = h
            .client
            .connect_tcp(&target(), &Default::default())
            .await
            .unwrap();
        io.write_all(b"abc").await.unwrap();
        io.shutdown().await.unwrap();
        let mut got = Vec::new();
        io.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"abc", "{protocol:?}");
    }
}

#[tokio::test]
async fn udp_streams_carry_their_flags() {
    for protocol in PROTOCOLS {
        let h = harness(options(protocol, false), false);
        let dns = Address::new("8.8.8.8", 53);
        let mut udp = h
            .client
            .connect_udp(&dns, &Default::default())
            .await
            .unwrap();
        udp.write_all(&[0, 1, b'q']).await.unwrap();
        let mut echoed = [0u8; 3];
        udp.read_exact(&mut echoed).await.unwrap();
        let mut packets = h
            .client
            .listen_packet(Some(&dns), &Default::default())
            .await
            .unwrap();
        packets.write_all(b"p").await.unwrap();
        assert_eq!(packets.read_u8().await.unwrap(), b'p');
        assert_eq!(
            lock(&h.requests).clone(),
            [(1, dns.clone()), (3, dns)],
            "{protocol:?}"
        );
    }
}

#[tokio::test]
async fn a_session_ends_when_its_client_closes() {
    for protocol in PROTOCOLS {
        let h = harness(options(protocol, false), false);
        let mut io = h
            .client
            .connect_tcp(&target(), &Default::default())
            .await
            .unwrap();
        io.write_all(b"x").await.unwrap();
        io.read_u8().await.unwrap();
        h.client.reset();
        drop(io);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while h.sessions.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

fn yamux_header(kind: u8, flags: u16, sid: u32, length: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[1] = kind;
    out[2..4].copy_from_slice(&flags.to_be_bytes());
    out[4..8].copy_from_slice(&sid.to_be_bytes());
    out[8..12].copy_from_slice(&length.to_be_bytes());
    out
}

/// metacubex/yamux's `AcceptStream` (`session.go:263-277`) answers a SYN with a window update
/// that carries ACK.
#[tokio::test]
async fn a_yamux_server_acknowledges_the_stream_a_client_opens() {
    let (mut near, far) = duplex(1 << 16);
    let requests = Requests::default();
    let on_stream = echo(&requests);
    tokio::spawn(async move {
        let _ = serve_mux_session(
            Box::new(far),
            false,
            &Tasks::current(Default::default(), Default::default()),
            on_stream,
        )
        .await;
    });
    near.write_all(&[0, 1]).await.unwrap();
    near.write_all(&yamux_header(1, 1, 1, 0)).await.unwrap();
    let mut reply = [0u8; 12];
    near.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, yamux_header(1, 2, 1, 0));
}

/// sing-mux's h2mux server ends a connection that has had no stream for its 30 s
/// `IdleTimeout` (`h2mux.go:35-65`).
#[tokio::test(start_paused = true)]
async fn an_idle_h2mux_session_ends() {
    let (mut near, far) = duplex(1 << 16);
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served = tokio::spawn(async move {
        serve_mux_session(
            Box::new(far),
            false,
            &Tasks::current(Default::default(), Default::default()),
            on_stream,
        )
        .await
    });
    near.write_all(&[0, 2]).await.unwrap();
    let (_send, connection) = h2::client::handshake(near).await.unwrap();
    tokio::spawn(connection);
    let started = tokio::time::Instant::now();
    tokio::time::timeout(std::time::Duration::from_secs(60), served)
        .await
        .expect("the idle session stayed open")
        .unwrap()
        .unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_secs(30));
}

const SMUX_CMD_SYN: u8 = 0;
const SMUX_CMD_FIN: u8 = 1;
const SMUX_CMD_PSH: u8 = 2;
const SMUX_BACKLOG: usize = 1024;
const SMUX_MAX_CONTROL: usize = 3072;

fn smux_frame(cmd: u8, sid: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.push(1);
    out.push(cmd);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(&sid.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn tcp_request_bytes(host: &str, port: u16) -> Vec<u8> {
    let mut out = vec![0, 0, 3, u8::try_from(host.len()).unwrap()];
    out.extend_from_slice(host.as_bytes());
    out.extend_from_slice(&port.to_be_bytes());
    out
}

async fn read_smux_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> (u8, u32, Vec<u8>) {
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr[0], 1);
    let cmd = hdr[1];
    let len = usize::from(u16::from_le_bytes([hdr[2], hdr[3]]));
    let sid = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let mut body = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut body).await.unwrap();
    }
    (cmd, sid, body)
}

struct WriteGate {
    budget: AtomicUsize,
    waker: Mutex<Option<std::task::Waker>>,
    read_bytes: AtomicUsize,
    read_notify: tokio::sync::Notify,
    read_dropped: std::sync::atomic::AtomicBool,
    write_dropped: std::sync::atomic::AtomicBool,
}

impl WriteGate {
    fn new(initial: usize) -> Arc<Self> {
        Arc::new(Self {
            budget: AtomicUsize::new(initial),
            waker: Mutex::new(None),
            read_bytes: AtomicUsize::new(0),
            read_notify: tokio::sync::Notify::new(),
            read_dropped: std::sync::atomic::AtomicBool::new(false),
            write_dropped: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn open(&self) {
        self.budget.store(usize::MAX, Ordering::Release);
        if let Some(waker) = lock(&self.waker).take() {
            waker.wake();
        }
    }

    async fn wait_read_bytes(&self, target: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let notified = self.read_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.read_bytes.load(Ordering::Acquire) >= target {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("timed out waiting for server read_loop to consume bytes");
    }
}

struct TrackedRead {
    inner: tokio::io::ReadHalf<tokio::io::DuplexStream>,
    gate: Arc<WriteGate>,
}

impl Drop for TrackedRead {
    fn drop(&mut self) {
        self.gate.read_dropped.store(true, Ordering::Release);
    }
}

impl tokio::io::AsyncRead for TrackedRead {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let res = std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_read(cx, buf));
        let added = buf.filled().len() - before;
        if added > 0 {
            self.gate.read_bytes.fetch_add(added, Ordering::AcqRel);
            self.gate.read_notify.notify_waiters();
        }
        std::task::Poll::Ready(res)
    }
}

struct TrackedWrite {
    inner: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    gate: Arc<WriteGate>,
}

impl Drop for TrackedWrite {
    fn drop(&mut self) {
        self.gate.write_dropped.store(true, Ordering::Release);
    }
}

impl tokio::io::AsyncWrite for TrackedWrite {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let allowed = self.gate.budget.load(Ordering::Acquire);
        if allowed == 0 {
            *lock(&self.gate.waker) = Some(cx.waker().clone());
            return std::task::Poll::Pending;
        }
        let n = buf.len().min(allowed);
        let ready =
            std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_write(cx, &buf[..n]));
        if let Ok(written) = ready
            && allowed != usize::MAX
        {
            self.gate.budget.fetch_sub(written, Ordering::AcqRel);
        }
        std::task::Poll::Ready(ready)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct GatedStream {
    read: TrackedRead,
    write: TrackedWrite,
}

impl GatedStream {
    fn new(stream: tokio::io::DuplexStream, gate: Arc<WriteGate>) -> Self {
        let (r, w) = split(stream);
        Self {
            read: TrackedRead {
                inner: r,
                gate: gate.clone(),
            },
            write: TrackedWrite { inner: w, gate },
        }
    }
}

impl tokio::io::AsyncRead for GatedStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.read).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for GatedStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.write).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.write).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.write).poll_shutdown(cx)
    }
}

impl concord_common::Stream for GatedStream {
    concord_common::stream_policy!(own: into_split;
        default: read_requirements, write_requirements, poll_read_buffer, poll_write_buffer, tcp, peer_addr, needs_handshake, direct, into_tcp);

    fn into_split(self: Box<Self>) -> (concord_common::BoxRead, concord_common::BoxWrite) {
        (Box::new(self.read), Box::new(self.write))
    }
}

async fn wait_tracker_empty(tracker: &tokio_util::task::TaskTracker) {
    tracker.close();
    tokio::time::timeout(std::time::Duration::from_secs(1), tracker.wait())
        .await
        .expect("session tasks leaked");
}

#[tokio::test(start_paused = true)]
async fn smux_unclaimed_backlog_rejects_excess_syn_while_head_completes() {
    let (mut client, server) = duplex(1 << 20);
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(server), false, &tasks, on_stream).await },
        );

    let mut wire = vec![0, 0];
    for i in 0..SMUX_BACKLOG {
        let sid = 3 + 2 * u32::try_from(i).unwrap();
        wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    let excess_sid = 3 + 2 * u32::try_from(SMUX_BACKLOG).unwrap();
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, excess_sid, &[]));
    client.write_all(&wire).await.unwrap();

    let (cmd, sid, body) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_smux_frame(&mut client),
    )
    .await
    .expect("excess SYN did not receive FIN");
    assert_eq!((cmd, sid, body), (SMUX_CMD_FIN, excess_sid, Vec::new()));

    let mut head_and_data = tcp_request_bytes("example.com", 443);
    head_and_data.extend_from_slice(b"ok");
    client
        .write_all(&smux_frame(SMUX_CMD_PSH, 3, &head_and_data))
        .await
        .unwrap();
    let (cmd, sid, body) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_smux_frame(&mut client),
    )
    .await
    .expect("claimed stream did not echo");
    assert_eq!((cmd, sid, body), (SMUX_CMD_PSH, 3, b"\0ok".to_vec()));
    assert_eq!(lock(&requests).clone(), [(0, target())]);

    drop(client);
    tokio::time::timeout(std::time::Duration::from_secs(1), served)
        .await
        .expect("serve_mux_session did not exit")
        .unwrap()
        .unwrap();
    wait_tracker_empty(&tracker).await;
}

#[tokio::test(start_paused = true)]
async fn smux_unclaimed_quota_releases_before_callback() {
    // The place frees before the callback runs, which here stays open.
    let (mut client, server) = duplex(1 << 20);
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let seen = Arc::new(Mutex::new(Vec::<Address>::new()));
    let on_stream: OnMuxStream = {
        let (entered, release, seen) = (entered.clone(), release.clone(), seen.clone());
        Arc::new(move |req: MuxStreamRequest, mut stream: BoxStream| {
            let (entered, release, seen) = (entered.clone(), release.clone(), seen.clone());
            Box::pin(async move {
                lock(&seen).push(req.destination);
                entered.notify_waiters();
                release.notified().await;
                let _ = stream.write_all(b"done").await;
            })
        })
    };
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(server), false, &tasks, on_stream).await },
        );

    let mut wire = vec![0, 0];
    for i in 0..SMUX_BACKLOG {
        let sid = 3 + 2 * u32::try_from(i).unwrap();
        wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    client.write_all(&wire).await.unwrap();

    // Claim sid=3 while callback remains blocked on `release`.
    let notified = entered.notified();
    client
        .write_all(&smux_frame(
            SMUX_CMD_PSH,
            3,
            &tcp_request_bytes("a.test", 80),
        ))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), notified)
        .await
        .expect("sid=3 did not enter callback");

    // While sid=3 callback is still open, a new SYN + complete header must be admitted & dispatched.
    let next_sid = 3 + 2 * u32::try_from(SMUX_BACKLOG).unwrap();
    let notified2 = entered.notified();
    let mut admit_next = smux_frame(SMUX_CMD_SYN, next_sid, &[]);
    admit_next.extend_from_slice(&smux_frame(
        SMUX_CMD_PSH,
        next_sid,
        &tcp_request_bytes("b.test", 80),
    ));
    client.write_all(&admit_next).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), notified2)
        .await
        .expect("replacement SYN was not admitted while first callback stayed open");
    assert_eq!(
        *lock(&seen),
        [Address::new("a.test", 80), Address::new("b.test", 80)]
    );

    release.notify_waiters();
    let mut done_replies = 0usize;
    let mut done_fins = 0usize;
    while done_replies < 2 || done_fins < 2 {
        let (cmd, _sid, body) = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            read_smux_frame(&mut client),
        )
        .await
        .expect("released callback did not send reply");
        match cmd {
            SMUX_CMD_PSH => {
                assert_eq!(body, b"\0done");
                done_replies += 1;
            }
            SMUX_CMD_FIN => done_fins += 1,
            other => panic!("unexpected frame cmd {other}"),
        }
    }
    drop(client);
    tokio::time::timeout(std::time::Duration::from_secs(1), served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    wait_tracker_empty(&tracker).await;
}

#[tokio::test(start_paused = true)]
async fn smux_unsent_refusals_are_bounded_and_one_more_ends_the_session() {
    let (mut client, server) = duplex(1 << 20);
    let gate = WriteGate::new(4);
    let gated = GatedStream::new(server, gate.clone());
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(gated), false, &tasks, on_stream).await },
        );

    // 1. Occupy FrameWriter with a half-written reply frame on sid=3 (gate allows only 4 bytes).
    let mut first = vec![0, 0];
    first.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    let mut req = tcp_request_bytes("example.com", 443);
    req.extend_from_slice(b"0123456789abcdef");
    first.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 3, &req));
    client.write_all(&first).await.unwrap();
    let mut partial = [0u8; 4];
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        client.read_exact(&mut partial),
    )
    .await
    .expect("writer did not stall mid-frame")
    .unwrap();
    assert_eq!(gate.budget.load(Ordering::Acquire), 0);

    // 2. 1024 unclaimed streams, then 3072 refused ones whose FINs are queued behind that frame;
    //    the trailing NOP shows the read loop took them all without blocking.
    let mut burst = Vec::new();
    for i in 0..SMUX_BACKLOG {
        let sid = 5 + 2 * u32::try_from(i).unwrap();
        burst.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    for i in 0..SMUX_MAX_CONTROL {
        let sid = 5 + 2 * u32::try_from(SMUX_BACKLOG + i).unwrap();
        burst.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    burst.extend_from_slice(&smux_frame(3 /* CMD_NOP */, 0, &[]));
    let expected_read = first.len() + burst.len();
    client.write_all(&burst).await.unwrap();
    gate.wait_read_bytes(expected_read).await;
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while tracker.len() < SMUX_BACKLOG + 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("expected 1024 claim tasks");
    assert!(
        !served.is_finished(),
        "the session must stay open at the bound"
    );
    assert_eq!(tracker.len(), SMUX_BACKLOG + 2);

    // 3. One more refusal ends the session while the connection still takes nothing.
    let overflow_sid = 5 + 2 * u32::try_from(SMUX_BACKLOG + SMUX_MAX_CONTROL).unwrap();
    client
        .write_all(&smux_frame(SMUX_CMD_SYN, overflow_sid, &[]))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), served)
        .await
        .expect("the session did not end")
        .unwrap()
        .unwrap();
    wait_tracker_empty(&tracker).await;
    assert!(
        gate.read_dropped.load(Ordering::Acquire) && gate.write_dropped.load(Ordering::Acquire)
    );
}

#[tokio::test(start_paused = true)]
async fn smux_a_timed_out_stream_frees_its_place_when_its_fin_is_queued() {
    let (mut client, server) = duplex(1 << 20);
    let gate = WriteGate::new(4);
    let gated = GatedStream::new(server, gate.clone());
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(gated), false, &tasks, on_stream).await },
        );

    // Occupy FrameWriter mid-frame with sid=3.
    let mut first = vec![0, 0];
    first.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    let mut req = tcp_request_bytes("example.com", 443);
    req.extend_from_slice(b"hello");
    first.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 3, &req));
    client.write_all(&first).await.unwrap();
    let mut partial = [0u8; 4];
    client.read_exact(&mut partial).await.unwrap();

    // Open 2 silent unclaimed streams (sid=5, 7) with 1 partial byte each; wait until read_loop
    // delivers both and advance 1 ms so both claim tasks arm their HANDSHAKE_TIMEOUT timers.
    let mut silent = smux_frame(SMUX_CMD_SYN, 5, &[]);
    silent.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 5, &[0]));
    silent.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 7, &[]));
    silent.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 7, &[0]));
    client.write_all(&silent).await.unwrap();
    gate.wait_read_bytes(first.len() + silent.len()).await;
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    assert_eq!(tracker.len(), 4); // session + sid=3 echo + 2 claim tasks
    // Both timers were registered near t=0: still alive at HANDSHAKE_TIMEOUT - 500ms,
    // and both fire by HANDSHAKE_TIMEOUT + 100ms (proving registration did not wait until advance).
    tokio::time::advance(
        concord_common::serve::HANDSHAKE_TIMEOUT - std::time::Duration::from_millis(500),
    )
    .await;
    assert_eq!(tracker.len(), 4);

    // Both claim tasks end, each leaving its FIN queued behind the half-written frame.
    tokio::time::advance(std::time::Duration::from_millis(600)).await;
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert_eq!(tracker.len(), 2);

    // Their places are free, so all 1024 new streams are taken.
    let mut burst = Vec::new();
    let new_sid = |i: usize| 101 + 2 * u32::try_from(i).unwrap();
    for i in 0..SMUX_BACKLOG {
        burst.extend_from_slice(&smux_frame(SMUX_CMD_SYN, new_sid(i), &[]));
    }
    // The last two of them finish their requests, which only streams that were taken can do.
    let mut request = tcp_request_bytes("example.com", 443);
    request.extend_from_slice(b"ok");
    let last_two = [new_sid(SMUX_BACKLOG - 2), new_sid(SMUX_BACKLOG - 1)];
    for sid in last_two {
        burst.extend_from_slice(&smux_frame(SMUX_CMD_PSH, sid, &request));
    }
    client.write_all(&burst).await.unwrap();
    gate.wait_read_bytes(first.len() + silent.len() + burst.len())
        .await;

    // Unblocked, the half-written frame finishes, then the two FINs and the two replies.
    gate.open();
    let mut rest_hdr = [0u8; 4];
    client.read_exact(&mut rest_hdr).await.unwrap();
    let full_hdr = [
        partial[0],
        partial[1],
        partial[2],
        partial[3],
        rest_hdr[0],
        rest_hdr[1],
        rest_hdr[2],
        rest_hdr[3],
    ];
    let len = usize::from(u16::from_le_bytes([full_hdr[2], full_hdr[3]]));
    let mut body = vec![0u8; len];
    client.read_exact(&mut body).await.unwrap();
    assert_eq!(body, b"\0hello");

    let (mut fins, mut replies) = (Vec::new(), Vec::new());
    while fins.len() < 2 || replies.len() < 2 {
        let (cmd, sid, body) = read_smux_frame(&mut client).await;
        match cmd {
            SMUX_CMD_FIN => fins.push(sid),
            _ => replies.push((sid, body)),
        }
    }
    fins.sort_unstable();
    assert_eq!(fins, [5, 7]);
    replies.sort_unstable();
    assert_eq!(replies, last_two.map(|sid| (sid, b"\0ok".to_vec())));

    drop(client);
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;
}

#[tokio::test(start_paused = true)]
async fn smux_duplicate_syn_is_ignored_at_and_below_quota() {
    // 1. Under capacity (1023 unique + duplicate sid=3 + 1024th unique sid=2049 + excess probe 2051):
    //    only 2051 receives FIN (proving duplicate sid=3 did not consume a slot), and both 3 & 2049
    //    dispatch exactly once when headers arrive.
    let (mut client, server) = duplex(1 << 20);
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(server), false, &tasks, on_stream).await },
        );

    let mut wire = vec![0, 0];
    for i in 0..(SMUX_BACKLOG - 1) {
        let sid = 3 + 2 * u32::try_from(i).unwrap();
        wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    let last_slot_sid = 3 + 2 * u32::try_from(SMUX_BACKLOG - 1).unwrap();
    let excess_sid = last_slot_sid + 2;
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, last_slot_sid, &[]));
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, excess_sid, &[]));
    client.write_all(&wire).await.unwrap();

    let (cmd, sid, body) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        read_smux_frame(&mut client),
    )
    .await
    .expect("excess probe did not receive FIN");
    assert_eq!(
        (cmd, sid, body),
        (SMUX_CMD_FIN, excess_sid, Vec::new()),
        "duplicate SYN consumed a slot or emitted spurious FIN"
    );

    let mut h3 = tcp_request_bytes("first.test", 80);
    h3.extend_from_slice(b"1");
    let mut h_last = tcp_request_bytes("last.test", 80);
    h_last.extend_from_slice(b"2");
    let mut heads = smux_frame(SMUX_CMD_PSH, 3, &h3);
    heads.extend_from_slice(&smux_frame(SMUX_CMD_PSH, last_slot_sid, &h_last));
    client.write_all(&heads).await.unwrap();

    let mut replies = [
        read_smux_frame(&mut client).await,
        read_smux_frame(&mut client).await,
    ];
    replies.sort_by_key(|f| f.1);
    assert_eq!(
        replies,
        [
            (SMUX_CMD_PSH, 3, b"\x001".to_vec()),
            (SMUX_CMD_PSH, last_slot_sid, b"\x002".to_vec()),
        ]
    );
    assert_eq!(lock(&requests).len(), 2);

    drop(client);
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;

    // 2. At capacity (1024 unique + duplicate sid=3 + excess probe 2051):
    //    first frame back is FIN(2051), no spurious FIN(3), and sid=3 dispatches once.
    let (mut client, server) = duplex(1 << 20);
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(server), false, &tasks, on_stream).await },
        );

    let mut wire = vec![0, 0];
    for i in 0..SMUX_BACKLOG {
        let sid = 3 + 2 * u32::try_from(i).unwrap();
        wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
    }
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    let probe_sid = 3 + 2 * u32::try_from(SMUX_BACKLOG).unwrap();
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, probe_sid, &[]));
    client.write_all(&wire).await.unwrap();

    assert_eq!(
        read_smux_frame(&mut client).await,
        (SMUX_CMD_FIN, probe_sid, Vec::new())
    );
    let mut h3 = tcp_request_bytes("dup.test", 443);
    h3.extend_from_slice(b"ok");
    client
        .write_all(&smux_frame(SMUX_CMD_PSH, 3, &h3))
        .await
        .unwrap();
    assert_eq!(
        read_smux_frame(&mut client).await,
        (SMUX_CMD_PSH, 3, b"\0ok".to_vec())
    );
    assert_eq!(
        lock(&requests).clone(),
        [(0, Address::new("dup.test", 443))]
    );

    drop(client);
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;
}

#[tokio::test]
async fn yamux_shutdown_joins_driver_before_returning() {
    let (mut near, far) = duplex(1 << 16);
    let gate = WriteGate::new(usize::MAX);
    let gated = GatedStream::new(far, gate.clone());
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(gated), false, &tasks, on_stream).await },
        );
    near.write_all(&[0, 1]).await.unwrap();
    near.write_all(&yamux_header(1, 1, 1, 0)).await.unwrap();
    let mut reply = [0u8; 12];
    near.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, yamux_header(1, 2, 1, 0));
    drop(near);
    served.await.unwrap().unwrap();
    // Directly prove both yamux reader and writer driver tasks dropped their I/O BEFORE
    // serve_mux_session returned (do not rely on post-return wait_tracker_empty).
    assert!(
        gate.read_dropped.load(Ordering::Acquire) && gate.write_dropped.load(Ordering::Acquire),
        "serve_mux_session returned before yamux reader/writer driver tasks exited"
    );
    assert!(tracker.is_empty());
}

#[tokio::test]
async fn smux_claim_cancelled_while_waiting_and_cached_header_after_close() {
    // Part A: cancelling stop while claim_stream waits inside read_stream_request exits cleanly
    // without invoking on_stream.
    let (mut client, server) = duplex(1 << 16);
    let gate = WriteGate::new(usize::MAX);
    let gated = GatedStream::new(server, gate.clone());
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(gated), false, &tasks, on_stream).await },
        );
    let mut wire = vec![0, 0];
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    wire.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 3, &[0]));
    client.write_all(&wire).await.unwrap();
    gate.wait_read_bytes(wire.len()).await;
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while tracker.len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("claim task did not start");
    stop.cancel();
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;
    assert!(
        gate.read_dropped.load(Ordering::Acquire) && gate.write_dropped.load(Ordering::Acquire)
    );
    assert!(lock(&requests).is_empty());

    // Part B: complete header arrives immediately followed by peer EOF (Core closes);
    // session must not emit stray FIN after Core closed and exits cleanly with empty tracker.
    let (mut client, server) = duplex(1 << 16);
    let gate = WriteGate::new(usize::MAX);
    let gated = GatedStream::new(server, gate.clone());
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    let requests = Requests::default();
    let on_stream = echo(&requests);
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(gated), false, &tasks, on_stream).await },
        );
    let mut wire = vec![0, 0];
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    wire.extend_from_slice(&smux_frame(
        SMUX_CMD_PSH,
        3,
        &tcp_request_bytes("cached.example", 443),
    ));
    client.write_all(&wire).await.unwrap();
    client.shutdown().await.unwrap();
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;
    assert!(
        gate.read_dropped.load(Ordering::Acquire) && gate.write_dropped.load(Ordering::Acquire)
    );
}

#[tokio::test]
async fn smux_short_request_fin_before_accept_delivers_buffered_data() {
    let (mut client, server) = duplex(1 << 16);
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());
    type Received = Arc<Mutex<Vec<(Address, Vec<u8>)>>>;
    let received: Received = Arc::default();
    let done = Arc::new(tokio::sync::Notify::new());
    let on_stream: OnMuxStream = {
        let received = received.clone();
        let done = done.clone();
        Arc::new(move |request: MuxStreamRequest, mut stream| {
            let received = received.clone();
            let done = done.clone();
            Box::pin(async move {
                let mut buf = Vec::new();
                stream.read_to_end(&mut buf).await.unwrap();
                lock(&received).push((request.destination, buf));
                done.notify_one();
            })
        })
    };
    let served =
        tokio::spawn(
            async move { serve_mux_session(Box::new(server), false, &tasks, on_stream).await },
        );

    // Send session header + SYN + PSH(header + payload) + FIN in one burst so CMD_FIN arrives
    // in read_loop before accept() can dequeue sid=3.
    let mut wire = vec![0, 0];
    wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, 3, &[]));
    let mut body = tcp_request_bytes("short.example", 443);
    body.extend_from_slice(b"short-request-body");
    wire.extend_from_slice(&smux_frame(SMUX_CMD_PSH, 3, &body));
    wire.extend_from_slice(&smux_frame(SMUX_CMD_FIN, 3, &[]));
    client.write_all(&wire).await.unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let n = done.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if !lock(&received).is_empty() {
                return;
            }
            n.await;
        }
    })
    .await
    .expect("short write-then-FIN request was dropped before delivery");
    assert_eq!(
        *lock(&received),
        vec![(
            Address::new("short.example", 443),
            b"short-request-body".to_vec()
        )]
    );
    drop(client);
    served.await.unwrap().unwrap();
    wait_tracker_empty(&tracker).await;
}

#[tokio::test]
async fn smux_serve_with_pre_cancelled_stop_exits_without_hanging() {
    let (mut client, server) = duplex(1 << 16);
    let gate = WriteGate::new(usize::MAX);
    let stop = tokio_util::sync::CancellationToken::new();
    let tracker = tokio_util::task::TaskTracker::new();
    let tasks = Tasks::current(tracker.clone(), stop.clone());

    // Wrapper that cancels `stop` as soon as the 2-byte v0 smux session header is read,
    // guaranteeing `stop` is ALREADY cancelled before SmuxSession::server spawns reader/driver.
    struct CancelAfterHeader {
        inner: GatedStream,
        stop: tokio_util::sync::CancellationToken,
        seen: usize,
    }
    impl tokio::io::AsyncRead for CancelAfterHeader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let before = buf.filled().len();
            let res = std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_read(cx, buf));
            self.seen += buf.filled().len() - before;
            if self.seen >= 2 {
                self.stop.cancel();
            }
            std::task::Poll::Ready(res)
        }
    }
    impl tokio::io::AsyncWrite for CancelAfterHeader {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }
    impl concord_common::Stream for CancelAfterHeader {
        concord_common::stream_policy!(own: into_split;
            default: read_requirements, write_requirements, poll_read_buffer, poll_write_buffer, tcp, peer_addr, needs_handshake, direct, into_tcp);

        fn into_split(self: Box<Self>) -> (concord_common::BoxRead, concord_common::BoxWrite) {
            Box::new(self.inner).into_split()
        }
    }

    let wrapped = CancelAfterHeader {
        inner: GatedStream::new(server, gate.clone()),
        stop: stop.clone(),
        seen: 0,
    };
    client.write_all(&[0, 0]).await.unwrap();
    let requests = Requests::default();
    let on_stream = echo(&requests);
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        serve_mux_session(Box::new(wrapped), false, &tasks, on_stream),
    )
    .await
    .expect("serve_mux_session hung when stop cancelled before reader/driver first poll")
    .unwrap();
    wait_tracker_empty(&tracker).await;
    assert!(
        gate.read_dropped.load(Ordering::Acquire) && gate.write_dropped.load(Ordering::Acquire),
        "reader/driver I/O not dropped on pre-poll cancellation"
    );
}

#[tokio::test]
async fn smux_a_failed_write_retires_the_connection_for_every_writer() {
    /// Fails every write, counting them.
    struct FailingStream {
        read: tokio::io::ReadHalf<tokio::io::DuplexStream>,
        write_calls: Arc<AtomicUsize>,
    }
    impl tokio::io::AsyncRead for FailingStream {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.read).poll_read(cx, buf)
        }
    }
    impl tokio::io::AsyncWrite for FailingStream {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            self.write_calls.fetch_add(1, Ordering::AcqRel);
            std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }
    impl concord_common::Stream for FailingStream {
        concord_common::stream_policy!(default: read_requirements, write_requirements, poll_read_buffer, poll_write_buffer, tcp, peer_addr, needs_handshake, direct, into_tcp, into_split);
    }

    let (mut client, server) = duplex(1 << 16);
    let (read, _server_write) = split(server);
    let write_calls = Arc::new(AtomicUsize::new(0));
    let wrapped = FailingStream {
        read,
        write_calls: write_calls.clone(),
    };
    let tracker = tokio_util::task::TaskTracker::new();
    let tasks = Tasks::current(tracker.clone(), Default::default());
    let both_ready = Arc::new(tokio::sync::Barrier::new(2));
    let failures = Arc::new(AtomicUsize::new(0));
    let on_stream: OnMuxStream = {
        let both_ready = both_ready.clone();
        let failures = failures.clone();
        Arc::new(move |_req: MuxStreamRequest, mut stream| {
            let both_ready = both_ready.clone();
            let failures = failures.clone();
            Box::pin(async move {
                both_ready.wait().await;
                if stream.write_all(b"reply").await.is_err() || stream.flush().await.is_err() {
                    failures.fetch_add(1, Ordering::AcqRel);
                }
            })
        })
    };
    let served = tokio::spawn(async move {
        serve_mux_session(Box::new(wrapped), false, &tasks, on_stream).await
    });

    let mut wire = vec![0, 0];
    for sid in [3u32, 5] {
        wire.extend_from_slice(&smux_frame(SMUX_CMD_SYN, sid, &[]));
        wire.extend_from_slice(&smux_frame(
            SMUX_CMD_PSH,
            sid,
            &tcp_request_bytes("dual.example", 443),
        ));
    }
    client.write_all(&wire).await.unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), served)
        .await
        .expect("the session did not end after a failed write")
        .unwrap()
        .unwrap();
    wait_tracker_empty(&tracker).await;
    assert_eq!(write_calls.load(Ordering::Acquire), 1);
    assert_eq!(failures.load(Ordering::Acquire), 2);
}
