use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use concord_common::serve::InboundCx;
use concord_common::{
    Address, BoxStream, FlowHandler, FlowMeta, Tasks, UdpFlow, UdpPayload, UdpReply,
};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use quinn_proto::ConnectionId;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub(super) mod alloc;

use super::forwarder::{
    AUTH_CAPTURE_TTL, FALLBACK_QUEUE, FORWARD_IDLE_TIMEOUT, JlsForwarder, LOCAL_CID_LEN,
    MAX_CAPTURE_BYTES, MAX_TABLE_ENTRIES, MAX_TABLE_ENTRIES_PER_CLIENT, MIN_QUIC_INITIAL_LEN,
    QUIC_V1_BYTES, UpstreamTarget,
};
use super::socket::{JlsUdpSocket, UdpRateLimiter};
use super::state::{FlowPath, IncomingAction};
use crate::util::lock;

trait IncomingActionExt {
    fn deliver(self) -> bool;
}

impl IncomingActionExt for IncomingAction {
    fn deliver(self) -> bool {
        !matches!(self, Self::Drop)
    }
}

const UPSTREAM_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 10);
const UPSTREAM_PORT: u16 = 443;

#[derive(Default)]
struct MockRawState {
    sent: Vec<(SocketAddr, Vec<u8>)>,
    sources: Vec<Option<IpAddr>>,
    recv_queue: VecDeque<Vec<(Vec<u8>, RecvMeta)>>,
    fail_send_for: HashSet<SocketAddr>,
}

struct MockRawSocket {
    local: SocketAddr,
    segments: usize,
    state: Mutex<MockRawState>,
}

impl MockRawSocket {
    fn new(segments: usize) -> Arc<Self> {
        Arc::new(Self {
            local: SocketAddr::from((Ipv4Addr::LOCALHOST, 14_433)),
            segments,
            state: Mutex::default(),
        })
    }

    fn push_recv(&self, data: Vec<u8>, meta: RecvMeta) {
        lock(&self.state).recv_queue.push_back(vec![(data, meta)]);
    }

    fn push_recv_batch(&self, batch: Vec<(Vec<u8>, RecvMeta)>) {
        lock(&self.state).recv_queue.push_back(batch);
    }

    fn fail_send_for(&self, peer: SocketAddr) {
        lock(&self.state).fail_send_for.insert(peer);
    }

    fn clear_fail_send_for(&self, peer: SocketAddr) {
        lock(&self.state).fail_send_for.remove(&peer);
    }

    fn sources(&self) -> Vec<Option<IpAddr>> {
        lock(&self.state).sources.clone()
    }

    fn sent(&self) -> Vec<(SocketAddr, Vec<u8>)> {
        lock(&self.state).sent.clone()
    }
}

impl std::fmt::Debug for MockRawSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockRawSocket").finish()
    }
}

struct AlwaysWritable;

impl std::fmt::Debug for AlwaysWritable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlwaysWritable").finish()
    }
}

impl UdpPoller for AlwaysWritable {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncUdpSocket for MockRawSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(AlwaysWritable)
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        let mut st = lock(&self.state);
        if st.fail_send_for.contains(&transmit.destination) {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        st.sources.push(transmit.src_ip);
        st.sent
            .push((transmit.destination, transmit.contents.to_vec()));
        Ok(())
    }

    fn poll_recv(
        &self,
        _cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut st = lock(&self.state);
        let Some(batch) = st.recv_queue.pop_front() else {
            return Poll::Pending;
        };
        let n = batch.len().min(bufs.len()).min(meta.len());
        for (i, (data, m)) in batch.into_iter().take(n).enumerate() {
            bufs[i][..data.len()].copy_from_slice(&data);
            meta[i] = m;
        }
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    fn max_transmit_segments(&self) -> usize {
        self.segments
    }

    fn max_receive_segments(&self) -> usize {
        self.segments
    }

    fn may_fragment(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct MockFlowState {
    received: Vec<(SocketAddr, Vec<u8>)>,
    replies_by_peer: HashMap<SocketAddr, Arc<dyn UdpReply>>,
}

struct MockHandler {
    state: Mutex<MockFlowState>,
    notify: Notify,
}

impl MockHandler {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            notify: Notify::new(),
        })
    }

    fn received_count(&self) -> usize {
        lock(&self.state).received.len()
    }

    fn reply_for(&self, peer: SocketAddr) -> Option<Arc<dyn UdpReply>> {
        lock(&self.state).replies_by_peer.get(&peer).cloned()
    }
}

impl FlowHandler for MockHandler {
    fn handle_tcp(&self, _meta: FlowMeta, _stream: BoxStream) {}

    fn handle_udp(&self, flow: UdpFlow<'_>, payload: UdpPayload<'_>, reply: &Arc<dyn UdpReply>) {
        let mut st = lock(&self.state);
        st.received.push((flow.src, payload.as_slice().to_vec()));
        st.replies_by_peer.insert(flow.src, reply.clone());
        drop(st);
        self.notify.notify_waiters();
    }
}

/// Delivery on a socket that reports no destination address.
trait OnIncoming {
    fn on_incoming(&self, peer: SocketAddr, data: &[u8]) -> IncomingAction;
}

impl OnIncoming for Arc<JlsForwarder> {
    fn on_incoming(&self, peer: SocketAddr, data: &[u8]) -> IncomingAction {
        self.receive(FlowPath { peer, local: None }, data)
    }
}

fn make_forwarder(
    segments: usize,
) -> (
    Arc<JlsForwarder>,
    Arc<MockRawSocket>,
    Arc<MockHandler>,
    CancellationToken,
) {
    make_forwarder_with_rate_limit(segments, 0)
}

fn make_forwarder_with_rate_limit(
    segments: usize,
    rate_limit: u64,
) -> (
    Arc<JlsForwarder>,
    Arc<MockRawSocket>,
    Arc<MockHandler>,
    CancellationToken,
) {
    let raw = MockRawSocket::new(segments);
    let raw_dyn: Arc<dyn AsyncUdpSocket> = raw.clone();
    let handler = MockHandler::new();
    let tracker = TaskTracker::new();
    let stop = CancellationToken::new();
    let cx = Arc::new(InboundCx {
        name: Arc::from("sq"),
        handler: handler.clone(),
        special: None,
        tasks: Tasks::current(tracker, stop.clone()),
    });
    let upstream = UpstreamTarget {
        addr: format!("{UPSTREAM_IP}:{UPSTREAM_PORT}"),
        proxy: None,
        rate_limit,
    };
    let fwd = JlsForwarder::new(&raw_dyn, upstream, cx, stop.clone());
    (fwd, raw, handler, stop)
}

async fn close_fallback_via_send_error(
    fwd: &JlsForwarder,
    raw: &MockRawSocket,
    handler: &MockHandler,
    peer: SocketAddr,
) {
    while handler.reply_for(peer).is_none() {
        tokio::task::yield_now().await;
    }
    raw.fail_send_for(peer);
    let reply = handler.reply_for(peer).expect("reply sink registered");
    let real_up = Address::Socket(SocketAddr::from((UPSTREAM_IP, UPSTREAM_PORT)));
    let _ = std::future::poll_fn(|cx| reply.poll_write_back(cx, b"CLOSE", &real_up)).await;
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert!(!fwd.has_fallback(peer), "a failed relay is reclaimed");
    raw.clear_fail_send_for(peer);
}

fn v1_initial(dcid: &[u8]) -> Vec<u8> {
    let mut pkt = vec![0u8; MIN_QUIC_INITIAL_LEN];
    pkt[0] = 0xc3;
    pkt[1..5].copy_from_slice(&QUIC_V1_BYTES);
    pkt[5] = dcid.len() as u8;
    pkt[6..6 + dcid.len()].copy_from_slice(dcid);
    pkt
}

fn v1_initial_with_scid(dcid: &[u8], scid: &[u8]) -> Vec<u8> {
    let mut pkt = v1_initial(dcid);
    let scid_off = 6 + dcid.len();
    pkt[scid_off] = scid.len() as u8;
    pkt[scid_off + 1..scid_off + 1 + scid.len()].copy_from_slice(scid);
    pkt
}

fn long_header_with_scid(dcid: &[u8], scid: &[u8; LOCAL_CID_LEN]) -> Vec<u8> {
    let mut pkt = vec![0xc3, 0, 0, 0, 1, dcid.len() as u8];
    pkt.extend_from_slice(dcid);
    pkt.push(LOCAL_CID_LEN as u8);
    pkt.extend_from_slice(scid);
    pkt.extend_from_slice(&[0u8; 32]);
    pkt
}

fn short_header(dcid: &[u8; LOCAL_CID_LEN]) -> Vec<u8> {
    let mut pkt = vec![0x43];
    pkt.extend_from_slice(dcid);
    pkt.extend_from_slice(&[0xaa; 32]);
    pkt
}

