#![cfg(windows)]
#![allow(
    clippy::disallowed_methods,
    reason = "Tests tokio::net::TcpStream::connect's Windows ConnectEx path directly"
)]

//! Windows overlapped `ConnectEx` contracts for vendored `mio` + `tokio`.
//!
//! A socket is on a completion port only while its `ConnectEx` is unfinished: `connect()` never
//! associates the socket handle, and a successful `ConnectEx` takes it off again. That is how
//! these tests tell the two paths apart. The tokens and completion packets are covered by the unit
//! tests in `vendor/mio/src/sys/windows/connect_ex.rs`.

use std::future::Future;
use std::io;
use std::mem;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener as StdTcpListener,
    TcpStream as StdTcpStream,
};
use std::os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket};
use std::pin::pin;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetBestInterfaceEx};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET6, FD_SET, IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPPROTO_TCP, IPV6_UNICAST_IF,
    SO_SNDBUF, SOCKADDR_IN6, SOCKADDR_STORAGE, SOCKET, SOCKET_ERROR, SOL_SOCKET, TCP_MAXRT,
    TIMEVAL, WSAECONNREFUSED, WSAEINVAL, WSAETIMEDOUT, WSAGetLastError, getsockname, getsockopt,
    select, setsockopt,
};
use windows_sys::Win32::Storage::FileSystem::SetFileCompletionNotificationModes;
use windows_sys::Win32::System::IO::CreateIoCompletionPort;

/// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` from WinBase.h (not enabled in `concord-platform`'s
/// `windows-sys` feature set).
const FILE_SKIP_COMPLETION_PORT_ON_SUCCESS: u8 = 0x1;

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// A socket already on a completion port refuses a second one with `ERROR_INVALID_PARAMETER`.
/// The probe itself associates a socket that was free.
fn assert_socket_iocp_associated(raw: SOCKET, expected_associated: bool) {
    #[allow(
        unsafe_code,
        reason = "Creates a probe IOCP to observe whether a socket handle is already IOCP-bound"
    )]
    // SAFETY: standard Win32 `CreateIoCompletionPort` creation with `INVALID_HANDLE_VALUE`.
    let probe_iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0) };
    assert!(!probe_iocp.is_null(), "probe CreateIoCompletionPort failed");

    #[allow(
        unsafe_code,
        reason = "Probes whether `raw` is already associated with an IOCP"
    )]
    // SAFETY: `raw` is a live socket handle owned by the caller and `probe_iocp` is live.
    let assoc = unsafe { CreateIoCompletionPort(raw as HANDLE, probe_iocp, 0x5555, 0) };
    let err = io::Error::last_os_error();

    #[allow(unsafe_code, reason = "Closes the temporary probe IOCP handle")]
    // SAFETY: `probe_iocp` is owned by this helper and no longer needed.
    unsafe {
        CloseHandle(probe_iocp);
    }

    if expected_associated {
        assert!(
            assoc.is_null() && err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32),
            "expected the socket to be on a completion port, got assoc={assoc:?} err={err:?}"
        );
    } else {
        assert!(
            !assoc.is_null(),
            "expected the socket to be free of any completion port, got err={err:?}"
        );
    }
}

/// Non-loopback target verified to keep a TCP handshake pending for at least 100 ms.
///
/// Environment precondition check uses raw `socket2` non-blocking `connect()` + Winsock `select`
/// (`writefds` + `exceptfds`, avoiding `WSAPoll`'s Windows connect-failure blind spot) and
/// `SO_ERROR` — independent of `mio::ConnectEx`, so a broken implementation cannot make tests skip
/// silently. Uses non-loopback candidates so `configure_loopback_rto`
/// (`TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS`) does not short-circuit the probe target.
struct PendingTarget {
    addr: SocketAddr,
}

