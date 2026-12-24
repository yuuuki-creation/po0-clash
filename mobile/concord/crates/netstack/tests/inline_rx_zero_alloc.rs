#![allow(clippy::unwrap_used, reason = "test setup and assertions")]
#![allow(
    clippy::disallowed_methods,
    reason = "loopback sockets in inline RX tests"
)]
#![allow(unsafe_code, reason = "counting GlobalAlloc for zero-allocation proof")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream as StdTcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::{DirectIo, OwnedTcp};
use concord_netstack::wire::{
    FLAG_ACK, FLAG_FIN, FLAG_RST, FLAG_SYN, L4Checksum, TcpHeader, TcpOptions, build_udp, emit_tcp,
    parse_ip, parse_tcp,
};
use concord_netstack::{Admit, Congestion, Egress, NetStream, StackConfig, TcpConfig, TcpStack};
use tokio::net::TcpStream;

struct CountingAlloc;

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static DEALLOCS: Cell<usize> = const { Cell::new(0) };
    static REALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: delegates directly to `System` while updating thread-local counters only.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACKING.with(|on| {
            if on.get() {
                ALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        // SAFETY: forwards caller layout unchanged to `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        TRACKING.with(|on| {
            if on.get() {
                DEALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        // SAFETY: forwards caller pointer and layout unchanged to `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        TRACKING.with(|on| {
            if on.get() {
                REALLOCS.with(|n| n.set(n.get() + 1));
            }
        });
        // SAFETY: forwards caller arguments unchanged to `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn count_thread_allocs<R>(f: impl FnOnce() -> R) -> (R, usize, usize, usize) {
    ALLOCS.with(|n| n.set(0));
    DEALLOCS.with(|n| n.set(0));
    REALLOCS.with(|n| n.set(0));
    TRACKING.with(|on| on.set(true));
    let out = f();
    TRACKING.with(|on| on.set(false));
    (
        out,
        ALLOCS.with(Cell::get),
        DEALLOCS.with(Cell::get),
        REALLOCS.with(Cell::get),
    )
}

#[derive(Default)]
struct Capture {
    packets: Vec<Vec<u8>>,
}

impl Egress for Capture {
    fn send(&mut self, write: &mut dyn FnMut(&mut [u8]) -> Option<usize>) -> bool {
        let mut buf = vec![0u8; 2048];
        if let Some(len) = write(&mut buf) {
            buf.truncate(len);
            self.packets.push(buf);
        }
        true
    }
}

fn build_tcp_packet(
    src: SocketAddr,
    dst: SocketAddr,
    seq: u32,
    ack: u32,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut raw = vec![0u8; 80 + payload.len()];
    let header = TcpHeader {
        src,
        dst,
        seq,
        ack,
        flags,
        window: 65_535,
    };
    let len = emit_tcp(
        &mut raw,
        &header,
        &TcpOptions::default(),
        payload.len(),
        L4Checksum::Full,
        |dst_body| {
            dst_body.copy_from_slice(payload);
            Some(())
        },
    )
    .unwrap();
    raw.truncate(len);
    raw
}

struct Setup {
    stack: Arc<Mutex<TcpStack>>,
    rt: tokio::runtime::Runtime,
    stream: Option<NetStream>,
    handle: Option<Box<dyn concord_common::Attached>>,
    peer_sock: StdTcpStream,
    local: SocketAddr,
    remote: SocketAddr,
    peer_seq: u32,
    client_seq: u32,
}

fn setup_attached_connection(
    mtu: usize,
    small_bufs: bool,
    send_buffer_max: Option<usize>,
) -> Setup {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let app_std = StdTcpStream::connect(addr).unwrap();
    let (peer_sock, _) = listener.accept().unwrap();
    if small_bufs {
        let _ = socket2::SockRef::from(&app_std).set_send_buffer_size(16 * 1024);
        let _ = socket2::SockRef::from(&peer_sock).set_recv_buffer_size(16 * 1024);
    }
    app_std.set_nonblocking(true).unwrap();
    app_std.set_nodelay(true).unwrap();
    peer_sock.set_nodelay(true).unwrap();
    peer_sock
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();

    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2)), 40_000);
    let remote = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)), 8080);

    let mut tcp_cfg = TcpConfig {
        mtu,
        ..TcpConfig::default()
    };
    if let Some(max) = send_buffer_max {
        tcp_cfg.send_buffer_max = max;
    }
    let mut tcp = TcpStack::new(StackConfig {
        tcp: tcp_cfg,
        ..StackConfig::default()
    });
    tcp.enable_inline_rx();

    let mut stream = tcp.connect(local, remote, Congestion::Cubic).unwrap();
    let mut cap = Capture::default();
    tcp.poll(&mut cap);
    let syn_seg = parse_tcp(parse_ip(&cap.packets[0]).unwrap().l4).unwrap();
    let client_iss = syn_seg.seq;
    let peer_iss = 10_000u32;

    let syn_ack = build_tcp_packet(
        remote,
        local,
        peer_iss,
        client_iss.wrapping_add(1),
        FLAG_SYN | FLAG_ACK,
        &[],
    );
    let syn_ack_view = parse_ip(&syn_ack).unwrap();
    tcp.input(
        syn_ack_view.src,
        syn_ack_view.dst,
        syn_ack_view.l4,
        &mut cap,
        |_, _| Admit::Reject,
    );
    cap.packets.clear();
    tcp.poll(&mut cap);

    let handle = {
        let _enter = rt.enter();
        let mut owned = Some(OwnedTcp::new(TcpStream::from_std(app_std).unwrap(), None));
        let handle = stream.attach_owned(&mut owned).unwrap();
        tcp.poll(&mut cap);
        handle
    };

    Setup {
        stack: Arc::new(Mutex::new(tcp)),
        rt,
        stream: Some(stream),
        handle: Some(handle),
        peer_sock,
        local,
        remote,
        peer_seq: peer_iss.wrapping_add(1),
        client_seq: client_iss.wrapping_add(1),
    }
}