#[tokio::test(start_paused = true)]
async fn quic_v1_initial_classifier_accepts_only_valid_v1_initials() {
    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 9), 40_009));
    let valid = v1_initial(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(fwd.on_incoming(peer, &valid).deliver());
    assert_eq!(fwd.authenticating_count(), 1);

    let mut v2 = v1_initial(&[2; 8]);
    v2[1..5].copy_from_slice(&0x6b33_43cfu32.to_be_bytes());
    let mut greased = v1_initial(&[3; 8]);
    greased[0] = 0x80;
    let mut short_dcid = v1_initial(&[4; 8]);
    short_dcid[5] = 4;
    let mut client_vn = v1_initial(&[5; 8]);
    client_vn[1..5].copy_from_slice(&0u32.to_be_bytes());
    let mut v1_handshake = v1_initial(&[6; 8]);
    v1_handshake[0] = 0xe3;
    let mut long_dcid_v2 = vec![0xc3, 0x6b, 0x33, 0x43, 0xcf, 21];
    long_dcid_v2.extend_from_slice(&[0x77; 21]);
    long_dcid_v2.push(4);
    long_dcid_v2.extend_from_slice(&[0x88; 4]);
    long_dcid_v2.resize(MIN_QUIC_INITIAL_LEN, 0);

    // Packets relayed to the upstream (unsupported version, greased Fixed Bit,
    // short-DCID v1 Initial per `server.go:704-709`, short-header).
    for (idx, pkt) in [
        v2.as_slice(),
        greased.as_slice(),
        short_dcid.as_slice(),
        b"hello world".as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let p = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 10 + idx as u8), 40_010));
        assert!(!fwd.on_incoming(p, pkt).deliver());
        assert!(
            fwd.has_probe(p),
            "expected packet #{idx} to open a probe flow"
        );
    }
    assert_eq!(fwd.probe_count(), 4);

    // Packets silently dropped without a flow (`transport.go:608`, `server.go:426-567`).
    for (idx, pkt) in [
        &valid[..1199],
        client_vn.as_slice(),
        v1_handshake.as_slice(),
        long_dcid_v2.as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let p = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 20 + idx as u8), 40_020));
        assert!(!fwd.on_incoming(p, pkt).deliver());
        assert!(
            !fwd.has_probe(p),
            "expected packet #{idx} to be dropped silently without a flow"
        );
    }
    assert_eq!(fwd.probe_count(), 4);
    assert_eq!(fwd.authenticating_count(), 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn auth_handle_drop_releases_cid_and_prevents_leak_and_multi_conn_same_tuple_stays_isolated()
{
    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 1), 40_000));
    let dcid1 = [0x11; 8];
    let scid1 = [0xa1; LOCAL_CID_LEN];
    let dcid2 = [0x22; 8];
    let scid2 = [0xa2; LOCAL_CID_LEN];

    assert!(fwd.on_incoming(peer, &v1_initial(&dcid1)).deliver());
    assert!(fwd.on_incoming(peer, &v1_initial(&dcid2)).deliver());
    assert_eq!(fwd.authenticating_count(), 2);

    // Pre-authentication output is blocked for both SCIDs.
    assert!(!fwd.allow_outgoing(&long_header_with_scid(&dcid1, &scid1)));
    assert!(!fwd.allow_outgoing(&long_header_with_scid(&dcid2, &scid2)));

    let claim1 = fwd
        .claim_capture(peer, ConnectionId::new(&dcid1), ConnectionId::new(&[]))
        .unwrap();
    let handle1 = fwd.authenticate_claimed(claim1, scid1).unwrap();
    let claim2 = fwd
        .claim_capture(peer, ConnectionId::new(&dcid2), ConnectionId::new(&[]))
        .unwrap();
    let handle2 = fwd.authenticate_claimed(claim2, scid2).unwrap();
    assert_eq!(fwd.authenticated_count(), 2);
    assert!(fwd.allow_outgoing(&long_header_with_scid(&dcid1, &scid1)));
    assert!(fwd.allow_outgoing(&long_header_with_scid(&dcid2, &scid2)));

    // Dropping conn 1 (handshake failure / timeout / close) revokes ONLY scid1; conn 2 stays live.
    drop(handle1);
    assert_eq!(fwd.authenticated_count(), 1);
    assert!(!fwd.allow_outgoing(&long_header_with_scid(&dcid1, &scid1)));
    assert!(fwd.allow_outgoing(&long_header_with_scid(&dcid2, &scid2)));

    // Dropping conn 2 leaves zero authenticated sessions.
    drop(handle2);
    assert_eq!(fwd.authenticated_count(), 0);
    assert!(!fwd.allow_outgoing(&long_header_with_scid(&dcid2, &scid2)));
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn nat_rebinding_routes_1rtt_packets_by_cid_and_never_forwards_upstream() {
    use quinn_proto::ConnectionIdGenerator;

    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let old_peer = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 41_000));
    let new_peer = SocketAddr::from((Ipv4Addr::new(198, 51, 100, 77), 55_555));
    let dcid = [0x33; 8];
    let scid = [0xb3; LOCAL_CID_LEN];

    // An extra CID quinn issues through NeedIdentifiers routes by its signature.
    let mut cid_gen = fwd.cid_generator();
    let extra_cid_raw = cid_gen.generate_cid();
    let extra_cid: [u8; LOCAL_CID_LEN] = extra_cid_raw[..].try_into().unwrap();

    assert!(fwd.on_incoming(old_peer, &v1_initial(&dcid)).deliver());
    let claim = fwd
        .claim_capture(old_peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    let _handle = fwd.authenticate_claimed(claim, scid).unwrap();

    // After NAT rebinding to a completely different IP:port, 1-RTT packets (including RFC 9287
    // greased fixed-bit = 0 and NeedIdentifiers extra CIDs) go to quinn, never to jls-upstream.
    let mut greased_1rtt = short_header(&scid);
    greased_1rtt[0] = 0x03;
    assert!(fwd.on_incoming(new_peer, &short_header(&scid)).deliver());
    assert!(fwd.on_incoming(new_peer, &greased_1rtt).deliver());
    assert!(
        fwd.on_incoming(new_peer, &short_header(&extra_cid))
            .deliver()
    );
    tokio::task::yield_now().await;
    assert_eq!((fwd.probe_count(), fwd.fallback_count()), (0, 0));
    assert_eq!(handler.received_count(), 0);
    assert!(fwd.allow_outgoing(&greased_1rtt));

    // Unknown CID from the new address is NOT delivered to quinn; it is relayed.
    assert!(
        !fwd.on_incoming(new_peer, &short_header(&[0x99; LOCAL_CID_LEN]))
            .deliver()
    );
    assert_eq!(fwd.probe_count(), 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn capture_and_flow_tables_hold_global_and_client_caps() {
    let client = |n: usize| IpAddr::V4(Ipv4Addr::new(10, 4, n as u8, 1));
    let full_table = MAX_TABLE_ENTRIES / MAX_TABLE_ENTRIES_PER_CLIENT;
    let peer = |n: usize, port: usize| SocketAddr::new(client(n), 41_000 + port as u16);
    let dcid = |idx: usize| {
        let mut dcid = [0u8; 8];
        dcid[..2].copy_from_slice(&(idx as u16).to_be_bytes());
        dcid
    };

    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    let admit = |n: usize, idx: usize| {
        fwd.on_incoming(peer(n, idx), &v1_initial(&dcid(idx)))
            .deliver()
    };
    for idx in 0..MAX_TABLE_ENTRIES_PER_CLIENT {
        assert!(admit(0, idx));
    }
    assert!(!admit(0, MAX_TABLE_ENTRIES), "per-client capture cap");
    assert!(
        fwd.has_probe(peer(0, MAX_TABLE_ENTRIES)),
        "a declined Initial is still relayed"
    );
    for idx in MAX_TABLE_ENTRIES_PER_CLIENT..MAX_TABLE_ENTRIES {
        assert!(admit(idx / MAX_TABLE_ENTRIES_PER_CLIENT, idx));
    }
    assert!(
        !admit(full_table, MAX_TABLE_ENTRIES + 1),
        "global capture cap"
    );
    assert_eq!(fwd.authenticating_count(), MAX_TABLE_ENTRIES);

    let (flows, _r2, _h2, stop2) = make_forwarder(1);
    let probe = |n: usize, port: usize| {
        let _ = flows.on_incoming(peer(n, port), b"STRANGER");
        flows.has_probe(peer(n, port))
    };
    for port in 0..MAX_TABLE_ENTRIES_PER_CLIENT {
        assert!(probe(0, port));
    }
    assert!(!probe(0, MAX_TABLE_ENTRIES), "per-client flow cap");
    for idx in MAX_TABLE_ENTRIES_PER_CLIENT..MAX_TABLE_ENTRIES {
        assert!(probe(idx / MAX_TABLE_ENTRIES_PER_CLIENT, idx));
    }
    assert!(!probe(full_table, MAX_TABLE_ENTRIES + 1), "global flow cap");

    // A failed capture is held to the same flow table.
    let late = peer(full_table, 2);
    assert!(flows.on_incoming(late, &v1_initial(&dcid(7))).deliver());
    let claim = flows
        .claim_capture(late, ConnectionId::new(&dcid(7)), ConnectionId::new(&[]))
        .unwrap();
    flows.fallback_claimed(claim);
    assert_eq!(
        (flows.authenticating_count(), flows.fallback_count()),
        (0, 0)
    );
    assert_eq!(flows.probe_count(), MAX_TABLE_ENTRIES);
    stop.cancel();
    stop2.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_probe_flow_leaves_a_new_initial_to_the_capture_table() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 5, 0, 1), 41_000));
    let dcid = [0x15; 8];
    assert!(!fwd.on_incoming(peer, b"STRANGER").deliver());
    assert!(fwd.has_probe(peer));
    assert!(fwd.on_incoming(peer, &v1_initial(&dcid)).deliver());

    // Once that capture fails, the flow takes the peer's next Initial too.
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    fwd.fallback_claimed(claim);
    assert!(fwd.has_fallback(peer));
    assert!(!fwd.on_incoming(peer, &v1_initial(&[0x16; 8])).deliver());
    assert_eq!(fwd.authenticating_count(), 0);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 3);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn capture_keeps_its_prefix_within_the_byte_cap_and_still_falls_back() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 10, 0, 1), 1001));
    let first = v1_initial(&[1; 8]);
    let mut filler = v1_initial(&[1; 8]);
    filler.resize(MAX_CAPTURE_BYTES - 2 * first.len(), 0);
    let mut too_big = first.clone();
    too_big.push(0);
    assert!(fwd.on_incoming(peer, &first).deliver());
    assert!(fwd.on_incoming(peer, &filler).deliver());
    for (pkt, why) in [
        (&too_big, "quinn still gets what the capture does not keep"),
        (&first, "a later packet that would fit is not kept either"),
    ] {
        assert!(fwd.on_incoming(peer, pkt).deliver(), "{why}");
    }
    assert_eq!(fwd.authenticating_bytes(), MAX_CAPTURE_BYTES);

    tokio::time::advance(AUTH_CAPTURE_TTL).await;
    fwd.sweep_expired(Instant::now());
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(fwd.has_fallback(peer));
    assert_eq!(handler.received_count(), 2);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_capture_replays_whole_over_a_backlogged_rate_limited_probe_flow() {
    let (fwd, _raw, handler, stop) = make_forwarder_with_rate_limit(1, 8);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 32, 0, 1), 6200));
    let dcid = [0x32; 8];
    for _ in 0..FALLBACK_QUEUE + 4 {
        assert!(!fwd.on_incoming(peer, b"STRANGER").deliver());
    }
    let initial = v1_initial(&dcid);
    assert!(fwd.on_incoming(peer, &initial).deliver());
    assert!(fwd.on_incoming(peer, &initial).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    fwd.fallback_claimed(claim);
    for _ in 0..256 {
        tokio::task::yield_now().await;
    }
    let received: Vec<_> = lock(&handler.state)
        .received
        .iter()
        .map(|(_, data)| data.len())
        .collect();
    assert_eq!(received.first(), Some(&b"STRANGER".len()));
    assert_eq!(
        received[received.len() - 2..],
        [initial.len(), initial.len()]
    );
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn every_capture_replays_behind_a_probe_packet_still_waiting() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 34, 0, 1), 6400));
    assert!(!fwd.on_incoming(peer, b"STRANGER").deliver());
    for i in 0..MAX_TABLE_ENTRIES_PER_CLIENT {
        assert!(fwd.on_incoming(peer, &v1_initial(&[i as u8; 8])).deliver());
    }
    fwd.sweep_expired(Instant::now() + AUTH_CAPTURE_TTL);
    for _ in 0..256 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1 + MAX_TABLE_ENTRIES_PER_CLIENT);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_full_probe_queue_still_takes_every_capture_whole() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 35, 0, 1), 6500));
    let single = |seq: usize| vec![0x01, seq as u8];
    for seq in 0..FALLBACK_QUEUE {
        assert!(!fwd.on_incoming(peer, &single(seq)).deliver());
    }
    let captures: Vec<_> = (0..MAX_TABLE_ENTRIES_PER_CLIENT)
        .map(|i| v1_initial(&[i as u8; 8]))
        .collect();
    for initial in &captures {
        assert!(fwd.on_incoming(peer, initial).deliver());
    }
    fwd.sweep_expired(Instant::now() + AUTH_CAPTURE_TTL);
    assert!(!fwd.on_incoming(peer, &single(FALLBACK_QUEUE)).deliver());
    for _ in 0..256 {
        tokio::task::yield_now().await;
    }
    let received: Vec<_> = lock(&handler.state)
        .received
        .iter()
        .map(|(_, data)| data.to_vec())
        .collect();
    assert_eq!(received.len(), FALLBACK_QUEUE + captures.len());
    assert_eq!(received.first(), Some(&single(0)));
    for sent in (0..FALLBACK_QUEUE).map(single).chain(captures) {
        assert_eq!(received.iter().filter(|got| **got == sent).count(), 1);
    }
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn every_flow_answers_from_the_address_its_stranger_reached() {
    let (fwd, raw, handler, stop) = make_forwarder(1);
    let sock = JlsUdpSocket::new(raw.clone(), fwd.clone());
    let upstream = Address::Socket(SocketAddr::from((UPSTREAM_IP, UPSTREAM_PORT)));
    let dcid = [0x33; 8];
    let mut other_version = v1_initial(&[0x34; 8]);
    other_version[4] = 2;
    let peer = SocketAddr::from((Ipv4Addr::new(10, 33, 0, 1), 6300));
    let captured = SocketAddr::from((Ipv4Addr::new(10, 33, 0, 2), 6301));
    let arrivals = [
        (peer, 1, b"SHORT".to_vec()),
        (peer, 2, b"SHORT".to_vec()),
        (
            SocketAddr::from((Ipv4Addr::new(10, 33, 0, 3), 6302)),
            3,
            other_version,
        ),
        (captured, 4, v1_initial(&dcid)),
    ];
    let mut expected = Vec::new();
    for (from, host, data) in arrivals {
        let local = IpAddr::from([192, 0, 2, host]);
        let before = handler.received_count();
        raw.push_recv(
            data.clone(),
            RecvMeta {
                addr: from,
                len: data.len(),
                stride: data.len(),
                ecn: None,
                dst_ip: Some(local),
            },
        );
        let mut storage = vec![0u8; 4096];
        let mut meta = [RecvMeta::default()];
        std::future::poll_fn(|cx| {
            let mut slices = [IoSliceMut::new(&mut storage)];
            let _ = sock.poll_recv(cx, &mut slices, &mut meta);
            Poll::Ready(())
        })
        .await;
        if from == captured {
            let claim = fwd
                .claim_capture(from, ConnectionId::new(&dcid), ConnectionId::new(&[]))
                .unwrap();
            fwd.fallback_claimed(claim);
        }
        while handler.received_count() == before {
            tokio::task::yield_now().await;
        }
        let reply = handler.reply_for(from).unwrap();
        std::future::poll_fn(|cx| reply.poll_write_back(cx, b"REPLY", &upstream))
            .await
            .unwrap();
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
        expected.push(Some(local));
        assert_eq!(raw.sources(), expected);
    }
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn flows_are_reclaimed_on_idle_timeout_and_on_a_failed_relay() {
    let (fwd, raw, handler, stop) = make_forwarder(1);
    let idle_peer = SocketAddr::from((Ipv4Addr::new(10, 30, 0, 1), 6000));
    let broken_peer = SocketAddr::from((Ipv4Addr::new(10, 30, 0, 2), 6001));
    let dcid = [0x50; 8];
    assert!(!fwd.on_incoming(idle_peer, b"STRANGER").deliver());
    assert!(fwd.on_incoming(broken_peer, &v1_initial(&dcid)).deliver());
    let claim = fwd
        .claim_capture(
            broken_peer,
            ConnectionId::new(&dcid),
            ConnectionId::new(&[]),
        )
        .unwrap();
    fwd.fallback_claimed(claim);

    close_fallback_via_send_error(&fwd, &raw, &handler, broken_peer).await;
    assert_eq!((fwd.probe_count(), fwd.fallback_count()), (1, 0));

    tokio::time::advance(FORWARD_IDLE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    assert_eq!((fwd.probe_count(), fwd.fallback_count()), (0, 0));
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn only_replies_from_the_upstream_reach_the_client() {
    let (fwd, raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 31, 0, 1), 6100));
    assert!(!fwd.on_incoming(peer, b"STRANGER").deliver());
    while handler.reply_for(peer).is_none() {
        tokio::task::yield_now().await;
    }
    let reply = handler.reply_for(peer).unwrap();
    let upstream = SocketAddr::from((UPSTREAM_IP, UPSTREAM_PORT));
    let third_party = SocketAddr::from((Ipv4Addr::new(10, 31, 0, 2), UPSTREAM_PORT));
    for (from, data) in [(third_party, b"SPOOF"), (upstream, b"REPLY")] {
        let from = Address::Socket(from);
        std::future::poll_fn(|cx| reply.poll_write_back(cx, data, &from))
            .await
            .unwrap();
    }
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    let sent: Vec<_> = raw.sent().into_iter().map(|t| t.1).collect();
    assert_eq!(sent, [b"REPLY".to_vec()]);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn auth_capture_ttl_sweeps_stale_capture_to_fallback_under_paused_clock() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 40, 0, 1), 7000));
    let dcid = [0x66; 8];

    assert!(fwd.on_incoming(peer, &v1_initial(&dcid)).deliver());
    assert_eq!(fwd.authenticating_count(), 1);
    assert_eq!(fwd.fallback_count(), 0);

    // Before AUTH_CAPTURE_TTL (5 s), capture remains authenticating.
    tokio::time::advance(AUTH_CAPTURE_TTL - Duration::from_secs(1)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fwd.authenticating_count(), 1);
    assert_eq!(fwd.fallback_count(), 0);

    // Past AUTH_CAPTURE_TTL, periodic background sweeper promotes it to fallback and replays packet.
    tokio::time::advance(Duration::from_secs(2)).await;
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fwd.authenticating_count(), 0);
    assert_eq!(fwd.fallback_count(), 1);
    assert_eq!(handler.received_count(), 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn gro_coalesced_batch_splits_by_stride_and_forwards_gso_capability() {
    let (fwd, raw, handler, stop) = make_forwarder(16);
    let raw_dyn: Arc<dyn AsyncUdpSocket> = raw.clone();
    let sock = JlsUdpSocket::new(raw_dyn, fwd.clone());
    assert_eq!(sock.max_transmit_segments(), 16);
    assert_eq!(sock.max_receive_segments(), 16);

    let peer = SocketAddr::from((Ipv4Addr::new(10, 50, 0, 1), 8000));
    let dcid = [0x77; 8];
    let scid = [0xd7; LOCAL_CID_LEN];
    assert!(fwd.on_incoming(peer, &v1_initial(&dcid)).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, scid).unwrap();

    // Case A: all 3 GRO segments belong to authenticated CID -> delivered intact zero-copy.
    let stride = 64usize;
    let mut authed_seg = vec![0x43; stride];
    authed_seg[1..1 + LOCAL_CID_LEN].copy_from_slice(&scid);
    let mut batch_a = Vec::with_capacity(stride * 3);
    for _ in 0..3 {
        batch_a.extend_from_slice(&authed_seg);
    }
    raw.push_recv(
        batch_a.clone(),
        RecvMeta {
            addr: peer,
            len: batch_a.len(),
            stride,
            ecn: None,
            dst_ip: None,
        },
    );
    let mut storage = [vec![0u8; 4096], vec![0u8; 4096]];
    let mut meta = [RecvMeta::default(); 2];
    let n = tokio::time::timeout(
        Duration::from_secs(1),
        std::future::poll_fn(|cx| {
            let [s0, s1] = &mut storage;
            let mut slices = [IoSliceMut::new(s0), IoSliceMut::new(s1)];
            sock.poll_recv(cx, &mut slices, &mut meta)
        }),
    )
    .await
    .expect("all-authenticated GRO batch must resolve immediately")
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(meta[0].len, stride * 3);
    assert_eq!(meta[0].stride, stride);
    assert_eq!(handler.received_count(), 0);

    // Case B: mixed GRO batch (authed, stranger, authed): the stranger is relayed, the rest move up.
    let stranger_seg = vec![0x01u8; stride];
    let mut batch_b = Vec::with_capacity(stride * 3);
    batch_b.extend_from_slice(&authed_seg);
    batch_b.extend_from_slice(&stranger_seg);
    batch_b.extend_from_slice(&authed_seg);
    raw.push_recv(
        batch_b.clone(),
        RecvMeta {
            addr: peer,
            len: batch_b.len(),
            stride,
            ecn: None,
            dst_ip: None,
        },
    );
    let n2 = tokio::time::timeout(
        Duration::from_secs(1),
        std::future::poll_fn(|cx| {
            let [s0, s1] = &mut storage;
            let mut slices = [IoSliceMut::new(s0), IoSliceMut::new(s1)];
            sock.poll_recv(cx, &mut slices, &mut meta)
        }),
    )
    .await
    .expect("mixed GRO batch must resolve immediately")
    .unwrap();
    assert_eq!(n2, 1);
    assert_eq!(meta[0].len, stride * 2);
    assert_eq!(meta[0].stride, stride);
    assert_eq!(
        storage[0][..stride * 2],
        [authed_seg.as_slice(), &authed_seg].concat()
    );
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn retained_segments_keep_receive_order_across_slots() {
    let (fwd, raw, _handler, stop) = make_forwarder(16);
    let socket = JlsUdpSocket::new(raw.clone(), fwd.clone());
    let peer = SocketAddr::from((Ipv4Addr::new(10, 50, 0, 2), 8000));
    let dcid = [0x78; 8];
    let scid = [0xd8; LOCAL_CID_LEN];
    assert!(fwd.on_incoming(peer, &v1_initial(&dcid)).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, scid).unwrap();

    let stride = 64usize;
    let authed = |tag: u8| {
        let mut seg = vec![0x43; stride];
        seg[1..1 + LOCAL_CID_LEN].copy_from_slice(&scid);
        seg[stride - 1] = tag;
        seg
    };
    let slot = |segments: &[Vec<u8>]| {
        let data = segments.concat();
        let meta = RecvMeta {
            addr: peer,
            len: data.len(),
            stride,
            ecn: None,
            dst_ip: None,
        };
        (data, meta)
    };
    raw.push_recv_batch(vec![
        slot(&[authed(1)]),
        slot(&[vec![0x01; stride], authed(2), vec![0x01; stride], authed(3)]),
        slot(&[vec![0x01; stride]]),
        slot(&[authed(4), authed(5)]),
    ]);

    let mut cx = Context::from_waker(std::task::Waker::noop());
    let mut storage: [Vec<u8>; 4] = std::array::from_fn(|_| vec![0u8; 4096]);
    let mut meta = [RecvMeta::default(); 4];
    let mut delivered = Vec::new();
    loop {
        let mut slices = storage.each_mut().map(|buf| IoSliceMut::new(buf));
        let Poll::Ready(Ok(count)) = socket.poll_recv(&mut cx, &mut slices, &mut meta) else {
            break;
        };
        for (buf, meta) in storage.iter().zip(&meta).take(count) {
            delivered.extend_from_slice(&buf[..meta.len]);
        }
    }
    assert_eq!(delivered, [1, 2, 3, 4, 5].map(authed).concat());
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn authenticated_subsequent_initial_to_server_scid_never_captures_or_leaks_to_upstream() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 60, 0, 1), 9001));
    let orig_dcid = [0x88; 8];
    let scid = [0xe8; LOCAL_CID_LEN];

    assert!(fwd.on_incoming(peer, &v1_initial(&orig_dcid)).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&orig_dcid), ConnectionId::new(&[]))
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, scid).unwrap();

    // Client's second flight (e.g. jls-quic-go coalesced Initial(ACK) + Handshake(ClientFinished))
    // addresses DCID = server's initial_scid and is padded to 1280 B.
    let mut second_flight = v1_initial(&scid);
    second_flight.resize(1280, 0xaa);
    assert!(fwd.on_incoming(peer, &second_flight).deliver());
    assert_eq!(fwd.authenticating_count(), 0);
    assert_eq!(fwd.fallback_count(), 0);

    // Advance paused clock past AUTH_CAPTURE_TTL (5 s): nothing swept, 0 upstream packets.
    tokio::time::advance(AUTH_CAPTURE_TTL + Duration::from_secs(2)).await;
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fwd.authenticating_count(), 0);
    assert_eq!(fwd.fallback_count(), 0);
    assert_eq!(handler.received_count(), 0);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn failed_initial_flood_never_evicts_authenticated_cid_from_quinn_routing() {
    use quinn_proto::ConnectionIdGenerator;

    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let authed_peer = SocketAddr::from((Ipv4Addr::new(10, 70, 0, 1), 40_000));
    let migrated_peer = SocketAddr::from((Ipv4Addr::new(198, 51, 100, 88), 51_234));
    let mut cid_gen = fwd.cid_generator();
    let orig_dcid = [0x91; 8];
    let initial_scid: [u8; LOCAL_CID_LEN] = cid_gen.generate_cid()[..].try_into().unwrap();
    let migrated_cid: [u8; LOCAL_CID_LEN] = cid_gen.generate_cid()[..].try_into().unwrap();

    assert!(
        fwd.on_incoming(authed_peer, &v1_initial(&orig_dcid))
            .deliver()
    );
    let claim = fwd
        .claim_capture(
            authed_peer,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&[]),
        )
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, initial_scid).unwrap();

    // Flood > 2048 failed unauthenticated Initials and simulate Endpoint::initial_close
    // generating a fresh CID on every failure.
    for i in 0..2500u32 {
        if i > 0 && i % 200 == 0 {
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let ip = IpAddr::V4(Ipv4Addr::new(
            10,
            71,
            ((i / 250) & 0xff) as u8,
            (i % 250 + 1) as u8,
        ));
        let mut dcid = [0u8; 8];
        dcid[..4].copy_from_slice(&i.to_be_bytes());
        let flood_peer = SocketAddr::new(ip, 10_000 + (i % 50_000) as u16);
        let _ = fwd.on_incoming(flood_peer, &v1_initial(&dcid)).deliver();
        let close_cid: [u8; LOCAL_CID_LEN] = cid_gen.generate_cid()[..].try_into().unwrap();
        // Unauthenticated initial_close must be blocked by allow_outgoing (never emitted).
        assert!(!fwd.allow_outgoing(&long_header_with_scid(&dcid, &close_cid)));
        if let Some(claim) =
            fwd.claim_capture(flood_peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        {
            fwd.fallback_claimed(claim);
        }
    }

    let upstream_before = handler.received_count();
    let probes_before = fwd.probe_count();

    // Authenticated connection's initial_scid AND migrated extra CID (including greased fixed bit)
    // must still route straight to quinn with 0 packets sent to jls-upstream.
    let mut greased = short_header(&migrated_cid);
    greased[0] = 0x03;
    assert!(
        fwd.on_incoming(migrated_peer, &short_header(&initial_scid))
            .deliver()
    );
    assert!(
        fwd.on_incoming(migrated_peer, &short_header(&migrated_cid))
            .deliver()
    );
    assert!(fwd.on_incoming(migrated_peer, &greased).deliver());
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fwd.probe_count(), probes_before);
    assert_eq!(handler.received_count(), upstream_before);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn fallback_queue_stays_bounded() {
    // FALLBACK_QUEUE (64): without yielding, initial packet + 64 queued fit; excess dropped.
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 80, 0, 1), 12_000));
    let dcid = [0x92; 8];
    assert!(fwd.on_incoming(peer, &v1_initial(&dcid)).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&dcid), ConnectionId::new(&[]))
        .unwrap();
    fwd.fallback_claimed(claim);
    assert_eq!(fwd.fallback_count(), 1);
    for seq in 0..(FALLBACK_QUEUE + 10) {
        let pkt = vec![0x01u8, (seq & 0xff) as u8, 0xaa, 0xbb];
        assert!(!fwd.on_incoming(peer, &pkt).deliver());
    }
    assert_eq!(fwd.probe_count(), 0, "a full queue still takes the packet");
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1 + FALLBACK_QUEUE);

    let path_peer = SocketAddr::from((Ipv4Addr::new(10, 80, 0, 2), 12_001));
    for _ in 0..(1 + FALLBACK_QUEUE + 10) {
        assert!(!fwd.on_incoming(path_peer, b"PATH").deliver());
    }
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        handler.received_count(),
        2 * (1 + FALLBACK_QUEUE),
        "a full probe queue must not open another flow"
    );
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn udp_rate_limiter_drops_over_burst_and_refills() {
    let start = Instant::now();
    // 16_000 bps = 2000 B/s; burst floor is 1452 B.
    let mut lim = UdpRateLimiter::at(16_000, start);
    assert!(lim.allow_at(1024, start));
    assert!(!lim.allow_at(1024, start));
    assert!(lim.allow_at(1024, start + Duration::from_millis(500)));

    let mut unlimited = UdpRateLimiter::at(0, start);
    assert!(unlimited.allow_at(65_535, start));
}