impl PendingTarget {
    fn probe_stays_pending(addr: SocketAddr) -> bool {
        let Ok(sock) = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)) else {
            return false;
        };
        if sock.set_nonblocking(true).is_err() {
            return false;
        }
        match sock.connect(&addr.into()) {
            Ok(()) => return false,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return false,
        }
        let raw = sock.as_raw_socket() as SOCKET;
        let mut write_set = FD_SET {
            fd_count: 1,
            fd_array: [0; 64],
        };
        write_set.fd_array[0] = raw;
        let mut except_set = write_set;
        let timeout = TIMEVAL {
            tv_sec: 0,
            tv_usec: 100_000,
        };
        #[allow(
            unsafe_code,
            reason = "Polls raw socket2 probe handle with Winsock select independently of ConnectEx"
        )]
        // SAFETY: `write_set` and `except_set` reference `raw` which stays open across `select`.
        let rc = unsafe { select(0, null_mut(), &mut write_set, &mut except_set, &timeout) };
        // `rc == 0` with `SO_ERROR == None` proves the TCP handshake stayed pending for 100 ms
        // without connecting or failing.
        rc == 0 && matches!(sock.take_error(), Ok(None))
    }

    fn acquire() -> Option<Self> {
        let mut candidates: Vec<SocketAddr> = Vec::new();
        if let Ok(udp) = std::net::UdpSocket::bind("0.0.0.0:0")
            && udp.connect("1.1.1.1:80").is_ok()
            && let Ok(SocketAddr::V4(v4)) = udp.local_addr()
        {
            let [a, b, c, d] = v4.ip().octets();
            let unused = if d == 254 { 253 } else { 254 };
            candidates.push(SocketAddr::from(([a, b, c, unused], 81)));
        }
        candidates.push("192.0.2.1:81".parse().unwrap());
        candidates.push("198.51.100.1:81".parse().unwrap());
        candidates.push("203.0.113.1:81".parse().unwrap());

        for addr in candidates {
            if Self::probe_stays_pending(addr) {
                return Some(Self { addr });
            }
        }
        None
    }
}

struct TrackWaker {
    wakes: AtomicUsize,
}

impl TrackWaker {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            wakes: AtomicUsize::new(0),
        })
    }

    fn count(&self) -> usize {
        self.wakes.load(Ordering::SeqCst)
    }
}

impl Wake for TrackWaker {
    fn wake(self: Arc<Self>) {
        self.wakes.fetch_add(1, Ordering::SeqCst);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.wakes.fetch_add(1, Ordering::SeqCst);
    }
}

async fn roundtrip_and_half_close(listener: &TcpListener, mut client: TcpStream) {
    let target = listener.local_addr().unwrap();
    let local = client.local_addr().unwrap();
    let peer = client.peer_addr().unwrap();
    assert_eq!(normalize_ip(peer.ip()), normalize_ip(target.ip()));
    assert_eq!(peer.port(), target.port());

    let (mut server, accepted_peer) = listener.accept().await.unwrap();
    assert_eq!(normalize_ip(accepted_peer.ip()), normalize_ip(local.ip()));
    assert_eq!(accepted_peer.port(), local.port());

    client.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    server.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");

    // Half-close from client; requires SO_UPDATE_CONNECT_CONTEXT after ConnectEx.
    client.shutdown().await.unwrap();
    let mut eof = [0u8; 1];
    assert_eq!(server.read(&mut eof).await.unwrap(), 0);

    server.write_all(b"pong").await.unwrap();
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"pong");
}

#[test]
fn connect_success_updates_context_and_leaves_the_port() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();

    let std_stream = StdTcpStream::connect(addr).unwrap();
    assert_socket_iocp_associated(std_stream.as_raw_socket() as SOCKET, false);
    let _accepted_std = rt.block_on(listener.accept()).unwrap();
    drop(std_stream);

    let socket = TcpSocket::new_v4().unwrap();
    let raw = socket.as_raw_socket() as SOCKET;
    let mut connect = Box::pin(socket.connect(addr));
    let at_once = {
        // No driver runs here, so a connect still pending cannot have finished; one that
        // `ConnectEx` finished at submission is already done.
        let _guard = rt.enter();
        let mut cx = Context::from_waker(Waker::noop());
        match connect.as_mut().poll(&mut cx) {
            Poll::Pending => {
                assert_socket_iocp_associated(raw, true);
                None
            }
            Poll::Ready(stream) => Some(stream.unwrap()),
        }
    };
    rt.block_on(async {
        let stream = match at_once {
            Some(stream) => stream,
            None => connect.await.unwrap(),
        };
        assert_socket_iocp_associated(raw, false);
        assert_eq!(stream.peer_addr().unwrap(), addr);
        roundtrip_and_half_close(&listener, stream).await;

        let stream = TcpStream::connect(addr).await.unwrap();
        assert_socket_iocp_associated(stream.as_raw_socket() as SOCKET, false);
        roundtrip_and_half_close(&listener, stream).await;
    });
}

