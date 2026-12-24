#![allow(
    unsafe_code,
    reason = "counting GlobalAlloc for production Bridge::readable zero-allocation proof"
)]
#![allow(clippy::unwrap_used, reason = "test setup and assertions")]
#![allow(
    clippy::disallowed_methods,
    reason = "loopback sockets in inline RX tests"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream as StdTcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::sync::lock;
use concord_common::{OwnedTcp, Stream as _, Tasks};
use concord_netstack::wire::{
    FLAG_ACK, FLAG_SYN, L4Checksum, TcpHeader, TcpOptions, emit_tcp, parse_ip, parse_tcp,
};
use concord_proxy::stack::Congestion;
use concord_tsnet::{Host, rx_ring_testing};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::attempt::NodeSlot;
use crate::inbox::RingRx;
use crate::launch::tests::{MockNode, MockState};
use crate::launch::{ActiveStack, ManagedNode};
use crate::tunnel::Bridge;
use crate::tunnel::tests::test_start_fixture;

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

fn capture_node(sent: Arc<Mutex<Vec<Vec<u8>>>>) -> Arc<NodeSlot> {
    let state = Arc::new(MockState::default());
    state.no_rx.store(true, std::sync::atomic::Ordering::SeqCst);
    *lock(&state.on_send) = Some(Box::new(move |pkt| {
        lock(&sent).push(pkt.to_vec());
    }));
    NodeSlot::new_for_test(ManagedNode::Mock(MockNode {
        state,
        rx_taken: false,
    }))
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

async fn wait_for_packet(sent: &Arc<Mutex<Vec<Vec<u8>>>>, pred: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(pkt) = {
            let mut guard = lock(sent);
            guard
                .iter()
                .position(|p| pred(p))
                .map(|idx| guard.remove(idx))
        } {
            return pkt;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for expected outbound packet"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn production_bridge_readable_ring_rx_zero_alloc_and_fallback() {
    let tasks = Tasks::current(Default::default(), Default::default());
    let (start, _slot, _attempt, node_tasks) =
        test_start_fixture("inline-alloc-test", PathBuf::new(), &tasks);
    let (bridge, _desired) = Bridge::new(start, &node_tasks);

    // First detached callback on a fresh foreign thread must allocate 0/0/0.
    let b0 = bridge.clone();
    let ((), a0, d0, r0) = std::thread::spawn(move || count_thread_allocs(|| b0.readable()))
        .join()
        .unwrap();
    assert_eq!((a0, d0, r0), (0, 0, 0));

    let (ring, mut prod) = rx_ring_testing::new_pair();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let node = capture_node(sent.clone());
    let launch_stop = CancellationToken::new();
    let local_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2));
    let remote = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)), 8080);

    let active = ActiveStack::wire(
        bridge.clone(),
        node,
        Box::new(RingRx::new(ring, bridge.readable_wake())),
        vec![local_ip],
        &tasks,
        &launch_stop,
    );
    let tunnel = active.tunnel().clone();

    let mut conn = tunnel.stack.connect_tcp(remote, Congestion::Cubic).unwrap();
    let syn_raw = wait_for_packet(&sent, |pkt| {
        parse_ip(pkt)
            .ok()
            .and_then(|v| parse_tcp(v.l4).ok())
            .is_some_and(|s| s.has(FLAG_SYN))
    })
    .await;
    let syn_view = parse_ip(&syn_raw).unwrap();
    let syn_seg = parse_tcp(syn_view.l4).unwrap();
    let local = SocketAddr::new(syn_view.src, syn_seg.src_port);
    let client_seq = syn_seg.seq.wrapping_add(1);
    let peer_iss = 20_000u32;

    let syn_ack = build_tcp_packet(
        remote,
        local,
        peer_iss,
        client_seq,
        FLAG_SYN | FLAG_ACK,
        &[],
    );
    assert!(prod.try_push(&[&syn_ack], || bridge.readable()));
    bridge.readable();
    let _ack_raw = wait_for_packet(&sent, |pkt| {
        parse_ip(pkt)
            .ok()
            .and_then(|v| parse_tcp(v.l4).ok())
            .is_some_and(|s| s.has(FLAG_ACK) && !s.has(FLAG_SYN))
    })
    .await;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let app_std = StdTcpStream::connect(addr).unwrap();
    let (mut peer_sock, _) = listener.accept().unwrap();
    app_std.set_nonblocking(true).unwrap();
    peer_sock
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut owned = Some(OwnedTcp::new(TcpStream::from_std(app_std).unwrap(), None));
    let _handle = conn.direct().unwrap().attach_owned(&mut owned).unwrap();
    // Let the current_thread driver activate attachment and park before the callback runs.
    tokio::time::sleep(Duration::from_millis(20)).await;
    sent.lock().unwrap().clear();

    let mut peer_seq = peer_iss.wrapping_add(1);

    // Single-packet RR on current_thread: driver is frozen while the foreign thread runs
    // Bridge::readable(), so advancing head and delivering bytes BEFORE yielding proves inline
    // execution rather than concurrent driver drain.
    let rr_payload = b"rr-prod-path-ok";
    let rr_pkt = build_tcp_packet(remote, local, peer_seq, client_seq, FLAG_ACK, rr_payload);
    let head_before = prod.head();
    assert!(prod.try_push(&[&rr_pkt], || {}));
    let b1 = bridge.clone();
    let ((), a1, d1, r1) = std::thread::spawn(move || count_thread_allocs(|| b1.readable()))
        .join()
        .unwrap();
    assert_eq!((a1, d1, r1), (0, 0, 0));

    let expected_after_rr = peer_seq.wrapping_add(rr_payload.len() as u32);
    if concord_netstack::INLINE_RX_SUPPORTED {
        assert_eq!(
            prod.head(),
            head_before.wrapping_add(1),
            "inline callback must advance ring head by 1 before driver runs"
        );
        let mut got = vec![0u8; rr_payload.len()];
        peer_sock.read_exact(&mut got).unwrap();
        assert_eq!(got, rr_payload);
        assert!(
            sent.lock().unwrap().is_empty(),
            "driver must not have sent ACK before being released"
        );
    } else {
        assert_eq!(
            prod.head(),
            head_before,
            "non-Linux/Android must decline inline RX before touching socket"
        );
        peer_sock.set_nonblocking(true).unwrap();
        let mut probe = [0u8; 16];
        assert_eq!(
            peer_sock.read(&mut probe).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        peer_sock.set_nonblocking(false).unwrap();
    }

    // Release driver: commits Pending (or drains ring on non-Linux) and sends ACK with window.
    let ack_after_rr = wait_for_packet(&sent, |pkt| {
        parse_ip(pkt)
            .ok()
            .and_then(|v| parse_tcp(v.l4).ok())
            .is_some_and(|s| s.has(FLAG_ACK) && s.ack == expected_after_rr)
    })
    .await;
    let ack_seg = parse_tcp(parse_ip(&ack_after_rr).unwrap().l4).unwrap();
    assert_eq!(ack_seg.ack, expected_after_rr);
    assert!(ack_seg.window > 0);
    if !concord_netstack::INLINE_RX_SUPPORTED {
        let mut got = vec![0u8; rr_payload.len()];
        peer_sock.read_exact(&mut got).unwrap();
        assert_eq!(got, rr_payload);
    }
    peer_seq = expected_after_rr;
    sent.lock().unwrap().clear();

    // Multi-packet batch (> 1) must decline on foreign thread (0 head advance, 0 bytes written,
    // 0/0/0 allocs) BEFORE driver runs, then driver drains and ACKs both packets.
    let b_p1 = build_tcp_packet(remote, local, peer_seq, client_seq, FLAG_ACK, b"batch-1:");
    let b_p2 = build_tcp_packet(
        remote,
        local,
        peer_seq.wrapping_add(8),
        client_seq,
        FLAG_ACK,
        b"batch-2!",
    );
    let head_before_batch = prod.head();
    assert!(prod.try_push(&[&b_p1, &b_p2], || {}));
    let b2 = bridge.clone();
    let ((), a2, d2, r2) = std::thread::spawn(move || count_thread_allocs(|| b2.readable()))
        .join()
        .unwrap();
    assert_eq!((a2, d2, r2), (0, 0, 0));
    assert_eq!(
        prod.head(),
        head_before_batch,
        "multi-packet batch must not advance head on callback thread before driver runs"
    );
    peer_sock.set_nonblocking(true).unwrap();
    let mut probe = [0u8; 16];
    assert_eq!(
        peer_sock.read(&mut probe).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    peer_sock.set_nonblocking(false).unwrap();

    let expected_after_batch = peer_seq.wrapping_add(16);
    let ack_after_batch = wait_for_packet(&sent, |pkt| {
        parse_ip(pkt)
            .ok()
            .and_then(|v| parse_tcp(v.l4).ok())
            .is_some_and(|s| s.has(FLAG_ACK) && s.ack == expected_after_batch)
    })
    .await;
    let batch_ack_seg = parse_tcp(parse_ip(&ack_after_batch).unwrap().l4).unwrap();
    assert!(batch_ack_seg.window > 0);
    let mut batch_got = [0u8; 16];
    peer_sock.read_exact(&mut batch_got).unwrap();
    assert_eq!(&batch_got, b"batch-1:batch-2!");
    peer_seq = expected_after_batch;

    // After production teardown() returns, DirectRx is closed/returned and late callback is 0/0/0.
    assert!(active.teardown(Duration::from_secs(2)).await.is_some());

    let late_pkt = build_tcp_packet(remote, local, peer_seq, client_seq, FLAG_ACK, b"late");
    assert!(!prod.try_push(&[&late_pkt], || {}));
    let b3 = bridge.clone();
    let ((), a3, d3, r3) = std::thread::spawn(move || count_thread_allocs(|| b3.readable()))
        .join()
        .unwrap();
    assert_eq!((a3, d3, r3), (0, 0, 0));
}