#[tokio::test(start_paused = true)]
async fn non_v1_long_header_with_authenticated_cid_is_dropped_and_vn_blocked() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let authed_peer = SocketAddr::from((Ipv4Addr::new(10, 90, 0, 1), 41_000));
    let prober = SocketAddr::from((Ipv4Addr::new(198, 51, 100, 77), 55_555));
    let orig_dcid = [0x95; 8];
    let scid = [0xe9; LOCAL_CID_LEN];

    assert!(
        fwd.on_incoming(authed_peer, &v1_initial(&orig_dcid))
            .deliver()
    );
    let claim = fwd
        .claim_capture(
            authed_peer,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&[]),
        )
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, scid).unwrap();

    // 1. Prober sends a >=1200 B QUIC v2 long-header targeting the authenticated initial_scid.
    // Must be silently dropped: never enters quinn (no VN), never forwarded to jls-upstream.
    let mut v2_probe = v1_initial(&scid);
    v2_probe[1..5].copy_from_slice(&0x6b33_43cfu32.to_be_bytes());
    assert!(!fwd.on_incoming(prober, &v2_probe).deliver());
    assert_eq!(fwd.probe_count(), 0);
    assert_eq!(fwd.fallback_count(), 0);

    // Version 0 long-header targeting initial_scid is also silently dropped.
    let mut v0_probe = v1_initial(&scid);
    v0_probe[1..5].copy_from_slice(&0u32.to_be_bytes());
    assert!(!fwd.on_incoming(prober, &v0_probe).deliver());
    assert_eq!(fwd.probe_count(), 0);
    assert_eq!(fwd.fallback_count(), 0);

    // Legitimate RFC 9287 greased QUIC v1 Handshake targeting initial_scid still reaches quinn.
    let mut greased_v1_hs = long_header_with_scid(&scid, &[0x11; LOCAL_CID_LEN]);
    greased_v1_hs[0] = 0xa3;
    assert!(fwd.on_incoming(authed_peer, &greased_v1_hs).deliver());

    // 2. Outgoing Version Negotiation (version == 0) and non-v1 long headers carrying initial_scid
    // are always blocked by allow_outgoing, while v1 long headers with initial_scid pass.
    let v1_out = long_header_with_scid(&orig_dcid, &scid);
    assert!(fwd.allow_outgoing(&v1_out));
    let mut vn_out = v1_out.clone();
    vn_out[1..5].copy_from_slice(&0u32.to_be_bytes());
    assert!(!fwd.allow_outgoing(&vn_out));
    let mut v2_out = v1_out;
    v2_out[1..5].copy_from_slice(&0x6b33_43cfu32.to_be_bytes());
    assert!(!fwd.allow_outgoing(&v2_out));
    // Complete v1 long header carrying authenticated initial_scid but DCID > 20 B must be rejected.
    let mut long_dcid_out = vec![0xc3];
    long_dcid_out.extend_from_slice(&QUIC_V1_BYTES);
    long_dcid_out.push(21);
    long_dcid_out.extend_from_slice(&[0xaa; 21]);
    long_dcid_out.push(LOCAL_CID_LEN as u8);
    long_dcid_out.extend_from_slice(&scid);
    assert!(
        !fwd.allow_outgoing(&long_dcid_out),
        "outgoing v1 long header with authenticated SCID and DCID > 20 B must be blocked"
    );

    // 3. Pre-auth authenticating flow: non-v1 or cleared-Fixed-Bit long-header with matching
    // orig_dcid must NOT enter quinn or capture; it is relayed instead.
    let pending_dcid = [0x96; 8];
    let pending_peer = SocketAddr::from((Ipv4Addr::new(10, 90, 0, 2), 42_000));
    assert!(
        fwd.on_incoming(pending_peer, &v1_initial(&pending_dcid))
            .deliver()
    );
    assert_eq!(fwd.authenticating_count(), 1);
    let captured_before = fwd.authenticating_bytes();

    let mut v2_pending = v1_initial(&pending_dcid);
    v2_pending[1..5].copy_from_slice(&0x6b33_43cfu32.to_be_bytes());
    assert!(!fwd.on_incoming(prober, &v2_pending).deliver());
    assert_eq!(fwd.authenticating_bytes(), captured_before);
    assert_eq!(fwd.probe_count(), 1);

    let prober2 = SocketAddr::from((Ipv4Addr::new(198, 51, 100, 78), 55_556));
    let mut greased_pending = v1_initial(&pending_dcid);
    greased_pending[0] = 0xa3;
    assert!(!fwd.on_incoming(prober2, &greased_pending).deliver());
    assert_eq!(fwd.authenticating_bytes(), captured_before);
    assert_eq!(fwd.probe_count(), 2);

    // Yield and confirm the v2/v0 probes to initial_scid produced 0 upstream packets
    // (only the 2 probes on pending_dcid reached the upstream handler).
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 2);
    stop.cancel();
}