#[test]
fn connect_current_thread_untimed_poll_with_no_other_sources_does_not_hang() {
    // Keep the listener completely off the Tokio reactor (on a separate OS thread) and enable I/O
    // ONLY (no timer driver) so `ConnectEx`'s IOCP packet is the sole wakeup source for untimed
    // `mio::Poll::poll(..., None)`.
    let std_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let addr = std_listener.local_addr().unwrap();
    let accept_thread = thread::spawn(move || {
        use std::io::{Read, Write};

        let (mut srv, _peer) = std_listener.accept().unwrap();
        let mut buf = [0u8; 4];
        srv.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        let mut eof = [0u8; 1];
        assert_eq!(srv.read(&mut eof).unwrap(), 0);
        srv.write_all(b"pong").unwrap();
    });

    let (done_tx, done_rx) = mpsc::channel();
    let client_thread = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            assert_eq!(stream.peer_addr().unwrap(), addr);
            stream.write_all(b"ping").await.unwrap();
            stream.shutdown().await.unwrap();
            let mut buf = [0u8; 4];
            stream.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"pong");
        });
        let _ = done_tx.send(());
    });

    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("untimed current_thread ConnectEx with no other sources hung");
    client_thread.join().unwrap();
    accept_thread.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_refused_returns_wsa_connrefused_quickly() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = listener.local_addr().unwrap();
    drop(listener);

    let start = Instant::now();
    let err = TcpStream::connect(closed_addr)
        .await
        .expect_err("closed loopback port must fail");
    let elapsed = start.elapsed();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(err.raw_os_error(), Some(WSAECONNREFUSED));
    assert!(
        elapsed < Duration::from_millis(500),
        "loopback SIO_TCP_INITIAL_RTO should shorten ConnectEx refusal, took {elapsed:?}"
    );

    let start = Instant::now();
    let sock = TcpSocket::new_v4().unwrap();
    let raw_tokio = sock.as_raw_socket() as SOCKET;
    let mut fut = Box::pin(sock.connect(closed_addr));
    let noop = Waker::noop();
    let mut cx = Context::from_waker(noop);
    let err = match fut.as_mut().poll(&mut cx) {
        Poll::Pending => {
            // A failed `ConnectEx` leaves the socket on the port until the future drops it.
            assert_socket_iocp_associated(raw_tokio, true);
            fut.await
                .expect_err("closed loopback port via TcpSocket must fail")
        }
        Poll::Ready(Err(err)) => err,
        Poll::Ready(Ok(_)) => panic!("closed loopback port unexpectedly connected"),
    };
    let elapsed = start.elapsed();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(err.raw_os_error(), Some(WSAECONNREFUSED));
    assert!(
        elapsed < Duration::from_millis(500),
        "TcpSocket loopback SIO_TCP_INITIAL_RTO should shorten ConnectEx refusal, took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_system_timeout_returns_wsa_timedout() {
    let Some(pending) = PendingTarget::acquire() else {
        eprintln!("skipping WSAETIMEDOUT test: no verified pending target available");
        return;
    };

    // Configure `TCP_MAXRT = 1` (1 second) against a verified pending target so Winsock itself
    // aborts `ConnectEx` with `WSAETIMEDOUT` (10060), verifying `WSAGetOverlappedResult` error
    // mapping without a Tokio timer wrapper.
    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    sock.set_nonblocking(true).unwrap();
    let raw_for_probe = sock.as_raw_socket() as SOCKET;
    let max_rt_secs: u32 = 1;
    #[allow(
        unsafe_code,
        reason = "Sets TCP_MAXRT on a live socket to force a bounded Winsock connect timeout"
    )]
    // SAFETY: `sock` owns a live IPv4 TCP socket and `max_rt_secs` matches `TCP_MAXRT` (DWORD).
    let rc = unsafe {
        setsockopt(
            raw_for_probe,
            IPPROTO_TCP,
            TCP_MAXRT,
            (&max_rt_secs as *const u32).cast(),
            mem::size_of::<u32>() as i32,
        )
    };
    assert_ne!(rc, SOCKET_ERROR, "setsockopt(TCP_MAXRT) failed");

    let tokio_sock = TcpSocket::from_std_stream(sock.into());
    let mut fut = Box::pin(tokio_sock.connect(pending.addr));
    let noop = Waker::noop();
    let mut cx = Context::from_waker(noop);
    assert!(
        matches!(fut.as_mut().poll(&mut cx), Poll::Pending),
        "TCP_MAXRT=1 connect to verified pending target must enter Pending"
    );
    assert_socket_iocp_associated(raw_for_probe, true);

    let err = tokio::time::timeout(Duration::from_secs(8), fut)
        .await
        .expect("TCP_MAXRT=1 connect must finish within 8s")
        .expect_err("pending target connect must time out");
    assert_eq!(
        err.raw_os_error(),
        Some(WSAETIMEDOUT),
        "expected WSAETIMEDOUT (10060), got {err:?}"
    );
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn dropping_an_unfinished_connect_closes_the_socket() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let mut cx = Context::from_waker(Waker::noop());
    // A connect that `ConnectEx` finishes at submission has nothing left to cancel: try again.
    let (connect, listener) = (0..64)
        .find_map(|_| {
            let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
            let mut connect = Box::pin(
                TcpSocket::new_v4()
                    .unwrap()
                    .connect(listener.local_addr().unwrap()),
            );
            matches!(connect.as_mut().poll(&mut cx), Poll::Pending).then_some((connect, listener))
        })
        .expect("every connect finished at submission");
    // The kernel completes the handshake; nothing has dequeued the packet.
    let (mut server, _) = listener.accept().unwrap();
    drop(connect);

    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    match std::io::Read::read(&mut server, &mut [0u8; 1]) {
        Ok(0) => {}
        Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
        other => panic!("the dropped connect left its socket open: {other:?}"),
    }
}