#[test]
fn inline_rx_zero_alloc_rr_and_send_cap_pump_recovery() {
    let send_cap = 4096usize;
    let mut s = setup_attached_connection(1280, false, Some(send_cap));

    if !concord_netstack::INLINE_RX_SUPPORTED {
        let pkt = build_tcp_packet(
            s.remote,
            s.local,
            s.peer_seq,
            s.client_seq,
            FLAG_ACK,
            b"gated-off",
        );
        let stack = s.stack.clone();
        let (consumed, a, d, r) = std::thread::spawn(move || {
            let mut tcp = stack.lock().unwrap();
            count_thread_allocs(|| tcp.try_inline_packet(&pkt))
        })
        .join()
        .unwrap();
        assert!(!consumed);
        assert_eq!((a, d, r), (0, 0, 0));
        s.peer_sock.set_nonblocking(true).unwrap();
        let mut probe = [0u8; 16];
        assert_eq!(
            s.peer_sock.read(&mut probe).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        return;
    }

    let upload_total = send_cap * 3;
    let upload_buf = vec![0x5au8; upload_total];
    s.peer_sock.write_all(&upload_buf).unwrap();

    let mut cap = Capture::default();
    let mut sent_from_client = 0usize;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while sent_from_client < send_cap && std::time::Instant::now() < deadline {
        let _enter = s.rt.enter();
        s.stack.lock().unwrap().poll(&mut cap);
        for raw in cap.packets.drain(..) {
            let seg = parse_tcp(parse_ip(&raw).unwrap().l4).unwrap();
            sent_from_client += seg.payload.len();
        }
        if sent_from_client < send_cap {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(sent_from_client, send_cap);
    s.client_seq = s.client_seq.wrapping_add(sent_from_client as u32);

    // Extra poll with no ACK emits nothing because `send_cap` is full and `limited` became false.
    {
        let _enter = s.rt.enter();
        s.stack.lock().unwrap().poll(&mut cap);
    }
    assert!(cap.packets.drain(..).all(|raw| {
        parse_tcp(parse_ip(&raw).unwrap().l4)
            .unwrap()
            .payload
            .is_empty()
    }));

    // Foreign thread delivers an inline RR response carrying a piggybacked ACK for `send_cap`.
    let resp = b"response-after-full-send-cap";
    let pkt = build_tcp_packet(s.remote, s.local, s.peer_seq, s.client_seq, FLAG_ACK, resp);
    let stack_for_thread = s.stack.clone();
    let (consumed, allocs, deallocs, reallocs) = std::thread::spawn(move || {
        let mut tcp = stack_for_thread.lock().unwrap();
        count_thread_allocs(|| tcp.try_inline_packet(&pkt))
    })
    .join()
    .unwrap();
    assert!(consumed);
    assert_eq!((allocs, deallocs, reallocs), (0, 0, 0));
    s.peer_seq = s.peer_seq.wrapping_add(resp.len() as u32);

    let mut got = vec![0u8; resp.len()];
    s.peer_sock.read_exact(&mut got).unwrap();
    assert_eq!(got, resp);

    // Single driver poll with no additional client write or packet must run `settle -> pump`,
    // resume uploading the remaining buffered client data, and account `moved()` bytes.
    let mut resumed_bytes = 0usize;
    let mut saw_ack_seq = None;
    {
        let _enter = s.rt.enter();
        s.stack.lock().unwrap().poll(&mut cap);
        for raw in cap.packets.drain(..) {
            let seg = parse_tcp(parse_ip(&raw).unwrap().l4).unwrap();
            resumed_bytes += seg.payload.len();
            if seg.has(FLAG_ACK) {
                saw_ack_seq = Some(seg.ack);
            }
        }
    }
    assert!(
        resumed_bytes > 0,
        "inline ACK must trigger settle -> pump to resume upload when send_cap was full"
    );
    assert_eq!(saw_ack_seq, Some(s.peer_seq));
    let (up_moved, _) = s.handle.as_ref().unwrap().moved();
    assert_eq!(up_moved, resp.len() as u64);

    // Fallback packets (FIN, out-of-order, UDP, empty ACK) must decline with 0/0/0 allocations.
    let mut udp = vec![0u8; 128];
    let udp_len = build_udp(&mut udp, s.remote, s.local, b"udp", L4Checksum::Full).unwrap();
    udp.truncate(udp_len);
    let fin_pkt = build_tcp_packet(
        s.remote,
        s.local,
        s.peer_seq,
        s.client_seq,
        FLAG_ACK | FLAG_FIN,
        b"x",
    );
    let ooo_pkt = build_tcp_packet(
        s.remote,
        s.local,
        s.peer_seq.wrapping_add(100),
        s.client_seq,
        FLAG_ACK,
        b"ooo",
    );
    let empty_ack = build_tcp_packet(s.remote, s.local, s.peer_seq, s.client_seq, FLAG_ACK, &[]);
    let stack_for_thread = s.stack.clone();
    let (res, a, d, r) = std::thread::spawn(move || {
        let mut tcp = stack_for_thread.lock().unwrap();
        count_thread_allocs(|| {
            (
                tcp.try_inline_packet(&udp),
                tcp.try_inline_packet(&fin_pkt),
                tcp.try_inline_packet(&ooo_pkt),
                tcp.try_inline_packet(&empty_ack),
            )
        })
    })
    .join()
    .unwrap();
    assert_eq!(res, (false, false, false, false));
    assert_eq!((a, d, r), (0, 0, 0));
}

#[test]
fn inline_rx_zero_write_positive_partial_write_and_drop_abort_parity() {
    if !concord_netstack::INLINE_RX_SUPPORTED {
        return;
    }
    let mut s = setup_attached_connection(60_000, true, None);
    let mut cap = Capture::default();
    let mut expected = Vec::new();
    let mut drained = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];

    for step in 0..8192u32 {
        let payload = [(step & 0xff) as u8; 64];
        let pkt = build_tcp_packet(
            s.remote,
            s.local,
            s.peer_seq,
            s.client_seq,
            FLAG_ACK,
            &payload,
        );
        let stack_for_thread = s.stack.clone();
        let (consumed, a, d, r) = std::thread::spawn(move || {
            let mut tcp = stack_for_thread.lock().unwrap();
            count_thread_allocs(|| tcp.try_inline_packet(&pkt))
        })
        .join()
        .unwrap();
        assert_eq!((a, d, r), (0, 0, 0));
        if consumed {
            expected.extend_from_slice(&payload);
            s.peer_seq = s.peer_seq.wrapping_add(payload.len() as u32);
            let _enter = s.rt.enter();
            s.stack.lock().unwrap().poll(&mut cap);
            cap.packets.clear();
        } else {
            break;
        }
    }

    let wb_payload = vec![0xab; 1200];
    let wb_pkt = build_tcp_packet(
        s.remote,
        s.local,
        s.peer_seq,
        s.client_seq,
        FLAG_ACK,
        &wb_payload,
    );
    let wb_copy = wb_pkt.clone();
    let stack_for_thread = s.stack.clone();
    let (consumed, a, d, r) = std::thread::spawn(move || {
        let mut tcp = stack_for_thread.lock().unwrap();
        count_thread_allocs(|| tcp.try_inline_packet(&wb_copy))
    })
    .join()
    .unwrap();
    assert!(!consumed, "full socket must reject via zero-write fallback");
    assert_eq!((a, d, r), (0, 0, 0));

    fn drain_until(
        s: &mut Setup,
        cap: &mut Capture,
        buf: &mut [u8],
        drained: &mut Vec<u8>,
        target: usize,
    ) {
        s.peer_sock.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while drained.len() < target && std::time::Instant::now() < deadline {
            {
                let _enter = s.rt.enter();
                s.stack.lock().unwrap().poll(cap);
                cap.packets.clear();
            }
            match s.peer_sock.read(buf) {
                Ok(0) => break,
                Ok(n) => drained.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("unexpected read err: {e}"),
            }
        }
        s.peer_sock.set_nonblocking(false).unwrap();
    }

    drain_until(&mut s, &mut cap, &mut buf, &mut drained, expected.len());
    assert_eq!(drained, expected);

    let wb_view = parse_ip(&wb_pkt).unwrap();
    {
        let _enter = s.rt.enter();
        let mut tcp = s.stack.lock().unwrap();
        tcp.input(wb_view.src, wb_view.dst, wb_view.l4, &mut cap, |_, _| {
            Admit::Reject
        });
        tcp.poll(&mut cap);
    }
    expected.extend_from_slice(&wb_payload);
    s.peer_seq = s.peer_seq.wrapping_add(wb_payload.len() as u32);
    drain_until(&mut s, &mut cap, &mut buf, &mut drained, expected.len());
    assert_eq!(drained, expected);

    for step in 0..8192u32 {
        let payload = [((step & 0xff) as u8); 64];
        let pkt = build_tcp_packet(
            s.remote,
            s.local,
            s.peer_seq,
            s.client_seq,
            FLAG_ACK,
            &payload,
        );
        let stack_for_thread = s.stack.clone();
        let (consumed, a, d, r) = std::thread::spawn(move || {
            let mut tcp = stack_for_thread.lock().unwrap();
            count_thread_allocs(|| tcp.try_inline_packet(&pkt))
        })
        .join()
        .unwrap();
        assert_eq!((a, d, r), (0, 0, 0));
        if consumed {
            expected.extend_from_slice(&payload);
            s.peer_seq = s.peer_seq.wrapping_add(payload.len() as u32);
            let _enter = s.rt.enter();
            s.stack.lock().unwrap().poll(&mut cap);
            cap.packets.clear();
        } else {
            break;
        }
    }

    let mut payload_p = vec![0u8; 50_000];
    for (i, b) in payload_p.iter_mut().enumerate() {
        *b = ((i * 7 + 3) & 0xff) as u8;
    }
    let mut partial_prefix_read = 0usize;
    let mut chunk = [0u8; 4096];
    let mut saw_partial = false;
    for _ in 0..64 {
        let n = s.peer_sock.read(&mut chunk).unwrap();
        drained.extend_from_slice(&chunk[..n]);
        std::thread::sleep(Duration::from_millis(2));
        {
            let _enter = s.rt.enter();
            s.stack.lock().unwrap().poll(&mut cap);
            cap.packets.clear();
        }
        let pkt = build_tcp_packet(
            s.remote,
            s.local,
            s.peer_seq,
            s.client_seq,
            FLAG_ACK,
            &payload_p,
        );
        let stack_for_thread = s.stack.clone();
        let (consumed, a, d, r) = std::thread::spawn(move || {
            let mut tcp = stack_for_thread.lock().unwrap();
            count_thread_allocs(|| tcp.try_inline_packet(&pkt))
        })
        .join()
        .unwrap();
        assert_eq!((a, d, r), (0, 0, 0));
        if consumed {
            s.peer_sock.set_nonblocking(true).unwrap();
            let read_deadline = std::time::Instant::now() + Duration::from_millis(20);
            loop {
                match s.peer_sock.read(&mut buf) {
                    Ok(0) => break,
                    Ok(k) => drained.extend_from_slice(&buf[..k]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= read_deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("unexpected read err: {e}"),
                }
            }
            s.peer_sock.set_nonblocking(false).unwrap();
            let written_now = drained.len().saturating_sub(expected.len());
            partial_prefix_read = written_now;
            saw_partial = written_now > 0 && written_now < payload_p.len();
            break;
        }
    }
    assert!(
        saw_partial && partial_prefix_read > 0 && partial_prefix_read < payload_p.len(),
        "expected strict positive partial write 0 < {partial_prefix_read} < {}",
        payload_p.len()
    );
    assert_eq!(
        &drained[expected.len()..],
        &payload_p[..partial_prefix_read]
    );

    cap.packets.clear();
    {
        let _enter = s.rt.enter();
        s.stack.lock().unwrap().poll(&mut cap);
    }
    let expected_ack = s.peer_seq.wrapping_add(payload_p.len() as u32);
    let ack_seg = cap
        .packets
        .iter()
        .filter_map(|raw| parse_tcp(parse_ip(raw).ok()?.l4).ok())
        .find(|seg| seg.has(FLAG_ACK) && seg.ack == expected_ack)
        .expect("driver commit must ACK full segment seq");
    assert!(ack_seg.window > 0, "ACK must advertise positive window");
    expected.extend_from_slice(&payload_p);
    s.peer_seq = expected_ack;
    drain_until(&mut s, &mut cap, &mut buf, &mut drained, expected.len());
    assert_eq!(drained, expected);

    let moved_before = s.handle.as_ref().unwrap().moved().0;
    let drop_pkt = build_tcp_packet(
        s.remote,
        s.local,
        s.peer_seq,
        s.client_seq,
        FLAG_ACK,
        b"after-drop",
    );
    let stack_for_thread = s.stack.clone();
    let consumed = std::thread::spawn(move || {
        stack_for_thread
            .lock()
            .unwrap()
            .try_inline_packet(&drop_pkt)
    })
    .join()
    .unwrap();
    assert!(consumed);
    // Drop ONLY NetStream while keeping Handle alive: full inline write leaves zero unread tail,
    // so driver must credit the delivered bytes to moved() without emitting a spurious RST.
    s.stream.take();
    cap.packets.clear();
    {
        let _enter = s.rt.enter();
        s.stack.lock().unwrap().poll(&mut cap);
    }
    assert_eq!(
        s.handle.as_ref().unwrap().moved().0,
        moved_before + b"after-drop".len() as u64
    );
    let saw_rst = cap
        .packets
        .iter()
        .filter_map(|raw| parse_tcp(parse_ip(raw).ok()?.l4).ok())
        .any(|seg| seg.has(FLAG_RST));
    assert!(
        !saw_rst,
        "full inline write followed by stream drop has no unread tail and must not RST"
    );
}