pub(super) fn make_test_forwarder() -> (Arc<JlsForwarder>, CancellationToken) {
    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    (fwd, stop)
}

pub(super) fn client_tp(scid: &[u8]) -> Vec<u8> {
    let mut tp = vec![0x04, 0x01, 0x01, 0x0f, scid.len() as u8];
    tp.extend_from_slice(scid);
    tp
}

pub(super) fn build_jls_quic_ch(
    x25519_pub: &[u8],
    versions: &[u16],
    alpn: Option<&[u8]>,
    tp: &[u8],
    early_data: bool,
) -> Vec<u8> {
    let mut exts = Vec::new();
    let sni = b"sq.test";
    exts.extend_from_slice(&0u16.to_be_bytes());
    exts.extend_from_slice(&((5 + sni.len()) as u16).to_be_bytes());
    exts.extend_from_slice(&((3 + sni.len()) as u16).to_be_bytes());
    exts.push(0);
    exts.extend_from_slice(&(sni.len() as u16).to_be_bytes());
    exts.extend_from_slice(sni);
    exts.extend_from_slice(&[0, 10, 0, 4, 0, 2, 0x00, 0x1d]);
    exts.extend_from_slice(&[0, 13, 0, 4, 0, 2, 0x04, 0x03]);
    if let Some(proto) = alpn {
        let list_len = 1 + proto.len();
        exts.extend_from_slice(&16u16.to_be_bytes());
        exts.extend_from_slice(&((2 + list_len) as u16).to_be_bytes());
        exts.extend_from_slice(&(list_len as u16).to_be_bytes());
        exts.push(proto.len() as u8);
        exts.extend_from_slice(proto);
    }
    let vers_len = versions.len() * 2;
    exts.extend_from_slice(&43u16.to_be_bytes());
    exts.extend_from_slice(&((1 + vers_len) as u16).to_be_bytes());
    exts.push(vers_len as u8);
    for &v in versions {
        exts.extend_from_slice(&v.to_be_bytes());
    }
    let entry_len = 4 + x25519_pub.len();
    exts.extend_from_slice(&51u16.to_be_bytes());
    exts.extend_from_slice(&((2 + entry_len) as u16).to_be_bytes());
    exts.extend_from_slice(&(entry_len as u16).to_be_bytes());
    exts.extend_from_slice(&0x001du16.to_be_bytes());
    exts.extend_from_slice(&(x25519_pub.len() as u16).to_be_bytes());
    exts.extend_from_slice(x25519_pub);
    exts.extend_from_slice(&0x0039u16.to_be_bytes());
    exts.extend_from_slice(&(tp.len() as u16).to_be_bytes());
    exts.extend_from_slice(tp);
    if early_data {
        exts.extend_from_slice(&[0x00, 0x2a, 0x00, 0x00]);
    }

    let mut body = vec![3, 3];
    body.extend_from_slice(&[0u8; 32]);
    body.push(0);
    body.extend_from_slice(&[0, 2, 0x13, 0x01, 1, 0]);
    body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    body.extend_from_slice(&exts);
    let len = body.len() as u32;
    let mut msg = vec![1, (len >> 16) as u8, (len >> 8) as u8, len as u8];
    msg.extend_from_slice(&body);
    msg
}