#[test]
fn dropping_a_pending_connect_closes_its_socket_at_once() {
    let Some(pending) = PendingTarget::acquire() else {
        eprintln!("skipping pending drop test: no verified pending target available");
        return;
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let _guard = rt.enter();
    let sock = TcpSocket::new_v4().unwrap();
    let raw = sock.as_raw_socket() as SOCKET;
    let mut connect = Box::pin(sock.connect(pending.addr));
    assert!(matches!(
        connect
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    assert_socket_iocp_associated(raw, true);
    let local = local_addr(raw);
    assert!(local.is_some(), "ConnectEx binds the socket");

    drop(connect);
    // The handle is closed, or numbered again for a socket that is not this one.
    assert_ne!(
        local_addr(raw),
        local,
        "the dropped connect left its socket open"
    );
}

/// The address `raw` is bound to, if it is still a bound socket.
fn local_addr(raw: SOCKET) -> Option<SocketAddr> {
    #[allow(
        unsafe_code,
        reason = "Borrows a socket handle that may be closed already, to ask where it is bound"
    )]
    // SAFETY: `ManuallyDrop` never closes it, and `getsockname` on a closed handle only fails.
    let socket = mem::ManuallyDrop::new(unsafe { Socket::from_raw_socket(raw as _) });
    socket.local_addr().ok().and_then(|addr| addr.as_socket())
}

#[test]
fn runtime_shutdown_fails_a_pending_connect_and_rejects_new_ones() {
    let Some(pending) = PendingTarget::acquire() else {
        eprintln!("skipping shutdown test: no verified pending target available");
        return;
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_io()
        .build()
        .unwrap();
    let handle = rt.handle().clone();

    let sock = TcpSocket::new_v4().unwrap();
    let raw_in_flight = sock.as_raw_socket() as SOCKET;
    let mut in_flight = Box::pin(sock.connect(pending.addr));
    let tracker = TrackWaker::new();
    let waker = Waker::from(Arc::clone(&tracker));
    let mut cx = Context::from_waker(&waker);
    {
        let _guard = handle.enter();
        assert!(matches!(in_flight.as_mut().poll(&mut cx), Poll::Pending));
    }
    assert_socket_iocp_associated(raw_in_flight, true);
    assert_eq!(Arc::strong_count(&tracker), 3);

    rt.shutdown_timeout(Duration::from_secs(2));

    assert!(tracker.count() >= 1, "shutdown must wake a pending connect");
    drop(waker);
    assert_eq!(
        Arc::strong_count(&tracker),
        1,
        "shutdown must release the waker"
    );

    let mut done_cx = Context::from_waker(Waker::noop());
    let err = match in_flight.as_mut().poll(&mut done_cx) {
        Poll::Ready(Err(err)) => err,
        other => panic!("expected shutdown error from the pending connect, got {other:?}"),
    };
    assert!(err.to_string().contains("shutdown"), "{err:?}");
    drop(in_flight);

    // A new connect on the shut-down handle fails at once, before either `ConnectEx` or the
    // `connect()` fallback can send a SYN.
    let _guard = handle.enter();
    let probe_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    probe_listener.set_nonblocking(true).unwrap();
    let probe_addr = probe_listener.local_addr().unwrap();

    #[allow(
        unsafe_code,
        reason = "Creates a foreign IOCP so the second socket would take the fallback"
    )]
    // SAFETY: standard Win32 `CreateIoCompletionPort` creation.
    let foreign_iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0) };
    assert!(!foreign_iocp.is_null());
    let fallback_sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    fallback_sock.set_nonblocking(true).unwrap();
    #[allow(
        unsafe_code,
        reason = "Associates the test socket with the foreign IOCP"
    )]
    // SAFETY: `fallback_sock` and `foreign_iocp` are live owned handles.
    let assoc = unsafe {
        CreateIoCompletionPort(fallback_sock.as_raw_socket() as HANDLE, foreign_iocp, 1, 0)
    };
    assert!(!assoc.is_null());

    for socket in [
        TcpSocket::new_v4().unwrap(),
        TcpSocket::from_std_stream(fallback_sock.into()),
    ] {
        let mut connect = pin!(socket.connect(probe_addr));
        let err = match connect.as_mut().poll(&mut done_cx) {
            Poll::Ready(Err(err)) => err,
            other => panic!("expected an immediate shutdown error, got {other:?}"),
        };
        assert!(err.to_string().contains("shutdown"), "{err:?}");
    }
    thread::sleep(Duration::from_millis(30));
    assert_eq!(
        probe_listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock,
        "a shut-down handle must not send a SYN"
    );
    #[allow(unsafe_code, reason = "Closes temporary foreign IOCP handle")]
    // SAFETY: `foreign_iocp` is owned by this test and no longer needed.
    unsafe {
        CloseHandle(foreign_iocp);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imported_socket_skip_on_success_and_foreign_iocp_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap();

    // Case A: with `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` already set, a `ConnectEx` that
    // succeeds at once queues no packet, so the connect must not wait for one.
    for _ in 0..32 {
        let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
        sock.set_nonblocking(true).unwrap();
        #[allow(
            unsafe_code,
            reason = "Sets sticky FILE_SKIP_COMPLETION_PORT_ON_SUCCESS on an imported socket"
        )]
        // SAFETY: `sock` owns a valid IFS TCP socket handle.
        let ok = unsafe {
            SetFileCompletionNotificationModes(
                sock.as_raw_socket() as HANDLE,
                FILE_SKIP_COMPLETION_PORT_ON_SUCCESS,
            )
        };
        assert_ne!(ok, 0, "SetFileCompletionNotificationModes failed");

        let mut fut = Box::pin(TcpSocket::from_std_stream(sock.into()).connect(target));
        let mut cx = Context::from_waker(Waker::noop());
        let stream = match fut.as_mut().poll(&mut cx) {
            Poll::Ready(res) => res.unwrap(),
            Poll::Pending => tokio::time::timeout(Duration::from_secs(2), fut)
                .await
                .expect("imported FILE_SKIP_COMPLETION_PORT_ON_SUCCESS socket hung")
                .unwrap(),
        };
        roundtrip_and_half_close(&listener, stream).await;
    }

    // Case B: imported socket already associated with a foreign IOCP must fall back
    // untouched (still unbound: `getsockname` returns `WSAEINVAL`) and succeed through the
    // compatibility `connect()` fallback.
    #[allow(
        unsafe_code,
        reason = "Creates a standalone IOCP to simulate an externally associated socket"
    )]
    // SAFETY: standard Win32 `CreateIoCompletionPort` creation with `INVALID_HANDLE_VALUE`.
    let foreign_iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 0) };
    assert!(!foreign_iocp.is_null(), "CreateIoCompletionPort failed");

    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    sock.set_nonblocking(true).unwrap();
    #[allow(
        unsafe_code,
        reason = "Associates test socket with foreign IOCP before handing it to mio/Tokio"
    )]
    // SAFETY: `sock` and `foreign_iocp` are live owned Win32 handles.
    let assoc =
        unsafe { CreateIoCompletionPort(sock.as_raw_socket() as HANDLE, foreign_iocp, 0x1234, 0) };
    assert!(!assoc.is_null(), "foreign IOCP association failed");

    let mio_poll = mio::Poll::new().unwrap();
    let mut connect = mio::ConnectEx::new(OwnedSocket::from(sock), target);
    mio_poll
        .registry()
        .register(&mut connect, mio::Token(1), mio::Interest::WRITABLE)
        .unwrap();
    assert!(
        connect.is_fallback(),
        "socket associated with foreign IOCP must fall back"
    );
    let returned = connect.finish().unwrap();

    // The fallback did not bind the socket.
    #[allow(unsafe_code, reason = "Zero-initializes plain C SOCKADDR_STORAGE")]
    // SAFETY: `SOCKADDR_STORAGE` is a plain C struct.
    let mut storage: SOCKADDR_STORAGE = unsafe { mem::zeroed() };
    let mut storage_len = mem::size_of::<SOCKADDR_STORAGE>() as i32;
    #[allow(
        unsafe_code,
        reason = "Verifies Fallback left the imported socket unbound via getsockname"
    )]
    // SAFETY: `returned` owns a live socket; `storage` and `storage_len` match `getsockname`.
    let gsn_rc = unsafe {
        getsockname(
            returned.as_raw_socket() as SOCKET,
            (&mut storage as *mut SOCKADDR_STORAGE).cast(),
            &mut storage_len,
        )
    };
    assert_eq!(gsn_rc, SOCKET_ERROR, "Fallback socket must remain unbound");
    #[allow(
        unsafe_code,
        reason = "Reads WSAGetLastError immediately after failed getsockname"
    )]
    // SAFETY: thread-local Winsock error after failed `getsockname`.
    let gsn_err = unsafe { WSAGetLastError() };
    assert_eq!(gsn_err, WSAEINVAL, "expected WSAEINVAL on unbound socket");

    // Verify Tokio's production `TcpSocket::connect` completes via the fallback path.
    let stream = TcpSocket::from_std_stream(std::net::TcpStream::from(returned))
        .connect(target)
        .await
        .unwrap();
    roundtrip_and_half_close(&listener, stream).await;

    #[allow(unsafe_code, reason = "Closes the test's standalone IOCP handle")]
    // SAFETY: `foreign_iocp` is a valid handle owned by this test and no longer needed.
    unsafe {
        CloseHandle(foreign_iocp);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_ipv6_loopback_and_dual_stack_mapped_ipv4() {
    // Strict native IPv6 loopback (no silent skip on bind failure).
    let v6_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let v6_addr = v6_listener.local_addr().unwrap();

    let stream = TcpStream::connect(v6_addr).await.unwrap();
    assert_eq!(stream.local_addr().unwrap().ip(), Ipv6Addr::LOCALHOST);
    roundtrip_and_half_close(&v6_listener, stream).await;

    let socket = TcpSocket::new_v6().unwrap();
    let stream = socket.connect(v6_addr).await.unwrap();
    assert_eq!(stream.local_addr().unwrap().ip(), Ipv6Addr::LOCALHOST);
    roundtrip_and_half_close(&v6_listener, stream).await;

    drop(v6_listener);
    let start = Instant::now();
    let err = TcpStream::connect(v6_addr)
        .await
        .expect_err("closed IPv6 loopback port must fail");
    let elapsed = start.elapsed();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(err.raw_os_error(), Some(WSAECONNREFUSED));
    assert!(
        elapsed < Duration::from_millis(500),
        "IPv6 loopback SIO_TCP_INITIAL_RTO should shorten ConnectEx refusal, took {elapsed:?}"
    );

    // Dual-stack IPv6 socket (`IPV6_V6ONLY = false`) connecting to IPv4-mapped `[::ffff:127.0.0.1]`.
    let v4_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let v4_port = v4_listener.local_addr().unwrap().port();
    let dual_sock = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).unwrap();
    dual_sock.set_only_v6(false).unwrap();
    dual_sock.set_nonblocking(true).unwrap();
    let mapped_target = SocketAddr::from((Ipv4Addr::LOCALHOST.to_ipv6_mapped(), v4_port));

    let stream = TcpSocket::from_std_stream(dual_sock.into())
        .connect(mapped_target)
        .await
        .unwrap();
    roundtrip_and_half_close(&v4_listener, stream).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_prebound_local_address_and_socket_options_preserved() {
    let v4_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let v4_target = v4_listener.local_addr().unwrap();

    // Case A: explicitly bound local address + TCP_NODELAY + exact SO_SNDBUF preservation.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_nodelay(true).unwrap();
    socket.set_send_buffer_size(131_072).unwrap();
    let mut before_sndbuf: i32 = 0;
    let mut before_sndbuf_len = mem::size_of::<i32>() as i32;
    #[allow(
        unsafe_code,
        reason = "Reads pre-connect SO_SNDBUF via WinSock getsockopt for exact preservation check"
    )]
    // SAFETY: `socket` owns a live IPv4 socket; `before_sndbuf` matches `SO_SNDBUF`.
    let rc = unsafe {
        getsockopt(
            socket.as_raw_socket() as SOCKET,
            SOL_SOCKET,
            SO_SNDBUF,
            (&mut before_sndbuf as *mut i32).cast(),
            &mut before_sndbuf_len,
        )
    };
    assert_eq!(rc, 0, "pre-connect getsockopt(SO_SNDBUF) failed");
    assert!(before_sndbuf >= 131_072);

    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let prebound = socket.local_addr().unwrap();
    assert_ne!(prebound.port(), 0);

    let stream = socket.connect(v4_target).await.unwrap();
    assert_eq!(stream.local_addr().unwrap(), prebound);
    assert!(stream.nodelay().unwrap());
    let mut after_sndbuf: i32 = 0;
    let mut after_sndbuf_len = mem::size_of::<i32>() as i32;
    #[allow(
        unsafe_code,
        reason = "Queries SO_SNDBUF via WinSock getsockopt on the connected socket"
    )]
    // SAFETY: `stream` owns a live connected socket; `after_sndbuf` matches `SO_SNDBUF`.
    let rc = unsafe {
        getsockopt(
            stream.as_raw_socket() as SOCKET,
            SOL_SOCKET,
            SO_SNDBUF,
            (&mut after_sndbuf as *mut i32).cast(),
            &mut after_sndbuf_len,
        )
    };
    assert_eq!(rc, 0, "post-connect getsockopt(SO_SNDBUF) failed");
    assert_eq!(
        after_sndbuf, before_sndbuf,
        "SO_SNDBUF must preserve exact pre-connect kernel value"
    );
    roundtrip_and_half_close(&v4_listener, stream).await;

    // Case B: unbound IPv4 socket with a real non-zero `IP_UNICAST_IF` via Concord's
    // `bind_to_interface` before ConnectEx auto-bind.
    let mut v4_if_idx = 0u32;
    let dest_v4 = u32::from_ne_bytes([127, 0, 0, 1]);
    #[allow(
        unsafe_code,
        reason = "Queries loopback IPv4 interface index via GetBestInterface"
    )]
    // SAFETY: `v4_if_idx` is a valid writable `u32` out-parameter.
    let rc = unsafe { GetBestInterface(dest_v4, &mut v4_if_idx) };
    assert_eq!(rc, NO_ERROR, "GetBestInterface(127.0.0.1) failed");
    assert_ne!(
        v4_if_idx, 0,
        "loopback IPv4 interface index must be non-zero"
    );

    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    sock.set_nonblocking(true).unwrap();
    sock.set_tcp_nodelay(true).unwrap();
    concord_platform::bind_to_interface(&sock, "", v4_if_idx, false).unwrap();

    let stream = TcpSocket::from_std_stream(sock.into())
        .connect(v4_target)
        .await
        .unwrap();
    assert!(stream.nodelay().unwrap());
    let mut after_v4_if = 0u32;
    let mut after_v4_len = mem::size_of::<u32>() as i32;
    #[allow(
        unsafe_code,
        reason = "Queries IP_UNICAST_IF via WinSock getsockopt on the connected socket"
    )]
    // SAFETY: `stream` owns a live IPv4 socket; `after_v4_if` matches `IP_UNICAST_IF`.
    let rc = unsafe {
        getsockopt(
            stream.as_raw_socket() as SOCKET,
            IPPROTO_IP,
            IP_UNICAST_IF,
            (&mut after_v4_if as *mut u32).cast(),
            &mut after_v4_len,
        )
    };
    assert_eq!(rc, 0, "getsockopt(IP_UNICAST_IF) failed");
    // MSDN: `setsockopt(IP_UNICAST_IF)` takes network byte order (`v4_if_idx.to_be()`), while
    // `getsockopt(IP_UNICAST_IF)` returns the interface index in host byte order (`v4_if_idx`).
    assert_eq!(after_v4_if, v4_if_idx);
    assert_ne!(after_v4_if, 0);
    roundtrip_and_half_close(&v4_listener, stream).await;

    // Case C: unbound IPv6 socket with a real non-zero `IPV6_UNICAST_IF` via Concord's
    // `bind_to_interface` before ConnectEx auto-bind.
    let v6_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let v6_target = v6_listener.local_addr().unwrap();

    #[allow(unsafe_code, reason = "Zero-initializes plain C SOCKADDR_IN6")]
    // SAFETY: `SOCKADDR_IN6` is a plain C struct.
    let mut dest_v6: SOCKADDR_IN6 = unsafe { mem::zeroed() };
    dest_v6.sin6_family = AF_INET6;
    dest_v6.sin6_addr.u.Byte = Ipv6Addr::LOCALHOST.octets();
    let mut v6_if_idx = 0u32;
    #[allow(
        unsafe_code,
        reason = "Queries loopback IPv6 interface index via GetBestInterfaceEx"
    )]
    // SAFETY: `dest_v6` is a valid `SOCKADDR_IN6` and `v6_if_idx` is a valid writable `u32`.
    let rc =
        unsafe { GetBestInterfaceEx((&mut dest_v6 as *mut SOCKADDR_IN6).cast(), &mut v6_if_idx) };
    assert_eq!(rc, NO_ERROR, "GetBestInterfaceEx(::1) failed");
    assert_ne!(
        v6_if_idx, 0,
        "loopback IPv6 interface index must be non-zero"
    );

    let sock6 = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).unwrap();
    sock6.set_nonblocking(true).unwrap();
    sock6.set_tcp_nodelay(true).unwrap();
    concord_platform::bind_to_interface(&sock6, "", v6_if_idx, true).unwrap();

    let stream6 = TcpSocket::from_std_stream(sock6.into())
        .connect(v6_target)
        .await
        .unwrap();
    assert!(stream6.nodelay().unwrap());
    let mut after_v6_if = 0u32;
    let mut after_v6_len = mem::size_of::<u32>() as i32;
    #[allow(
        unsafe_code,
        reason = "Queries IPV6_UNICAST_IF via WinSock getsockopt on the connected socket"
    )]
    // SAFETY: `stream6` owns a live IPv6 socket; `after_v6_if` matches `IPV6_UNICAST_IF`.
    let rc = unsafe {
        getsockopt(
            stream6.as_raw_socket() as SOCKET,
            IPPROTO_IPV6,
            IPV6_UNICAST_IF,
            (&mut after_v6_if as *mut u32).cast(),
            &mut after_v6_len,
        )
    };
    assert_eq!(rc, 0, "getsockopt(IPV6_UNICAST_IF) failed");
    assert_eq!(after_v6_if, v6_if_idx);
    assert_ne!(after_v6_if, 0);
    roundtrip_and_half_close(&v6_listener, stream6).await;
}