pub(super) fn seal_client_hello(auth: &concord_tls::JlsAuth, hello: &mut [u8]) {
    let mut auth_data = hello.to_vec();
    auth_data[6..38].fill(0);
    let random = auth.seal_random(&auth_data).unwrap();
    hello[6..38].copy_from_slice(&random);
}

pub(super) fn make_jls_quic_shared(
    auth: &concord_tls::JlsAuth,
) -> (
    Arc<concord_tls::server::JlsQuicServer>,
    super::crypto::JlsQuicShared,
) {
    let (cert_der, cert_key) = super::super::certs::jls_p256().unwrap();
    let jls = concord_tls::server::JlsQuicServer::new(
        concord_tls::server::JlsQuicOptions {
            users: vec![auth.clone()],
            server_name: "sq.test".into(),
            alpn: vec!["h3".into()],
            cert_der: cert_der.clone(),
            cert_key: cert_key.clone(),
        },
        Arc::new(concord_tls::server::JlsReplays::default()),
    )
    .unwrap();
    let shared = super::crypto::JlsQuicShared::new(cert_der, cert_key, jls.clone()).unwrap();
    (jls, shared)
}

/// Encodes a 1200-byte RFC 9000 QUIC v1 Initial datagram carrying `CRYPTO(offset=0, ch)`.
fn encrypt_client_initial(
    keys: &quinn_proto::crypto::Keys,
    dcid: &[u8],
    scid: &[u8],
    ch: &[u8],
) -> Vec<u8> {
    let tag_len = keys.packet.remote.tag_len();
    let mut header = vec![0xc0]; // Long Header | Fixed Bit | Initial | 1-byte PN
    header.extend_from_slice(&QUIC_V1_BYTES);
    header.push(dcid.len() as u8);
    header.extend_from_slice(dcid);
    header.push(scid.len() as u8);
    header.extend_from_slice(scid);
    header.push(0); // token length = 0
    let pn_offset = header.len() + 2; // 2-byte varint length follows
    let header_len = pn_offset + 1;
    let payload_len = MIN_QUIC_INITIAL_LEN - header_len - tag_len;
    let total_len = (1 + payload_len + tag_len) as u16;
    header.extend_from_slice(&(0x4000u16 | total_len).to_be_bytes());
    header.push(0); // packet number = 0

    let mut pkt = header;
    // CRYPTO frame: type 0x06, offset 0x00, 2-byte varint len, ClientHello bytes.
    pkt.push(0x06);
    pkt.push(0x00);
    pkt.extend_from_slice(&(0x4000u16 | (ch.len() as u16)).to_be_bytes());
    pkt.extend_from_slice(ch);
    pkt.resize(MIN_QUIC_INITIAL_LEN - tag_len, 0); // PADDING frames
    pkt.resize(MIN_QUIC_INITIAL_LEN, 0); // AEAD tag slot
    keys.packet.remote.encrypt(0, &mut pkt, header_len);
    keys.header.remote.encrypt(pn_offset, &mut pkt);
    pkt
}

#[tokio::test(start_paused = true)]
async fn a_real_endpoint_sends_nothing_to_a_refused_or_unknown_client() {
    use aws_lc_rs::agreement::{EphemeralPrivateKey, X25519};
    use aws_lc_rs::rand::SystemRandom;
    use bytes::BytesMut;
    use concord_tls::JlsAuth;
    use quinn_proto::crypto::ServerConfig as _;
    use quinn_proto::{ConnectionId, DatagramEvent, Endpoint, EndpointConfig, ServerConfig};

    const QUIC_V1: u32 = 0x0000_0001;

    let auth = JlsAuth {
        username: "alice".into(),
        password: "secret".into(),
    };
    let (_jls, shared) = make_jls_quic_shared(&auth);
    let (fwd, raw, handler, stop) = make_forwarder(1);
    let crypto_cfg = Arc::new(shared.endpoint_config(fwd.clone()));
    let srv_cfg = Arc::new(ServerConfig::with_crypto(crypto_cfg.clone()));
    let fwd_cid = fwd.clone();
    let mut ep_cfg = EndpointConfig::default();
    ep_cfg.cid_generator(move || Box::new(fwd_cid.cid_generator()));
    let mut endpoint = Endpoint::new(Arc::new(ep_cfg), Some(srv_cfg), false, Some([7u8; 32]));
    let jls_socket = JlsUdpSocket::new(raw.clone(), fwd.clone());

    let client_sk = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
    let pub_bytes = client_sk.compute_public_key().unwrap();

    // An authenticated client offering no ALPN breaks RFC 9001: quinn answers with
    // `Endpoint::initial_close` under a fresh SCID, which must not leave, nor may the capture
    // reach `jls-upstream`.
    let (dcid, client_scid) = ([0xa2; 8], [0xc2; 8]);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 91, 0, 1), 42_000));
    let keys = crypto_cfg
        .initial_keys(QUIC_V1, &ConnectionId::new(&dcid))
        .unwrap();
    let mut ch = build_jls_quic_ch(
        pub_bytes.as_ref(),
        &[0x0304],
        None,
        &client_tp(&client_scid),
        false,
    );
    seal_client_hello(&auth, &mut ch);
    let initial_pkt = encrypt_client_initial(&keys, &dcid, &client_scid, &ch);

    assert!(fwd.on_incoming(peer, &initial_pkt).deliver());
    assert_eq!(fwd.authenticating_count(), 1);

    let now = Instant::now().into_std();
    let mut resp_buf = Vec::new();
    let incoming = match endpoint.handle(
        now,
        peer,
        None,
        None,
        BytesMut::from(initial_pkt.as_slice()),
        &mut resp_buf,
    ) {
        Some(DatagramEvent::NewConnection(inc)) => inc,
        other => panic!("expected NewConnection, got {}", other.is_some()),
    };
    let peer_srv_cfg = Arc::new(ServerConfig::with_crypto(Arc::new(shared.incoming_config(
        fwd.clone(),
        incoming.remote_address(),
        *incoming.initial_src_cid(),
    ))));
    let accept_err = endpoint
        .accept(incoming, now, &mut resp_buf, Some(peer_srv_cfg))
        .expect_err("authenticated violation must fail accept");
    let transmit = accept_err
        .response
        .expect("endpoint must emit initial_close response");
    let udp_tx = Transmit {
        destination: transmit.destination,
        ecn: None,
        contents: &resp_buf[..transmit.size],
        segment_size: transmit.segment_size,
        src_ip: transmit.src_ip,
    };

    assert!(udp_tx.contents[0] & 0x80 != 0, "quinn answers");
    jls_socket.try_send(&udp_tx).unwrap();
    assert!(raw.sent().is_empty(), "nothing may leave");
    assert_eq!(fwd.authenticating_count(), 0, "capture discarded");
    assert_eq!(fwd.fallback_count(), 0, "must not fall back");

    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 0);

    // A stranger's malformed first Initial: quinn's close must not leave either, and the
    // captured packet falls back silently to jls-upstream.
    let stranger_dcid = [0xa9; 8];
    let stranger_scid = [0xc9; 8];
    let stranger_peer = SocketAddr::from((Ipv4Addr::new(10, 91, 0, 99), 42_099));
    let stranger_keys = crypto_cfg
        .initial_keys(QUIC_V1, &ConnectionId::new(&stranger_dcid))
        .unwrap();
    let stranger_ch = build_jls_quic_ch(
        pub_bytes.as_ref(),
        &[0x0304, 0x0303],
        None,
        &client_tp(&stranger_scid),
        true,
    );
    let stranger_pkt =
        encrypt_client_initial(&stranger_keys, &stranger_dcid, &stranger_scid, &stranger_ch);
    assert!(fwd.on_incoming(stranger_peer, &stranger_pkt).deliver());

    let now = Instant::now().into_std();
    let mut resp_buf = Vec::new();
    let incoming = match endpoint.handle(
        now,
        stranger_peer,
        None,
        None,
        BytesMut::from(stranger_pkt.as_slice()),
        &mut resp_buf,
    ) {
        Some(DatagramEvent::NewConnection(inc)) => inc,
        _ => panic!("stranger: expected NewConnection"),
    };
    let stranger_srv_cfg = Arc::new(ServerConfig::with_crypto(Arc::new(shared.incoming_config(
        fwd.clone(),
        incoming.remote_address(),
        *incoming.initial_src_cid(),
    ))));
    let accept_err = endpoint
        .accept(incoming, now, &mut resp_buf, Some(stranger_srv_cfg))
        .expect_err("stranger must fail accept");
    let transmit = accept_err.response.expect("endpoint produces close");
    let udp_tx = Transmit {
        destination: transmit.destination,
        ecn: None,
        contents: &resp_buf[..transmit.size],
        segment_size: transmit.segment_size,
        src_ip: transmit.src_ip,
    };
    jls_socket.try_send(&udp_tx).unwrap();
    assert!(
        raw.sent().is_empty(),
        "stranger initial_close must be dropped (zero pre-auth output)"
    );
    assert_eq!(fwd.fallback_count(), 1);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1);

    // Short headers leave unfiltered, so quinn must answer none it has no connection for.
    let signed: [u8; LOCAL_CID_LEN] = {
        use quinn_proto::ConnectionIdGenerator;
        fwd.cid_generator().generate_cid()[..].try_into().unwrap()
    };
    for cid in [signed, [0x5a; LOCAL_CID_LEN]] {
        let mut resp_buf = Vec::new();
        let unknown = BytesMut::from(short_header(&cid).as_slice());
        assert!(
            endpoint
                .handle(now, stranger_peer, None, None, unknown, &mut resp_buf)
                .is_none(),
            "no stateless reset"
        );
    }

    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn closed_connection_cids_stay_with_quinn_and_forged_ones_do_not() {
    use quinn_proto::ConnectionIdGenerator;

    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 92, 0, 1), 43_000));
    let mut cid_gen = fwd.cid_generator();
    let initial_cid: [u8; LOCAL_CID_LEN] = cid_gen.generate_cid()[..].try_into().unwrap();
    let migrated_cid: [u8; LOCAL_CID_LEN] = cid_gen.generate_cid()[..].try_into().unwrap();

    assert!(fwd.on_incoming(peer, &v1_initial(&[0x92; 8])).deliver());
    let claim = fwd
        .claim_capture(peer, ConnectionId::new(&[0x92; 8]), ConnectionId::new(&[]))
        .unwrap();
    drop(fwd.authenticate_claimed(claim, initial_cid).unwrap());
    tokio::time::advance(FORWARD_IDLE_TIMEOUT).await;

    assert!(fwd.on_incoming(peer, &short_header(&initial_cid)).deliver());
    assert!(
        fwd.on_incoming(peer, &short_header(&migrated_cid))
            .deliver()
    );
    assert_eq!(fwd.probe_count(), 0);
    assert!(
        !fwd.on_incoming(peer, &short_header(&[0x99; LOCAL_CID_LEN]))
            .deliver()
    );
    assert_eq!(fwd.probe_count(), 1);
    stop.cancel();
}

fn sq_cfg(user: &str, upstream_addr: &str) -> concord_config::listener::ShadowQuicServer {
    use concord_config::listener::{JlsUser, ShadowQuicJlsUpstream, ShadowQuicServer};

    ShadowQuicServer {
        users: vec![JlsUser {
            username: user.into(),
            password: "pw".into(),
        }],
        jls_upstream: ShadowQuicJlsUpstream {
            addr: upstream_addr.into(),
            sni: "sq.test".into(),
            proxy: String::new(),
            rate_limit: 0,
        },
        alpn: vec!["h3".into()],
        zero_rtt: false,
        congestion: String::new(),
        up: String::new(),
        down: String::new(),
        ignore_client_bandwidth: false,
        max_idle_ms: 0,
        max_datagram_frame_size: 0,
        recv_window_conn: 0,
        recv_window: 0,
        disable_mtu_discovery: false,
        cwnd: 0,
        bbr_profile: String::new(),
        mux: Default::default(),
    }
}

#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test sends a stranger's datagram on a plain socket"
)]
async fn stopping_the_listener_ends_its_relays_and_frees_the_port() {
    use crate::server::quic;
    use crate::server::quic_testing::Running;

    let service = quic::endpoint(
        super::ShadowQuic::new(&sq_cfg("alice", "198.51.100.10:443"), Arc::default()).unwrap(),
    );
    let (running, tracker) = Running::start_tracked(service);
    let stranger = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    stranger.send_to(b"STRANGER", running.addr).unwrap();
    let flows = running.flows.clone();
    flows.datagrams(1).await;

    running.stop_and_rebind().await;
    tracker.close();
    tokio::time::timeout(Duration::from_secs(5), tracker.wait())
        .await
        .expect("a relay outlived its listener");
}

#[tokio::test]
async fn shadowquic_reload_keeps_same_upstream_and_rebinds_on_upstream_change() {
    use concord_common::serve::ReloadOutcome;
    use concord_tls::server::JlsReplays;

    use super::ShadowQuic;
    use crate::server::quic;
    use crate::server::quic_testing::Running;

    let replays = Arc::new(JlsReplays::default());
    let first = quic::endpoint(
        ShadowQuic::new(&sq_cfg("alice", "198.51.100.10:443"), replays.clone()).unwrap(),
    );
    let same_upstream = quic::endpoint(
        ShadowQuic::new(&sq_cfg("bob", "198.51.100.10:443"), replays.clone()).unwrap(),
    );
    let diff_upstream =
        quic::endpoint(ShadowQuic::new(&sq_cfg("bob", "198.51.100.11:443"), replays).unwrap());

    let running = Running::start(first);
    assert_eq!(running.reload(&same_upstream), ReloadOutcome::Applied);
    assert_eq!(running.reload(&diff_upstream), ReloadOutcome::Rebind);
    running.stop_and_rebind().await;
}

pub(super) fn server_tp(
    orig_dcid: &[u8],
    initial_scid: Option<&[u8]>,
) -> quinn_proto::transport_parameters::TransportParameters {
    let mut raw = vec![0x00, orig_dcid.len() as u8];
    raw.extend_from_slice(orig_dcid);
    if let Some(scid) = initial_scid {
        raw.push(0x0f);
        raw.push(scid.len() as u8);
        raw.extend_from_slice(scid);
    }
    quinn_proto::transport_parameters::TransportParameters::read(
        quinn_proto::Side::Client,
        &mut io::Cursor::new(&raw),
    )
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn conflicting_initial_does_not_divert_authenticated_capture_after_ttl() {
    use aws_lc_rs::agreement::{EphemeralPrivateKey, X25519};
    use aws_lc_rs::rand::SystemRandom;
    use concord_tls::JlsAuth;
    use quinn_proto::crypto::ServerConfig as _;

    let (fwd, _raw, upstream, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 44_000));
    let orig_dcid = [0xd0; 8];
    let client_scid = [0xc1; 8];
    let server_scid = [0xaa; LOCAL_CID_LEN];
    let initial = v1_initial_with_scid(&orig_dcid, &client_scid);
    assert!(fwd.on_incoming(peer, &initial).deliver());
    assert!(
        !fwd.on_incoming(peer, &v1_initial_with_scid(&orig_dcid, &[0xc2; 8]))
            .deliver()
    );
    assert_eq!(fwd.authenticating_bytes(), initial.len());

    let auth = JlsAuth {
        username: "alice".into(),
        password: "secret".into(),
    };
    let (_jls, shared) = make_jls_quic_shared(&auth);
    let client_sk = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
    let client_key = client_sk.compute_public_key().unwrap();
    let mut hello = build_jls_quic_ch(
        client_key.as_ref(),
        &[0x0304],
        Some(b"h3"),
        &client_tp(&client_scid),
        false,
    );
    seal_client_hello(&auth, &mut hello);
    let mut session =
        Arc::new(shared.incoming_config(fwd.clone(), peer, ConnectionId::new(&client_scid)))
            .start_session(1, &server_tp(&orig_dcid, Some(&server_scid)));
    assert!(session.read_handshake(&hello).unwrap());

    tokio::time::advance(AUTH_CAPTURE_TTL).await;
    fwd.sweep_expired(Instant::now());
    tokio::task::yield_now().await;
    assert!(
        !fwd.has_fallback(peer),
        "authenticated capture entered fallback"
    );
    assert!(fwd.on_incoming(peer, &initial).deliver());
    let mut handshake = long_header_with_scid(&server_scid, &[0xc1; LOCAL_CID_LEN]);
    handshake[0] = 0xe3;
    assert!(fwd.on_incoming(peer, &handshake).deliver());
    assert_eq!(fwd.authenticating_count(), 0);
    assert_eq!(upstream.received_count(), 0);
    stop.cancel();
}

#[tokio::test]
async fn malformed_peer_tp_falls_back_and_missing_initial_scid_stays_closed() {
    use aws_lc_rs::agreement::{EphemeralPrivateKey, X25519};
    use aws_lc_rs::rand::SystemRandom;
    use concord_tls::JlsAuth;
    use quinn_proto::crypto::ServerConfig as _;
    use quinn_proto::transport_parameters::TransportParameters;
    use quinn_proto::{Side, TransportErrorCode};

    const QUIC_V1: u32 = 0x0000_0001;
    const MALFORMED_TP: &[u8] = &[0x04, 0x05, 0x01];

    let valid_tp = client_tp(&[1, 2, 3, 4]);
    let mut roundtrip = Vec::new();
    TransportParameters::read(Side::Server, &mut io::Cursor::new(&valid_tp))
        .expect("client TP fixture must decode")
        .write(&mut roundtrip);
    assert!(roundtrip.windows(6).any(|w| w == [0x0f, 4, 1, 2, 3, 4]));

    let auth = JlsAuth {
        username: "alice".into(),
        password: "secret".into(),
    };
    let (_jls, shared) = make_jls_quic_shared(&auth);
    let (fwd, _raw, _handler, stop) = make_forwarder(3);

    let client_sk = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
    let pub_bytes = client_sk.compute_public_key().unwrap();
    let signed = |tp: &[u8]| {
        let mut ch = build_jls_quic_ch(pub_bytes.as_ref(), &[0x0304], Some(b"h3"), tp, false);
        seal_client_hello(&auth, &mut ch);
        ch
    };

    // Positive control: valid server SCID + valid client TP authenticates cleanly.
    let peer_ok = SocketAddr::from((Ipv4Addr::new(10, 93, 0, 1), 44_001));
    let dcid_ok = [0xd0; 8];
    assert!(fwd.on_incoming(peer_ok, &v1_initial(&dcid_ok)).deliver());
    let mut sess_ok =
        Arc::new(shared.incoming_config(fwd.clone(), peer_ok, ConnectionId::new(&[])))
            .start_session(QUIC_V1, &server_tp(&dcid_ok, Some(&[0xaa; LOCAL_CID_LEN])));
    assert!(sess_ok.read_handshake(&signed(&valid_tp)).unwrap());
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (0, 0));
    drop(sess_ok);

    // Missing server initial_scid leaves session Closed without claiming (TTL sweep owns capture).
    let peer_no_scid = SocketAddr::from((Ipv4Addr::new(10, 93, 0, 2), 44_002));
    let dcid_no_scid = [0xd1; 8];
    assert!(
        fwd.on_incoming(peer_no_scid, &v1_initial(&dcid_no_scid))
            .deliver()
    );
    let mut sess_no_scid =
        Arc::new(shared.incoming_config(fwd.clone(), peer_no_scid, ConnectionId::new(&[])))
            .start_session(QUIC_V1, &server_tp(&dcid_no_scid, None));
    let err = sess_no_scid
        .read_handshake(&signed(&valid_tp))
        .expect_err("missing initial_scid");
    assert_eq!(err.code, TransportErrorCode::crypto(80));
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (1, 0));
    drop(sess_no_scid);
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (1, 0));

    // Present-but-malformed peer TP triggers immediate fallback once via install_flight.
    let scid_bad_tp = [0xab; LOCAL_CID_LEN];
    let peer_bad_tp = SocketAddr::from((Ipv4Addr::new(10, 93, 0, 3), 44_002));
    let dcid_bad_tp = [0xd2; 8];
    assert!(
        fwd.on_incoming(peer_bad_tp, &v1_initial(&dcid_bad_tp))
            .deliver()
    );
    let mut sess_bad_tp =
        Arc::new(shared.incoming_config(fwd.clone(), peer_bad_tp, ConnectionId::new(&[])))
            .start_session(QUIC_V1, &server_tp(&dcid_bad_tp, Some(&scid_bad_tp)));
    let err = sess_bad_tp
        .read_handshake(&signed(MALFORMED_TP))
        .expect_err("malformed peer TP");
    assert_eq!(err.code, TransportErrorCode::crypto(80));
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (1, 1));
    drop(sess_bad_tp);
    assert_eq!(fwd.fallback_count(), 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn authenticating_capture_rejects_different_peer_reusing_orig_dcid() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    stop.cancel();
    tokio::task::yield_now().await;

    let peer_a = SocketAddr::from((Ipv4Addr::new(10, 97, 0, 1), 48_001));
    let peer_b = SocketAddr::from((Ipv4Addr::new(10, 97, 0, 2), 48_001));
    let orig_dcid = [0xda; 8];
    let other_dcid = [0xdb; 8];
    let scid_a = [0xca; 8];
    let scid_b = [0xcb; 8];
    let make_handshake = |dcid: &[u8], scid: &[u8]| -> Vec<u8> {
        let mut pkt = vec![0xe0, 0, 0, 0, 1, dcid.len() as u8];
        pkt.extend_from_slice(dcid);
        pkt.push(scid.len() as u8);
        pkt.extend_from_slice(scid);
        pkt.extend_from_slice(&[0u8; 32]);
        pkt
    };

    assert!(
        fwd.on_incoming(peer_a, &v1_initial_with_scid(&orig_dcid, &scid_a))
            .deliver()
    );
    let bytes_after_a = fwd.authenticating_bytes();

    // Conflicts on an in-flight authenticating orig_dcid—different peer (with same OR different
    // SCID) or same peer with different SCID, for BOTH Initial and Handshake—must be silently
    // dropped synchronously without entering quinn, appending to capture, or opening a flow.
    for (label, peer, pkt) in [
        (
            "diff-peer same-SCID Initial",
            peer_b,
            v1_initial_with_scid(&orig_dcid, &scid_a),
        ),
        (
            "diff-peer diff-SCID Initial",
            peer_b,
            v1_initial_with_scid(&orig_dcid, &scid_b),
        ),
        (
            "same-peer diff-SCID Initial",
            peer_a,
            v1_initial_with_scid(&orig_dcid, &scid_b),
        ),
        (
            "diff-peer same-SCID Handshake",
            peer_b,
            make_handshake(&orig_dcid, &scid_a),
        ),
        (
            "diff-peer diff-SCID Handshake",
            peer_b,
            make_handshake(&orig_dcid, &scid_b),
        ),
        (
            "same-peer diff-SCID Handshake",
            peer_a,
            make_handshake(&orig_dcid, &scid_b),
        ),
    ] {
        assert!(
            !fwd.on_incoming(peer, &pkt).deliver(),
            "{label} must not enter quinn"
        );
        assert_eq!(
            fwd.authenticating_bytes(),
            bytes_after_a,
            "{label} must not append to peer_a's capture"
        );
        assert_eq!(
            (fwd.probe_count(), fwd.fallback_count()),
            (0, 0),
            "{label} must be silently dropped, not camouflage-forwarded"
        );
    }

    // Malformed QUIC v1 Initial with SCID > 20 B must also be dropped silently (`server.go:512`),
    // never forwarded to camouflage upstream.
    let mut bad_scid_initial = v1_initial(&other_dcid);
    bad_scid_initial[6 + other_dcid.len()] = 21;
    assert!(!fwd.on_incoming(peer_b, &bad_scid_initial).deliver());
    assert_eq!(
        (fwd.probe_count(), fwd.fallback_count()),
        (0, 0),
        "v1 Initial with SCID > 20 B must be dropped silently, not camouflage-forwarded"
    );

    // Positive control 1: Peer A's matching (peer, SCID) Initial and Handshake stay owned.
    assert!(
        fwd.on_incoming(peer_a, &v1_initial_with_scid(&orig_dcid, &scid_a))
            .deliver()
    );
    let bytes_after_retry = fwd.authenticating_bytes();
    assert!(bytes_after_retry > bytes_after_a);
    assert!(
        fwd.on_incoming(peer_a, &make_handshake(&orig_dcid, &scid_a))
            .deliver()
    );
    assert!(fwd.authenticating_bytes() > bytes_after_retry);

    // Unmatched QUIC v1 Handshake (Fixed Bit = 1) is also dropped silently (`server.go:539-543`),
    // while a greased Fixed Bit Handshake (`server.go:487-490`) is relayed,
    // proving the conflict and bad-SCID assertions above distinguish silent drop vs forwarding.
    assert!(
        !fwd.on_incoming(peer_b, &make_handshake(&other_dcid, &scid_b))
            .deliver()
    );
    assert_eq!(
        fwd.probe_count(),
        0,
        "unmatched v1 Handshake with Fixed Bit = 1 must be dropped silently (server.go:539-543)"
    );
    let mut greased_hs = make_handshake(&other_dcid, &scid_b);
    greased_hs[0] = 0xa3;
    assert!(!fwd.on_incoming(peer_b, &greased_hs).deliver());
    assert_eq!(
        fwd.probe_count(),
        1,
        "a greased Fixed Bit Handshake is relayed (server.go:487-490)"
    );

    // A failed capture's flow takes all its peer's unauthenticated packets (`jls-quic-go`
    // `transport.go:590-594`): an Initial or Handshake for another peer's in-flight
    // `orig_dcid` goes there rather than dropping.
    let peer_fb = SocketAddr::from((Ipv4Addr::new(10, 97, 0, 3), 48_003));
    let fb_dcid = [0xdd; 8];
    assert!(
        fwd.on_incoming(peer_fb, &v1_initial_with_scid(&fb_dcid, &scid_b))
            .deliver()
    );
    let fb_claim = fwd
        .claim_capture(
            peer_fb,
            ConnectionId::new(&fb_dcid),
            ConnectionId::new(&scid_b),
        )
        .unwrap();
    fwd.fallback_claimed(fb_claim);
    assert!(fwd.has_fallback(peer_fb));
    let bytes_before_fb = fwd.authenticating_bytes();
    assert!(
        !fwd.on_incoming(peer_fb, &v1_initial_with_scid(&orig_dcid, &scid_b))
            .deliver()
    );
    assert!(
        !fwd.on_incoming(peer_fb, &make_handshake(&orig_dcid, &scid_b))
            .deliver()
    );
    assert_eq!(
        fwd.authenticating_bytes(),
        bytes_before_fb,
        "that peer must not pollute peer_a's capture"
    );
    assert_eq!(
        fwd.probe_count(),
        1,
        "that peer must use its existing flow, not open another"
    );

    // Same-peer conflicting packets above must not prevent peer_a's real (orig_dcid, scid_a)
    // Incoming from claiming and authenticating, nor divert it to fallback on TTL sweep.
    assert!(
        fwd.claim_capture(
            peer_a,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_b)
        )
        .is_none(),
        "wrong client SCID must not claim peer_a's capture"
    );
    let claim_a = fwd
        .claim_capture(
            peer_a,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_a),
        )
        .expect("matching (peer, orig_dcid, scid_a) must claim after dropped conflicts");
    let _auth_a = fwd
        .authenticate_claimed(claim_a, [0xaa; LOCAL_CID_LEN])
        .expect("claimed capture must authenticate atomically");
    tokio::time::advance(AUTH_CAPTURE_TTL).await;
    fwd.sweep_expired(Instant::now());
    tokio::task::yield_now().await;
    assert!(!fwd.has_fallback(peer_a));
    assert_eq!(handler.received_count(), 0);
    assert!(
        fwd.on_incoming(peer_a, &v1_initial_with_scid(&orig_dcid, &scid_a))
            .deliver()
    );
}

#[tokio::test(start_paused = true)]
async fn stale_session_rejection_never_steals_reused_orig_dcid_capture() {
    let (fwd, _raw, _handler, stop) = make_forwarder(1);
    stop.cancel();
    tokio::task::yield_now().await;

    let peer_a = SocketAddr::from((Ipv4Addr::new(10, 98, 0, 1), 49_001));
    let peer_b = SocketAddr::from((Ipv4Addr::new(10, 98, 0, 2), 49_002));
    let orig_dcid = [0xdc; 8];
    let scid_a = [0xc1; 8];
    let scid_b = [0xc2; 8];

    assert!(
        fwd.on_incoming(peer_a, &v1_initial_with_scid(&orig_dcid, &scid_a))
            .deliver()
    );
    let claim_a = fwd
        .claim_capture(
            peer_a,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_a),
        )
        .expect("first session must claim capture");
    assert!(
        fwd.claim_capture(
            peer_a,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_a)
        )
        .is_none(),
        "second session must not claim an already-claimed capture"
    );

    // Capture A expires and is swept; Peer B starts a fresh capture reusing orig_dcid.
    tokio::time::advance(AUTH_CAPTURE_TTL).await;
    fwd.sweep_expired(Instant::now());
    assert_eq!(fwd.authenticating_count(), 0);
    assert!(
        fwd.on_incoming(peer_b, &v1_initial_with_scid(&orig_dcid, &scid_b))
            .deliver()
    );
    assert_eq!(fwd.authenticating_count(), 1);

    // Delayed accept_with from peer_a must NOT claim peer_b's capture.
    assert!(
        fwd.claim_capture(
            peer_a,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_a)
        )
        .is_none(),
        "delayed accept from peer_a must not claim peer_b's capture"
    );

    // Stale Session A authenticating after sweep won must fail closed (None), registering zero
    // auth state and leaving Capture B untouched.
    assert!(
        fwd.authenticate_claimed(claim_a, [0xaa; LOCAL_CID_LEN])
            .is_none(),
        "stale claim_a after sweep must fail closed without authenticating"
    );
    assert_eq!(fwd.authenticated_count(), 0);
    assert_eq!(fwd.authenticating_count(), 1);
    let bytes_b = fwd.authenticating_bytes();
    assert!(
        fwd.on_incoming(peer_b, &v1_initial_with_scid(&orig_dcid, &scid_b))
            .deliver()
    );
    assert!(
        fwd.authenticating_bytes() > bytes_b,
        "stale session auth must not bypass Capture B's capture_more"
    );

    // Stale Session A rejecting or falling back with claim_a must NOT touch Capture B; the one
    // flow is the swept capture A's.
    fwd.discard_claimed(claim_a);
    fwd.fallback_claimed(claim_a);
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (1, 1));
    assert!(!fwd.has_fallback(peer_b));

    // Session B claiming Capture B and rejecting drops it without relaying it.
    let claim_b = fwd
        .claim_capture(
            peer_b,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&scid_b),
        )
        .expect("session B must claim Capture B");
    fwd.discard_claimed(claim_b);
    assert_eq!((fwd.authenticating_count(), fwd.fallback_count()), (0, 1));
    assert!(!fwd.has_fallback(peer_b));
}

#[tokio::test(start_paused = true)]
async fn closed_unclaimed_session_does_not_poison_jls_replay_filter() {
    use aws_lc_rs::agreement::{EphemeralPrivateKey, X25519};
    use aws_lc_rs::rand::SystemRandom;
    use concord_tls::JlsAuth;
    use quinn_proto::crypto::ServerConfig as _;

    let (fwd, _raw, _upstream, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 44_100));
    let orig_dcid = [0xd4; 8];
    let client_scid = [0xc4; 8];
    let server_scid = [0xab; LOCAL_CID_LEN];
    assert!(
        fwd.on_incoming(peer, &v1_initial_with_scid(&orig_dcid, &client_scid))
            .deliver()
    );

    let auth = JlsAuth {
        username: "alice".into(),
        password: "secret".into(),
    };
    let (_jls, shared) = make_jls_quic_shared(&auth);
    let client_sk = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
    let client_key = client_sk.compute_public_key().unwrap();
    let mut hello = build_jls_quic_ch(
        client_key.as_ref(),
        &[0x0304],
        Some(b"h3"),
        &client_tp(&client_scid),
        false,
    );
    seal_client_hello(&auth, &mut hello);

    // An unclaimed session (mismatched SCID -> RouteState::Closed) must fail before JlsReplays.
    let mut unclaimed =
        Arc::new(shared.incoming_config(fwd.clone(), peer, ConnectionId::new(&[0xc9; 8])))
            .start_session(1, &server_tp(&orig_dcid, Some(&server_scid)));
    assert!(unclaimed.read_handshake(&hello).is_err());
    drop(unclaimed);

    // The legitimate session claiming the capture with that exact ClientHello still authenticates.
    let mut claimed =
        Arc::new(shared.incoming_config(fwd.clone(), peer, ConnectionId::new(&client_scid)))
            .start_session(1, &server_tp(&orig_dcid, Some(&server_scid)));
    assert!(claimed.read_handshake(&hello).unwrap());
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn plain_and_scoped_mapped_ipv4_count_as_one_client() {
    let (fwd, _raw, _handler, stop) = make_forwarder(1);

    let v4 = Ipv4Addr::new(10, 98, 0, 9);
    let plain_v4 = SocketAddr::from((v4, 50_000));
    let mapped_scoped = SocketAddr::V6(SocketAddrV6::new(v4.to_ipv6_mapped(), 50_000, 0, 1));
    for idx in 0..MAX_TABLE_ENTRIES_PER_CLIENT {
        let dcid = [0xe0, idx as u8, 0, 0, 0, 0, 0, 1];
        assert!(fwd.on_incoming(plain_v4, &v1_initial(&dcid)).deliver());
    }
    assert!(
        !fwd.on_incoming(mapped_scoped, &v1_initial(&[0xe1; 8]))
            .deliver()
    );
    assert!(fwd.has_probe(mapped_scoped));
    stop.cancel();
}

#[tokio::test]
async fn shadowquic_rejects_sing_mux_and_uot_over_real_bidi_handler() {
    use concord_common::serve::Peer;

    use super::super::quic_testing::{Flows, client_endpoint, tls_setup};
    use super::{Conn, ShadowQuic};
    use crate::addr_codec::SOCKS;
    use crate::shadowquic::udp::Shared;
    use crate::shadowquic::wire::CONNECT;

    let tls = tls_setup();
    let srv_crypto = super::super::quic::crypto(&tls, &[String::from("h3")], false).unwrap();
    let server_ep = quinn::Endpoint::server(
        quinn::ServerConfig::with_crypto(Arc::new(srv_crypto)),
        "127.0.0.1:0".parse().unwrap(),
    )
    .unwrap();
    let server_addr = server_ep.local_addr().unwrap();
    let client_ep = client_endpoint("127.0.0.1:0".parse().unwrap(), b"h3");

    let (client_conn, server_conn) = tokio::join!(
        async {
            client_ep
                .connect(server_addr, "localhost")
                .unwrap()
                .await
                .unwrap()
        },
        async { server_ep.accept().await.unwrap().await.unwrap() }
    );

    let cfg = sq_cfg("alice", "198.51.100.10:443");
    let sq = Arc::new(ShadowQuic::new(&cfg, Arc::default()).unwrap());
    let flows = Arc::new(Flows::default());
    let cx = Arc::new(InboundCx {
        name: "sq".into(),
        special: None,
        handler: flows.clone(),
        tasks: crate::testing::test_tasks(),
    });
    let peer = Peer {
        src: client_conn.remote_address(),
        local: server_addr,
    };
    let conn = Arc::new(Conn {
        server: sq,
        conn: server_conn,
        peer,
        cx,
        user: Some(Arc::from("alice")),
        controllers: concord_quic::SwitchFactory::new(Arc::new(
            quinn::congestion::BbrConfig::default(),
        )),
        shared: Arc::new(Shared::default()),
    });
    let bidi_task = tokio::spawn({
        let conn = conn.clone();
        async move { conn.bidi().await }
    });

    for dst in [
        Address::new(
            concord_transport::SING_MUX_HOST,
            concord_transport::SING_MUX_PORT,
        ),
        Address::new("v1.mux.cool", 0),
        Address::new("sp.v2.udp-over-tcp.arpa", 0),
        Address::new("sp.udp-over-tcp.arpa", 0),
    ] {
        let (mut send, mut recv) = client_conn.open_bi().await.unwrap();
        let mut req = vec![CONNECT];
        SOCKS.write(&dst, &mut req).unwrap();
        send.write_all(&req).await.unwrap();
        let res = tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(128))
            .await
            .expect("rejected ShadowQUIC stream did not close");
        if let Ok(bytes) = res {
            assert!(bytes.is_empty(), "rejected {dst} sent {bytes:?}");
        }
    }

    // Normal TCP CONNECT still dispatches cleanly; zero reserved destinations leaked.
    let (mut send, _recv) = client_conn.open_bi().await.unwrap();
    let mut req = vec![CONNECT];
    SOCKS.write(&Address::new("1.2.3.4", 80), &mut req).unwrap();
    send.write_all(&req).await.unwrap();
    let opened = flows.wait_for(1).await;
    assert_eq!(
        opened,
        [(Address::new("1.2.3.4", 80), Some(Arc::from("alice")))]
    );

    client_conn.close(0u32.into(), b"");
    server_ep.close(0u32.into(), b"");
    let _ = tokio::time::timeout(Duration::from_secs(2), bidi_task).await;
}

#[tokio::test(start_paused = true)]
async fn authenticated_long_headers_beat_a_flow_of_the_same_peer() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);
    let peer = SocketAddr::from((Ipv4Addr::new(10, 145, 0, 1), 52_001));
    let orig_dcid = [0xd5; 8];
    let client_scid = [0xc5; 8];
    let server_scid = [0xe5; LOCAL_CID_LEN];

    // 1. Authenticate a connection on `peer` with `(orig_dcid, server_scid, client_scid)`.
    assert!(
        fwd.on_incoming(peer, &v1_initial_with_scid(&orig_dcid, &client_scid))
            .deliver()
    );
    let claim = fwd
        .claim_capture(
            peer,
            ConnectionId::new(&orig_dcid),
            ConnectionId::new(&client_scid),
        )
        .unwrap();
    let _auth = fwd.authenticate_claimed(claim, server_scid).unwrap();

    // 2. Open a probe flow on the SAME peer with a greased Fixed Bit v1 packet targeting an
    // unrelated DCID.
    let mut greased_probe = v1_initial_with_scid(&[0x77; 8], &client_scid);
    greased_probe[0] = 0xa3;
    assert!(!fwd.on_incoming(peer, &greased_probe).deliver());
    assert_eq!(fwd.probe_count(), 1);
    for _ in 0..32 {
        if handler.received_count() >= 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1);

    // 3. F865: authenticated long headers MUST go `Direct` to quinn and never leak to the
    // probe flow's upstream.
    let auth_2nd_flight = v1_initial_with_scid(&server_scid, &client_scid);
    let auth_orig_retransmit = v1_initial_with_scid(&orig_dcid, &client_scid);
    let mut auth_hs = v1_initial_with_scid(&server_scid, &client_scid);
    auth_hs[0] = 0xe3;
    assert_eq!(
        fwd.on_incoming(peer, &auth_2nd_flight),
        IncomingAction::Direct
    );
    assert_eq!(
        fwd.on_incoming(peer, &auth_orig_retransmit),
        IncomingAction::Direct
    );
    assert_eq!(fwd.on_incoming(peer, &auth_hs), IncomingAction::Direct);

    // Authenticated server CID / orig_dcid with SCID > 20 B or non-v1 MUST silently Drop (0 upstream).
    let mut bad_scid_srv = vec![0xc3];
    bad_scid_srv.extend_from_slice(&QUIC_V1_BYTES);
    bad_scid_srv.push(server_scid.len() as u8);
    bad_scid_srv.extend_from_slice(&server_scid);
    bad_scid_srv.push(25);
    bad_scid_srv.extend_from_slice(&[0x55; 25]);
    bad_scid_srv.resize(MIN_QUIC_INITIAL_LEN, 0);
    assert_eq!(fwd.on_incoming(peer, &bad_scid_srv), IncomingAction::Drop);

    let mut bad_scid_orig = vec![0xc3];
    bad_scid_orig.extend_from_slice(&QUIC_V1_BYTES);
    bad_scid_orig.push(orig_dcid.len() as u8);
    bad_scid_orig.extend_from_slice(&orig_dcid);
    bad_scid_orig.push(25);
    bad_scid_orig.extend_from_slice(&[0x55; 25]);
    bad_scid_orig.resize(MIN_QUIC_INITIAL_LEN, 0);
    assert_eq!(fwd.on_incoming(peer, &bad_scid_orig), IncomingAction::Drop);

    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        handler.received_count(),
        1,
        "authenticated long headers must never leak to a probe flow"
    );

    // Positive control: an unowned follow-up with DCID > 20 B still reaches the probe flow.
    let mut probe_followup = vec![0xc3];
    probe_followup.extend_from_slice(&QUIC_V1_BYTES);
    probe_followup.push(25);
    probe_followup.extend_from_slice(&[0x99; 25]);
    probe_followup.push(client_scid.len() as u8);
    probe_followup.extend_from_slice(&client_scid);
    probe_followup.resize(MIN_QUIC_INITIAL_LEN, 0);
    assert_eq!(fwd.on_incoming(peer, &probe_followup), IncomingAction::Drop);
    for _ in 0..32 {
        if handler.received_count() >= 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 2);

    // 4. An unrelated failed capture takes over the flow; authenticated long headers still go
    // `Direct`, while a truncated long header is relayed.
    let fb_dcid = [0x88; 8];
    assert!(
        fwd.on_incoming(peer, &v1_initial_with_scid(&fb_dcid, &[0x44; 8]))
            .deliver()
    );
    let fb_claim = fwd
        .claim_capture(
            peer,
            ConnectionId::new(&fb_dcid),
            ConnectionId::new(&[0x44; 8]),
        )
        .unwrap();
    fwd.fallback_claimed(fb_claim);
    assert!(fwd.has_fallback(peer));
    for _ in 0..32 {
        if handler.received_count() >= 3 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 3);

    assert_eq!(
        fwd.on_incoming(peer, &auth_2nd_flight),
        IncomingAction::Direct
    );
    assert_eq!(
        fwd.on_incoming(peer, &auth_orig_retransmit),
        IncomingAction::Direct
    );
    assert_eq!(fwd.on_incoming(peer, &bad_scid_srv), IncomingAction::Drop);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        handler.received_count(),
        3,
        "authenticated long headers must beat a failed capture's flow"
    );

    // A truncated long header is relayed by that flow.
    let truncated_long = [0xc3, 0x00, 0x00, 0x00, 0x01, 8, 1, 2, 3];
    assert_eq!(fwd.on_incoming(peer, &truncated_long), IncomingAction::Drop);
    for _ in 0..32 {
        if handler.received_count() >= 4 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 4);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_short_dcid_initial_probes_while_a_capture_keeps_its_short_followup() {
    let (fwd, _raw, handler, stop) = make_forwarder(1);

    // 1. A capture keeps its owner's `< 1200 B` Initial follow-ups, even with a probe flow on
    // the peer, and replays every captured byte on TTL sweep.
    let peer = SocketAddr::from((Ipv4Addr::new(10, 146, 0, 1), 53_001));
    let dcid = [0xd6; 8];
    let scid = [0xc6; 8];
    let init = v1_initial_with_scid(&dcid, &scid);
    assert!(fwd.on_incoming(peer, &init).deliver());
    assert_eq!(fwd.authenticating_bytes(), init.len());

    // A probe flow from a greased packet on an unrelated DCID.
    let mut greased = v1_initial_with_scid(&[0x76; 8], &scid);
    greased[0] = 0xa3;
    assert!(!fwd.on_incoming(peer, &greased).deliver());
    assert_eq!(fwd.probe_count(), 1);
    for _ in 0..32 {
        if handler.received_count() >= 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1);

    // The same owner's `< 1200 B` Initial reaches quinn and joins the capture.
    let mut short_followup = v1_initial_with_scid(&dcid, &scid);
    short_followup.truncate(600);
    assert!(
        fwd.on_incoming(peer, &short_followup).deliver(),
        "active capture must retain <1200 B same-owner Initial follow-up"
    );
    assert_eq!(fwd.authenticating_bytes(), init.len() + 600);

    // A conflicting SCID on `dcid` drops without touching the capture or the flow.
    let mut conflict_short = v1_initial_with_scid(&dcid, &[0x99; 8]);
    conflict_short.truncate(600);
    assert_eq!(fwd.on_incoming(peer, &conflict_short), IncomingAction::Drop);
    assert_eq!(fwd.authenticating_bytes(), init.len() + 600);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 1);

    // TTL sweep replays both captured packets over the flow.
    tokio::time::advance(AUTH_CAPTURE_TTL).await;
    fwd.sweep_expired(Instant::now());
    for _ in 0..32 {
        if handler.received_count() >= 3 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        handler.received_count(),
        3,
        "both captured packets are replayed"
    );

    // 2. A whole v1 Initial with a short DCID (`< 8 B`) is relayed; a `< 1200 B` one drops.
    let peer_short_dcid = SocketAddr::from((Ipv4Addr::new(10, 146, 0, 2), 53_002));
    let short_dcid = v1_initial_with_scid(&[0x12; 4], &[0x34; 8]);
    assert!(!fwd.on_incoming(peer_short_dcid, &short_dcid).deliver());
    assert!(fwd.has_probe(peer_short_dcid));
    let peer_tiny = SocketAddr::from((Ipv4Addr::new(10, 146, 0, 3), 53_003));
    assert!(!fwd.on_incoming(peer_tiny, &init[..600]).deliver());
    assert!(
        !fwd.has_probe(peer_tiny),
        "unmatched <1200 B v1 Initial must drop silently"
    );
    for _ in 0..32 {
        if handler.received_count() >= 4 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(handler.received_count(), 4);

    stop.cancel();
}
