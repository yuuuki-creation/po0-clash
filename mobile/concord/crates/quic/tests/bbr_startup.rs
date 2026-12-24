//! End-to-end congestion window floor contracts for the `standard`, `conservative` and `aggressive`
//! BBR profiles driven through real `quinn_proto::Connection` callbacks.
//!
//! Direct `Mode` state-machine assertions (Startup/ProbeRtt/quiescence/expiry) live in the unit
//! tests in `vendor/quinn-proto/src/congestion/bbr/mod.rs`; these integration tests verify only the
//! observable end-to-end window contract over a real connection.

use std::any::Any;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use concord_common::sync::lock;
use concord_quic::{BbrProfile, bbr_factory};
use quinn_proto::congestion::{
    AckedSendTime, Controller, ControllerFactory, ControllerMetrics, DeliveryRecord, PacketSent,
    SpaceId,
};
use quinn_proto::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn_proto::{
    ClientConfig, Connection, ConnectionHandle, ConnectionId, ConnectionIdGenerator, DatagramEvent,
    Dir, EcnCodepoint, Endpoint, EndpointConfig, MtuDiscoveryConfig, RttEstimator, ServerConfig,
    StreamId, TransportConfig,
};

#[derive(Default)]
struct Observations {
    /// Each tracked packet with the application-limited phase its record carries.
    sends: Vec<(PacketSent, Option<bool>)>,
    acked_phases: Vec<bool>,
    ack_records: Vec<bool>,
    lost_records: Vec<bool>,
    inferred_acks: u64,
    retry_preserved_model: bool,
    acks: Vec<(Duration, bool, u64)>, // (elapsed_since_start, app_limited, window_after_end_acks)
    start: Option<Instant>,
    last_in_flight: u64,
    last_app_limited: bool,
    last_end_acks_path_min_rtt: Option<Duration>,
    last_metrics_path_min_rtt: Option<Duration>,
    last_metrics_pacing_rate: Option<u64>,
    last_state: Option<String>,
}

impl Observations {
    fn last_sent_limited(&self) -> Option<bool> {
        self.sends.iter().rev().find_map(|(_, limited)| *limited)
    }
}

/// The phase the controller would record on its next packet, read from a copy.
fn app_limited(controller: &dyn Controller) -> bool {
    let probe = PacketSent {
        space: SpaceId::Data,
        number: u64::from(u32::MAX),
        bytes: 0,
        ack_eliciting: true,
        flight_was_empty: false,
    };
    controller
        .clone_box()
        .on_packet_sent(Instant::now(), probe)
        .unwrap()
        .app_limited
}

struct ObservingFactory {
    inner: Arc<dyn ControllerFactory + Send + Sync>,
    obs: Arc<Mutex<Observations>>,
}

impl ControllerFactory for ObservingFactory {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(ObservingController {
            inner: self.inner.clone().build(now, current_mtu),
            obs: self.obs.clone(),
        })
    }
}

struct ObservingController {
    inner: Box<dyn Controller>,
    obs: Arc<Mutex<Observations>>,
}

impl Controller for ObservingController {
    fn on_packet_sent(&mut self, now: Instant, packet: PacketSent) -> Option<DeliveryRecord> {
        let record = self.inner.on_packet_sent(now, packet);
        let limited = record.map(|record| record.app_limited);
        lock(&self.obs).sends.push((packet, limited));
        record
    }

    fn mark_app_limited(&mut self, boundary: [u64; 3]) {
        self.inner.mark_app_limited(boundary);
    }

    fn on_packet_lost(
        &mut self,
        bytes: u16,
        pn: u64,
        now: Instant,
        record: Option<&DeliveryRecord>,
    ) {
        lock(&self.obs).lost_records.push(record.is_some());
        self.inner.on_packet_lost(bytes, pn, now, record);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: AckedSendTime,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        if matches!(sent, AckedSendTime::Inferred(_)) {
            let before = self.stock_bbr_state();
            self.inner.on_ack(now, sent, bytes, app_limited, rtt);
            let mut obs = lock(&self.obs);
            obs.inferred_acks += 1;
            obs.retry_preserved_model = before == self.stock_bbr_state();
            return;
        }
        let has_record = matches!(sent, AckedSendTime::Acked(_, Some(_)));
        self.inner.on_ack(now, sent, bytes, app_limited, rtt);
        let limited = has_record.then(|| self::app_limited(self.inner.as_ref()));
        let mut obs = lock(&self.obs);
        obs.ack_records.push(has_record);
        obs.last_app_limited = app_limited;
        obs.acked_phases.extend(limited);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        prior_in_flight: u64,
        path_min_rtt: Option<Duration>,
        next_packet_numbers: [u64; 3],
    ) {
        self.inner.on_end_acks(
            now,
            in_flight,
            prior_in_flight,
            path_min_rtt,
            next_packet_numbers,
        );
        let state = self.try_stock_bbr_state();
        let mut obs = lock(&self.obs);
        let start = *obs.start.get_or_insert(now);
        obs.last_in_flight = in_flight;
        obs.last_end_acks_path_min_rtt = path_min_rtt;
        obs.last_state = state;
        let app_limited = obs.last_app_limited;
        obs.acks.push((
            now.saturating_duration_since(start),
            app_limited,
            self.inner.window(),
        ));
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        self.inner
            .on_congestion_event(now, sent, is_persistent_congestion, lost_bytes);
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.inner.on_mtu_update(new_mtu);
    }

    fn window(&self) -> u64 {
        self.inner.window()
    }

    fn metrics(&self, path_min_rtt: Option<Duration>) -> ControllerMetrics {
        let metrics = self.inner.metrics(path_min_rtt);
        let mut obs = lock(&self.obs);
        obs.last_metrics_path_min_rtt = path_min_rtt;
        obs.last_metrics_pacing_rate = metrics.pacing_rate;
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            inner: self.inner.clone_box(),
            obs: self.obs.clone(),
        })
    }

    fn initial_window(&self) -> u64 {
        self.inner.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

impl ObservingController {
    fn try_stock_bbr_state(&self) -> Option<String> {
        let state = self.inner.clone_box().into_any();
        state
            .downcast_ref::<quinn_proto::congestion::Bbr>()
            .map(|bbr| format!("{bbr:?}"))
    }

    fn stock_bbr_state(&self) -> String {
        self.try_stock_bbr_state().unwrap()
    }
}

fn tls_pair() -> (rustls::ServerConfig, rustls::ClientConfig) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_der = rustls::pki_types::CertificateDer::from(cert.cert);
    let key_der =
        rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();
    server.alpn_protocols = vec![b"bbr-test".to_vec()];

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).unwrap();
    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client.alpn_protocols = vec![b"bbr-test".to_vec()];
    (server, client)
}

struct Side {
    endpoint: Endpoint,
    conn: Option<Connection>,
    handle: Option<ConnectionHandle>,
    addr: SocketAddr,
    inbound: VecDeque<(Instant, Bytes)>,
}

impl Side {
    fn conn(&mut self) -> &mut Connection {
        self.conn.as_mut().unwrap()
    }

    fn ingest(&mut self, now: Instant, remote: SocketAddr) {
        let mut resp = Vec::new();
        while self.inbound.front().is_some_and(|(t, _)| *t <= now) {
            let (recv_time, bytes) = self.inbound.pop_front().unwrap();
            match self.endpoint.handle(
                recv_time,
                remote,
                None,
                None::<EcnCodepoint>,
                BytesMut::from(bytes.as_ref()),
                &mut resp,
            ) {
                Some(DatagramEvent::NewConnection(inc)) => {
                    let (h, c) = self.endpoint.accept(inc, now, &mut resp, None).unwrap();
                    self.handle = Some(h);
                    self.conn = Some(c);
                }
                Some(DatagramEvent::ConnectionEvent(_, ev)) => self.conn().handle_event(ev),
                Some(DatagramEvent::Response(_)) => panic!("unexpected response"),
                None => {}
            }
        }
    }

    fn emit(&mut self, now: Instant) -> Vec<Bytes> {
        self.emit_with_dest(now)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect()
    }

    fn emit_with_dest(&mut self, now: Instant) -> Vec<(SocketAddr, Bytes)> {
        let Some(conn) = &mut self.conn else {
            return Vec::new();
        };
        if conn.poll_timeout().is_some_and(|t| t <= now) {
            conn.handle_timeout(now);
        }
        while let Some(ev) = conn.poll_endpoint_events() {
            if let Some(cev) = self.endpoint.handle_event(self.handle.unwrap(), ev) {
                conn.handle_event(cev);
            }
        }
        let mut out = Vec::new();
        let mut buf = Vec::new();
        for _ in 0..256 {
            let Some(tx) = conn.poll_transmit(now, 1, &mut buf) else {
                break;
            };
            out.push((tx.destination, Bytes::copy_from_slice(&buf[..tx.size])));
            buf.clear();
        }
        out
    }

    fn next_time(&mut self) -> Option<Instant> {
        self.inbound
            .front()
            .map(|(t, _)| *t)
            .into_iter()
            .chain(self.conn.as_mut().and_then(|c| c.poll_timeout()))
            .min()
    }
}

/// Simulate a bottleneck link with fixed propagation delay and serialization interval per packet
/// so BBR estimates a realistic finite bandwidth and BDP.
fn enqueue_on_link(
    queue: &mut VecDeque<(Instant, Bytes)>,
    now: Instant,
    one_way: Duration,
    serial_per_pkt: Duration,
    pkt: Bytes,
) {
    let base = now + one_way;
    let start = queue
        .back()
        .map_or(base, |(prev_finish, _)| (*prev_finish).max(base));
    let finish = start + serial_per_pkt;
    queue.push_back((finish, pkt));
}

fn drain_recv(server: &mut Side, stream: StreamId) {
    if let Some(sc) = server.conn.as_mut()
        && let Ok(mut chunks) = sc.recv_stream(stream).read(true)
    {
        while let Ok(Some(_)) = chunks.next(usize::MAX) {}
        let _ = chunks.finalize();
    }
}

struct BbrHarness {
    client: Side,
    server: Side,
    obs: Arc<Mutex<Observations>>,
    stream: StreamId,
    now: Instant,
    one_way: Duration,
    serial: Duration,
    chunk: Vec<u8>,
}

enum Handshake {
    Direct,
    Retry,
}

impl BbrHarness {
    fn connect(
        controller: Arc<dyn ControllerFactory + Send + Sync>,
        one_way: Duration,
        serial: Duration,
        handshake: Handshake,
    ) -> Self {
        Self::with_client_config(
            controller,
            one_way,
            serial,
            handshake,
            TransportConfig::default(),
        )
    }

    fn with_client_config(
        controller: Arc<dyn ControllerFactory + Send + Sync>,
        one_way: Duration,
        serial: Duration,
        handshake: Handshake,
        mut client_transport: TransportConfig,
    ) -> Self {
        client_transport.mtu_discovery_config(None);
        let mut server_transport = TransportConfig::default();
        server_transport
            .max_idle_timeout(None)
            .mtu_discovery_config(None)
            .stream_receive_window((32 * 1024 * 1024u32).into())
            .receive_window((32 * 1024 * 1024u32).into());
        Self::with_configs(
            controller,
            one_way,
            serial,
            handshake,
            client_transport,
            server_transport,
        )
    }

    fn with_configs(
        controller: Arc<dyn ControllerFactory + Send + Sync>,
        one_way: Duration,
        serial: Duration,
        handshake: Handshake,
        client_transport: TransportConfig,
        server_transport: TransportConfig,
    ) -> Self {
        Self::with_endpoint_and_configs(
            controller,
            one_way,
            serial,
            handshake,
            EndpointConfig::default(),
            client_transport,
            server_transport,
        )
    }

    fn with_endpoint_and_configs(
        controller: Arc<dyn ControllerFactory + Send + Sync>,
        one_way: Duration,
        serial: Duration,
        handshake: Handshake,
        client_ep_cfg: EndpointConfig,
        mut client_transport: TransportConfig,
        server_transport: TransportConfig,
    ) -> Self {
        let (server_tls, client_tls) = tls_pair();
        let obs = Arc::new(Mutex::new(Observations::default()));
        client_transport
            .max_idle_timeout(None)
            .initial_rtt(one_way * 2)
            .congestion_controller_factory(Arc::new(ObservingFactory {
                inner: controller,
                obs: obs.clone(),
            }));

        let mut server_cfg =
            ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(server_tls).unwrap()));
        server_cfg.transport_config(Arc::new(server_transport));
        let mut client_cfg =
            ClientConfig::new(Arc::new(QuicClientConfig::try_from(client_tls).unwrap()));
        client_cfg.transport_config(Arc::new(client_transport));

        let mut client_ep = Endpoint::new(Arc::new(client_ep_cfg), None, true, None);
        let server_ep = Endpoint::new(Default::default(), Some(Arc::new(server_cfg)), false, None);
        let start = Instant::now();
        let client_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 41001));
        let server_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 41002));
        let (ch, conn) = client_ep
            .connect(start, client_cfg, server_addr, "localhost")
            .unwrap();

        let mut client = Side {
            endpoint: client_ep,
            conn: Some(conn),
            handle: Some(ch),
            addr: client_addr,
            inbound: VecDeque::new(),
        };
        let mut server = Side {
            endpoint: server_ep,
            conn: None,
            handle: None,
            addr: server_addr,
            inbound: VecDeque::new(),
        };
        let mut now = start;

        if matches!(handshake, Handshake::Retry) {
            let mut initial = client.emit(now).into_iter();
            let initial = initial.next().expect("client must send Initial");
            now += one_way;
            let mut response = Vec::new();
            let Some(DatagramEvent::NewConnection(incoming)) = server.endpoint.handle(
                now,
                client.addr,
                None,
                None,
                BytesMut::from(initial.as_ref()),
                &mut response,
            ) else {
                panic!("server must receive a new Initial");
            };
            let retry = server.endpoint.retry(incoming, &mut response).unwrap();
            response.truncate(retry.size);
            now += one_way;
            client.inbound.push_back((now, response.into()));
        }

        while client.conn().is_handshaking()
            || server.conn.as_ref().is_none_or(|c| c.is_handshaking())
        {
            client.ingest(now, server.addr);
            server.ingest(now, client.addr);
            for pkt in client.emit(now) {
                enqueue_on_link(&mut server.inbound, now, one_way, serial, pkt);
            }
            for pkt in server.emit(now) {
                enqueue_on_link(&mut client.inbound, now, one_way, serial, pkt);
            }
            now = client
                .next_time()
                .into_iter()
                .chain(server.next_time())
                .min()
                .unwrap();
        }

        let stream = client.conn().streams().open(Dir::Uni).unwrap();
        Self {
            client,
            server,
            obs,
            stream,
            now,
            one_way,
            serial,
            chunk: vec![0x5Au8; 64 * 1024],
        }
    }

    fn step(&mut self, feed_data: bool) -> bool {
        self.client.ingest(self.now, self.server.addr);
        self.server.ingest(self.now, self.client.addr);
        drain_recv(&mut self.server, self.stream);
        if feed_data {
            let _ = self
                .client
                .conn()
                .send_stream(self.stream)
                .write(&self.chunk);
        }
        for pkt in self.client.emit(self.now) {
            enqueue_on_link(
                &mut self.server.inbound,
                self.now,
                self.one_way,
                self.serial,
                pkt,
            );
        }
        for pkt in self.server.emit(self.now) {
            enqueue_on_link(
                &mut self.client.inbound,
                self.now,
                self.one_way,
                self.serial,
                pkt,
            );
        }
        let Some(next) = self
            .client
            .next_time()
            .into_iter()
            .chain(self.server.next_time())
            .min()
        else {
            return false;
        };
        self.now = next.max(self.now + Duration::from_millis(1));
        true
    }

    fn window(&mut self) -> u64 {
        self.client
            .conn()
            .congestion_state()
            .metrics(None)
            .congestion_window
    }

    fn drain(&mut self) {
        let deadline = self.now + Duration::from_secs(3);
        while self.step(false) {
            assert!(self.now < deadline, "connection did not drain");
        }
        assert_eq!(lock(&self.obs).last_in_flight, 0);
    }

    fn deliver_client_packet(&mut self, packet: Bytes) {
        let received = self.now + self.one_way;
        self.server.inbound.push_back((received, packet));
        self.server.ingest(received, self.client.addr);
        let ack_time = received + Duration::from_millis(30);
        self.now = ack_time + self.one_way;
        for ack in self.server.emit(ack_time) {
            self.client.inbound.push_back((self.now, ack));
        }
        self.client.ingest(self.now, self.server.addr);
    }
}

/// All BBR profiles (`standard`, `conservative`, `aggressive`) must keep the congestion window at
/// or above `initial_window` across early non-app-limited ACK batches during Startup.
#[test]
fn bbr_startup_keeps_initial_window_floor_on_early_acks() {
    let initial_window: u64 = 24 * 1200;
    let one_way = Duration::from_millis(100); // 200 ms base RTT
    let serial = Duration::from_millis(10); // ~120 KB/s bottleneck (~24 KB BDP)

    for profile in [
        BbrProfile::Standard,
        BbrProfile::Conservative,
        BbrProfile::Aggressive,
    ] {
        let mut h = BbrHarness::connect(
            bbr_factory(profile, initial_window),
            one_way,
            serial,
            Handshake::Direct,
        );
        let upload_start = h.now;

        while h.now < upload_start + Duration::from_secs(2) {
            if !h.step(true) {
                break;
            }
        }

        let recorded = lock(&h.obs);
        let startup_non_app: Vec<(Duration, u64)> = recorded
            .acks
            .iter()
            .filter(|&&(elapsed, app_limited, _)| !app_limited && elapsed < Duration::from_secs(5))
            .map(|&(elapsed, _, win)| (elapsed, win))
            .collect();
        assert!(
            !startup_non_app.is_empty(),
            "{profile:?}: expected non-app-limited ACK batches during Startup"
        );
        let min_startup_win = startup_non_app.iter().map(|&(_, w)| w).min().unwrap();
        assert!(
            min_startup_win >= initial_window,
            "{profile:?}: Startup window dropped to {min_startup_win} (< initial_window {initial_window}) on early non-app-limited ACKs"
        );
    }
}

/// After draining to `in_flight == 0` and sitting idle past 10 s, resuming bulk transfer must keep
/// the congestion window at or above `initial_window` (window contract for quiescence exit).
#[test]
fn bbr_quiescence_exit_keeps_window_floor_on_resume() {
    let initial_window: u64 = 40 * 1200; // 48 KB (~BDP); ProbeRTT would drop to ~36 KB
    let one_way = Duration::from_millis(20); // 40 ms base RTT
    let serial = Duration::from_millis(1); // ~1.2 MB/s bottleneck (~48 KB BDP)

    for profile in [
        BbrProfile::Standard,
        BbrProfile::Conservative,
        BbrProfile::Aggressive,
    ] {
        let mut h = BbrHarness::connect(
            profile.hysteria2_factory(initial_window),
            one_way,
            serial,
            Handshake::Direct,
        );

        // Write a bounded 256 KB burst so min_rtt and bandwidth are established and the stream
        // send buffer drains cleanly to in_flight == 0 within ~0.3 s.
        for _ in 0..4 {
            let _ = h.client.conn().send_stream(h.stream).write(&h.chunk);
        }

        // Drain all queued bytes, in-flight packets, and delayed ACKs until true quiescence
        // (`in_flight == 0` on `on_end_acks`).
        let drain_end = h.now + Duration::from_secs(3);
        while h.now < drain_end {
            if !h.step(false) {
                break;
            }
            if h.client.inbound.is_empty()
                && h.server.inbound.is_empty()
                && lock(&h.obs).last_in_flight == 0
                && !lock(&h.obs).acks.is_empty()
            {
                break;
            }
        }
        assert_eq!(
            lock(&h.obs).last_in_flight,
            0,
            "{profile:?}: failed to drain to in_flight == 0 before quiescence"
        );

        // Advance past MIN_RTT_EXPIRY (10 s) while truly idle, then resume bulk transfer.
        h.now += Duration::from_secs(11);
        let resume_end = h.now + Duration::from_secs(1);
        let mut min_post_resume_win = u64::MAX;
        let (acks_before_resume, sends_before_resume) = {
            let obs = lock(&h.obs);
            (obs.acks.len(), obs.sends.len())
        };
        while h.now < resume_end {
            if !h.step(true) {
                break;
            }
            min_post_resume_win = min_post_resume_win.min(h.window());
        }
        let obs = lock(&h.obs);
        let first_resume = obs
            .sends
            .get(sends_before_resume)
            .expect("resumed transmit");
        let (packet, limited) = first_resume;
        assert!(packet.flight_was_empty && *limited == Some(true));
        assert!(
            obs.acks.len() > acks_before_resume,
            "{profile:?}: expected post-quiescence ACKs after resuming transfer"
        );

        assert!(
            min_post_resume_win >= initial_window,
            "{profile:?}: post-quiescence bulk resume dropped window to {min_post_resume_win} (< initial_window {initial_window})"
        );
    }
}

#[test]
fn initial_data_does_not_leave_an_empty_flight() {
    let link = BbrHarness::connect(
        BbrProfile::Standard.hysteria2_factory(32 * 1200),
        Duration::from_millis(20),
        Duration::from_micros(100),
        Handshake::Direct,
    );
    let obs = lock(&link.obs);
    let first_send = obs.sends.first().unwrap();
    let (packet, limited) = first_send;
    assert!(packet.ack_eliciting);
    assert_eq!(*limited, Some(false));
}

#[test]
fn retry_routes_inferred_delivery_separately_from_peer_acks() {
    let link = BbrHarness::connect(
        bbr_factory(BbrProfile::Standard, 32 * 1200),
        Duration::from_millis(20),
        Duration::from_micros(100),
        Handshake::Retry,
    );
    let obs = lock(&link.obs);
    assert_eq!(obs.inferred_acks, 1);
    assert!(
        obs.retry_preserved_model,
        "Retry modified the stock BBR model"
    );
    assert!(!obs.acks.is_empty());
}

#[test]
fn short_gso_segment_reports_its_send() {
    let mut h = BbrHarness::connect(
        BbrProfile::Standard.hysteria2_factory(40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();
    let round_before = parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count");
    h.now += Duration::from_secs(11);
    let before = lock(&h.obs).sends.len();
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0; 128]), false)
        .unwrap();
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0; 1100]), false)
        .unwrap();
    let mut buf = Vec::new();
    let tx = h.client.conn().poll_transmit(h.now, 8, &mut buf).unwrap();
    assert_eq!(tx.segment_size, None);
    assert!(tx.size < 1100);
    {
        let obs = lock(&h.obs);
        assert_eq!(obs.sends.len(), before + 1);
        let (packet, limited) = obs.sends.last().unwrap();
        assert!(packet.flight_was_empty && *limited == Some(true));
    }
    // Delivering the short GSO segment advances the delivery-order round by exactly one.
    h.deliver_client_packet(Bytes::from(buf));
    let round_after_short =
        parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count");
    assert_eq!(round_after_short, round_before + 1);

    // Sending and delivering the remaining queued datagram advances to the next round.
    let mut buf2 = Vec::new();
    let _ = h.client.conn().poll_transmit(h.now, 8, &mut buf2).unwrap();
    h.deliver_client_packet(Bytes::from(buf2));
    let round_after_next =
        parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count");
    assert_eq!(round_after_next, round_before + 2);
}

#[test]
fn gso_watermark_survives_ack_of_first_segment() {
    let mut h = BbrHarness::connect(
        BbrProfile::Standard.hysteria2_factory(40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();
    let round_before = parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count");
    h.now += Duration::from_millis(3);
    for _ in 0..2 {
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0; 1100]), false)
            .unwrap();
    }
    let mut buf = Vec::new();
    let tx = h.client.conn().poll_transmit(h.now, 2, &mut buf).unwrap();
    let size = tx.segment_size.expect("two datagrams in one GSO transmit");
    assert_eq!(tx.size, 2 * size);
    let acked_before = lock(&h.obs).acked_phases.len();
    let mut packets = Bytes::from(buf);
    h.deliver_client_packet(packets.split_to(size));
    assert_eq!(&lock(&h.obs).acked_phases[acked_before..], &[true]);
    assert_eq!(
        parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count"),
        round_before + 1
    );

    h.deliver_client_packet(packets);
    assert_eq!(&lock(&h.obs).acked_phases[acked_before..], &[true, false]);
    // Second segment came from the same flight (<= round_end), so round_count stays at +1.
    assert_eq!(
        parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "round_count"),
        round_before + 1
    );
}

#[test]
fn stock_probe_rtt_marks_application_limited_before_the_next_send() {
    assert_probe_rtt_marks_phase_before_send(BbrProfile::Standard);
}

#[test]
fn profiled_probe_rtt_marks_application_limited_before_the_next_send() {
    assert_probe_rtt_marks_phase_before_send(BbrProfile::Conservative);
}

fn assert_probe_rtt_marks_phase_before_send(profile: BbrProfile) {
    let initial_window = 40 * 1200;
    let mut h = BbrHarness::connect(
        profile.hysteria2_factory(initial_window),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();
    // The short first transmit leaves a queued datagram, so the sender stays busy.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0; 128]), false)
        .unwrap();
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0; 1100]), false)
        .unwrap();
    let mut warmup = Vec::new();
    let warmup_tx = h
        .client
        .conn()
        .poll_transmit(h.now, 8, &mut warmup)
        .unwrap();
    assert!(warmup_tx.size < 1100);
    h.deliver_client_packet(warmup.into());

    let mut buf = Vec::new();
    let _ = h.client.conn().poll_transmit(h.now, 1, &mut buf).unwrap();
    assert_eq!(lock(&h.obs).last_sent_limited(), Some(false));

    // The packet stays in flight past min RTT expiry without another client transmit poll.
    h.now += Duration::from_secs(11);
    h.deliver_client_packet(buf.into());
    let state = h
        .client
        .conn()
        .congestion_state()
        .clone_box()
        .into_any()
        .downcast::<ObservingController>()
        .unwrap()
        .stock_bbr_state();
    assert!(
        state.contains("mode: ProbeRtt"),
        "expired busy flight must enter ProbeRTT"
    );
    let model = h.client.conn().congestion_state().clone_box();
    assert!(
        app_limited(model.as_ref()),
        "ProbeRTT must mark the phase while processing the ACK"
    );
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from_static(b"probe RTT"), false)
        .unwrap();
    let mut probe_buf = Vec::new();
    let _ = h
        .client
        .conn()
        .poll_transmit(h.now, 1, &mut probe_buf)
        .unwrap();
    assert_eq!(lock(&h.obs).last_sent_limited(), Some(true));

    // Past 200 ms, delivering the ProbeRTT packet's ACK clears app_limited and exits ProbeRtt.
    h.now += Duration::from_millis(210);
    let acked_before = lock(&h.obs).acked_phases.len();
    h.deliver_client_packet(Bytes::from(probe_buf));
    let obs = lock(&h.obs);
    assert_eq!(
        obs.acked_phases.get(acked_before).copied(),
        Some(false),
        "delivering the SingQuic ProbeRTT boundary packet must clear app_limited"
    );
    let after_state = obs.last_state.as_deref().unwrap();
    assert!(
        !after_state.contains("mode: ProbeRtt"),
        "expected ProbeRtt exit, got {after_state}"
    );
    drop(obs);
    // ProbeRTT's exit batch marks one final boundary (matching mihomo bbr_sender.go:814);
    // sending and ACKing one post-exit packet without idling clears it cleanly.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from_static(b"after exit"), false)
        .unwrap();
    let post_exit = h.client.emit(h.now).pop().unwrap();
    h.deliver_client_packet(post_exit);
    let model_after = h.client.conn().congestion_state().clone_box();
    assert!(!app_limited(model_after.as_ref()));
}

#[test]
fn padded_ack_leaves_ack_eliciting_flight_empty() {
    let mut config = TransportConfig::default();
    config.pad_to_mtu(true);
    let mut h = BbrHarness::with_client_config(
        bbr_factory(BbrProfile::Standard, 40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
        config,
    );
    h.drain();
    h.server
        .conn()
        .datagrams()
        .send(Bytes::from_static(b"ack me"), false)
        .unwrap();
    for packet in h.server.emit(h.now) {
        h.client.inbound.push_back((h.now, packet));
    }
    h.client.ingest(h.now, h.server.addr);
    h.now += Duration::from_millis(30);
    let before = h.client.conn().stats().frame_tx.acks;
    let packets = h.client.emit(h.now);
    assert_eq!(packets.len(), 1);
    assert!(packets[0].len() >= 1200, "the ACK datagram was not padded");
    assert_eq!(h.client.conn().stats().frame_tx.acks, before + 1);
    let (packet, _) = *lock(&h.obs).sends.last().unwrap();
    assert!(packet.flight_was_empty && !packet.ack_eliciting);

    // Keep the padded ACK in flight (in_flight.bytes >= 1200, in_flight.ack_eliciting == 0),
    // then send an ack-eliciting datagram: its snapshot must still see flight_was_empty == true.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from_static(b"after padded ack"), false)
        .unwrap();
    let data_pkts = h.client.emit(h.now);
    assert_eq!(data_pkts.len(), 1);
    let (data_packet, _) = *lock(&h.obs).sends.last().unwrap();
    assert!(
        data_packet.ack_eliciting && data_packet.flight_was_empty,
        "padded ACK in flight must leave ack-eliciting flight empty: {data_packet:?}"
    );
}

#[test]
fn app_limited_boundary_is_cloned_and_discarded_with_the_bbr_model() {
    let factory = BbrProfile::Standard.hysteria2_factory(40 * 1200);
    let switch = concord_quic::SwitchFactory::new(factory.clone());
    let mut h = BbrHarness::connect(
        switch.clone(),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();
    h.now += Duration::from_millis(3);
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from_static(b"enter the limited phase"), false)
        .unwrap();
    let _ = h
        .client
        .conn()
        .poll_transmit(h.now, 1, &mut Vec::new())
        .unwrap();
    assert_eq!(lock(&h.obs).last_sent_limited(), Some(true));

    let clone = h.client.conn().congestion_state().clone_box();
    assert!(app_limited(clone.as_ref()));

    switch.rebuild(factory);
    let rebuilt = h.client.conn().congestion_state().clone_box();
    assert!(!app_limited(rebuilt.as_ref()));
    assert!(!app_limited(clone.as_ref()));
}

fn parse_debug_u64(state: &str, field: &str) -> u64 {
    let needle = format!("{field}: ");
    let tail = state
        .split_once(&needle)
        .unwrap_or_else(|| panic!("missing {needle} in {state}"))
        .1;
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse()
        .unwrap_or_else(|e| panic!("failed to parse {field} from {tail}: {e}"))
}

fn parse_max_bandwidth(state: &str) -> u64 {
    let bw_part = state
        .split("max_bandwidth: MinMax")
        .nth(1)
        .unwrap_or_else(|| panic!("missing max_bandwidth in {state}"));
    let val = bw_part
        .split("value: ")
        .nth(1)
        .unwrap_or_else(|| panic!("missing value in {bw_part}"));
    let digits: String = val.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse()
        .unwrap_or_else(|e| panic!("failed to parse max_bandwidth from {val}: {e}"))
}

#[test]
fn mihomo_marks_app_limited_from_prior_in_flight() {
    let mut h = BbrHarness::connect(
        bbr_factory(BbrProfile::Standard, 40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    // Warm up Startup with 256 KB so cwnd (~2 * BDP) comfortably exceeds target(1.0) (~48 KB).
    for _ in 0..4 {
        let _ = h.client.conn().send_stream(h.stream).write(&h.chunk);
    }
    h.drain();

    // One datagram leaves prior_in_flight (~1.1 KB) well below target(1.0) (~48 KB),
    // so Mihomo's on_end_acks marks app_limited and the next sent packet records true.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![1; 1100]), false)
        .unwrap();
    let pkt = h.client.emit(h.now).pop().unwrap();
    h.deliver_client_packet(pkt);
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![2; 1100]), false)
        .unwrap();
    let pkt2 = h.client.emit(h.now).pop().unwrap();
    assert_eq!(lock(&h.obs).last_sent_limited(), Some(true));
    h.deliver_client_packet(pkt2);

    // Send enough packets so prior_in_flight >= target(1.0), then ACK all of them in one batch
    // (post-ack in_flight == 0 < target(1.0), prior_in_flight >= target(1.0)).
    // Mihomo must check prior_in_flight and leave app_limited cleared.
    let mut burst = Vec::new();
    for i in 0..60u8 {
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![i; 1100]), false)
            .unwrap();
    }
    let mut t = h.now;
    for _ in 0..200 {
        let emitted = h.client.emit(t);
        burst.extend(emitted);
        if burst.len() >= 60 {
            break;
        }
        t += Duration::from_millis(1);
    }
    assert!(burst.len() >= 55, "only emitted {} packets", burst.len());
    h.now = t;
    let received = h.now + h.one_way;
    for pkt in burst {
        h.server.inbound.push_back((received, pkt));
    }
    h.server.ingest(received, h.client.addr);
    let ack_time = received + Duration::from_millis(30);
    h.now = ack_time + h.one_way;
    for ack in h.server.emit(ack_time) {
        h.client.inbound.push_back((h.now, ack));
    }
    h.client.ingest(h.now, h.server.addr);
    assert_eq!(lock(&h.obs).last_in_flight, 0);

    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![9; 1100]), false)
        .unwrap();
    let _ = h.client.emit(h.now);
    assert_eq!(
        lock(&h.obs).last_sent_limited(),
        Some(false),
        "prior_in_flight >= target(1.0) must not mark app_limited even when post-ack in_flight == 0"
    );
}

#[test]
fn mihomo_probe_rtt_marks_sends_and_clears_app_limited() {
    let mut h = BbrHarness::connect(
        bbr_factory(BbrProfile::Standard, 40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();

    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0; 1100]), false)
        .unwrap();
    let inflight = h.client.emit(h.now).pop().unwrap();
    // Advance past 10 s while packet is in flight so Mihomo enters ProbeRtt on ACK.
    h.now += Duration::from_secs(11);
    h.deliver_client_packet(inflight);
    let state = lock(&h.obs).last_state.clone().unwrap();
    assert!(
        state.contains("mode: ProbeRtt"),
        "expected ProbeRtt, got {state}"
    );
    let model = h.client.conn().congestion_state().clone_box();
    assert!(app_limited(model.as_ref()));

    // Packet sent during ProbeRtt is marked app_limited.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![1; 1100]), false)
        .unwrap();
    let probe = h.client.emit(h.now).pop().unwrap();
    assert_eq!(lock(&h.obs).last_sent_limited(), Some(true));

    // Past 200 ms, delivering the probe packet's ACK clears the ProbeRtt boundary in on_ack
    // and exits ProbeRtt.
    h.now += Duration::from_millis(210);
    let acked_before = lock(&h.obs).acked_phases.len();
    h.deliver_client_packet(probe);
    let obs = lock(&h.obs);
    assert_eq!(
        obs.acked_phases.get(acked_before).copied(),
        Some(false),
        "delivering the ProbeRtt boundary packet must clear app_limited in on_ack"
    );
    let after_state = obs.last_state.as_deref().unwrap();
    assert!(
        !after_state.contains("mode: ProbeRtt"),
        "expected ProbeRtt exit, got {after_state}"
    );
}

#[test]
fn controller_replacement_rejects_old_packets_and_losses_and_samples_new_ones() {
    let obs_old = Arc::new(Mutex::new(Observations::default()));
    let obs_new = Arc::new(Mutex::new(Observations::default()));
    let switch = concord_quic::SwitchFactory::new(Arc::new(ObservingFactory {
        inner: bbr_factory(BbrProfile::Standard, 40 * 1200),
        obs: obs_old.clone(),
    }));
    let mut h = BbrHarness::connect(
        switch.clone(),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
    );
    h.drain();

    // Send 8 packets under old controller; keep them unacked in flight.
    let mut old_pkts = Vec::new();
    for i in 0..8u8 {
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![i; 1100]), false)
            .unwrap();
        h.now += Duration::from_millis(1);
        old_pkts.extend(h.client.emit(h.now));
    }
    assert!(old_pkts.len() >= 8);

    // Replace with a fresh BBR instance via SwitchFactory.
    switch.rebuild(Arc::new(ObservingFactory {
        inner: bbr_factory(BbrProfile::Standard, 40 * 1200),
        obs: obs_new.clone(),
    }));

    // Send 8 packets under new controller (so total_sent overlaps the old controller's).
    let mut new_pkts = Vec::new();
    for i in 10..18u8 {
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![i; 1100]), false)
            .unwrap();
        h.now += Duration::from_millis(2);
        new_pkts.extend(h.client.emit(h.now));
    }
    assert!(new_pkts.len() >= 8);

    // Wave 1 of old packets: drop old_pkts[0] and deliver old_pkts[1..5] so detect_lost_packets
    // declares old_pkts[0] lost and invokes on_packet_lost on the new controller.
    let recv_old1 = h.now + h.one_way;
    for pkt in old_pkts[1..5].iter().cloned() {
        h.server.inbound.push_back((recv_old1, pkt));
    }
    h.server.ingest(recv_old1, h.client.addr);
    let ack_old1 = recv_old1 + Duration::from_millis(30);
    h.now = ack_old1 + h.one_way;
    for ack in h.server.emit(ack_old1) {
        h.client.inbound.push_back((h.now, ack));
    }
    h.client.ingest(h.now, h.server.addr);

    // Wave 2 of old packets (before ANY new packet is ACKed): triggers a second on_end_acks so
    // any leaked old loss would settle into recovery now.
    let recv_old2 = h.now + h.one_way;
    for pkt in old_pkts[5..].iter().cloned() {
        h.server.inbound.push_back((recv_old2, pkt));
    }
    h.server.ingest(recv_old2, h.client.addr);
    let ack_old2 = recv_old2 + Duration::from_millis(30);
    h.now = ack_old2 + h.one_way;
    for ack in h.server.emit(ack_old2) {
        h.client.inbound.push_back((h.now, ack));
    }
    h.client.ingest(h.now, h.server.addr);
    {
        let state = lock(&obs_new).last_state.clone().unwrap();
        assert_eq!(parse_debug_u64(&state, "total_acked"), 0, "{state}");
        assert_eq!(parse_max_bandwidth(&state), 0, "{state}");
        assert!(
            state.contains("recovery_state: NotInRecovery"),
            "old loss leaked into new controller and settled on second on_end_acks: {state}"
        );
    }

    // Now deliver new_pkts[1..5] (dropping new_pkts[0] so detect_lost_packets declares
    // new_pkts[0] lost and wave 1 establishes the new sampler's ACK anchor).
    let recv_new1 = h.now + h.one_way;
    for pkt in new_pkts[1..5].iter().cloned() {
        h.server.inbound.push_back((recv_new1, pkt));
    }
    h.server.ingest(recv_new1, h.client.addr);
    let ack_new1 = recv_new1 + Duration::from_millis(30);
    h.now = ack_new1 + h.one_way;
    for ack in h.server.emit(ack_new1) {
        h.client.inbound.push_back((h.now, ack));
    }
    h.client.ingest(h.now, h.server.addr);

    // Send fresh packets AFTER wave 1's anchor is set, then deliver them so the new
    // controller produces a positive delivery-rate sample AND settles new_pkts[0]'s loss.
    let mut wave2_pkts = Vec::new();
    for i in 20..24u8 {
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![i; 1100]), false)
            .unwrap();
        h.now += Duration::from_millis(2);
        wave2_pkts.extend(h.client.emit(h.now));
    }
    assert!(wave2_pkts.len() >= 2);
    let recv_new2 = h.now + h.one_way;
    for pkt in wave2_pkts {
        h.server.inbound.push_back((recv_new2, pkt));
    }
    h.server.ingest(recv_new2, h.client.addr);
    let ack_new2 = recv_new2 + Duration::from_millis(30);
    h.now = ack_new2 + h.one_way;
    for ack in h.server.emit(ack_new2) {
        h.client.inbound.push_back((h.now, ack));
    }
    h.client.ingest(h.now, h.server.addr);

    let state = lock(&obs_new).last_state.clone().unwrap();
    assert!(parse_debug_u64(&state, "total_acked") > 0, "{state}");
    assert!(
        parse_max_bandwidth(&state) > 0,
        "new controller did not produce a positive bandwidth sample: {state}"
    );
    assert!(
        state.contains("recovery_state: Conservation") || state.contains("recovery_state: Growth"),
        "own lost packet did not enter recovery: {state}"
    );
}

/// Advance simulated time from a pacer-deficit state (queued datagrams + cwnd headroom + depleted
/// pacer bucket), handling due timers until `frame_tx.datagram` first increments, and return the
/// elapsed admission time. Control-only packets do not satisfy admission.
fn wait_for_next_admitted_datagram(
    conn: &mut quinn_proto::Connection,
    now: &mut Instant,
    max_wait: Duration,
) -> Duration {
    let start = *now;
    let deadline = start + max_wait;
    let mut buf = Vec::new();
    let dgrams_before = conn.stats().frame_tx.datagram;
    assert!(
        conn.poll_transmit(*now, 1, &mut buf).is_none()
            && conn.stats().frame_tx.datagram == dgrams_before,
        "expected pacer deficit before waiting for datagram admission"
    );
    loop {
        let next = conn
            .poll_timeout()
            .expect("connection must schedule a timer while datagrams are queued");
        assert!(
            next <= deadline,
            "no datagram admitted before deadline: next timer {:?} > {max_wait:?}",
            next.saturating_duration_since(start)
        );
        *now = next.max(*now);
        conn.handle_timeout(*now);
        loop {
            buf.clear();
            let before = conn.stats().frame_tx.datagram;
            if conn.poll_transmit(*now, 1, &mut buf).is_none() {
                break;
            }
            if conn.stats().frame_tx.datagram > before {
                return now.saturating_duration_since(start);
            }
        }
        *now += Duration::from_micros(1);
        assert!(*now <= deadline, "no datagram admitted within {max_wait:?}");
    }
}

#[test]
fn first_pacing_rate_uses_path_min_rtt_and_sees_same_batch_rtt_update() {
    type FactoryFn = fn(u64) -> Arc<dyn ControllerFactory + Send + Sync + 'static>;
    let factories: [(&str, FactoryFn); 2] = [
        ("mihomo", |w| bbr_factory(BbrProfile::Standard, w)),
        ("sing_quic", |w| BbrProfile::Standard.hysteria2_factory(w)),
    ];
    for (label, make_factory) in factories {
        // Subtest A (A20): 400 ms measured path RTT -> rebuilt BBR's first actual packet
        // admission uses 400 ms path RTT (rate ~104 KB/s -> next packet takes ~4.7 ms),
        // NOT the 100 ms fallback (~415 KB/s -> emits in <= 2.0 ms).
        let obs_a = Arc::new(Mutex::new(Observations::default()));
        let init_a = 12 * 1200u64; // 14,400 B (> 10*MTU bucket so cwnd keeps headroom after deficit)
        let switch_a = concord_quic::SwitchFactory::new(make_factory(init_a));
        let mut ha = BbrHarness::connect(
            switch_a.clone(),
            Duration::from_millis(200),
            Duration::ZERO,
            Handshake::Direct,
        );
        ha.drain();
        assert_eq!(ha.client.conn().rtt(), Duration::from_millis(400));

        // Exhaust the 10-MTU explicit pacer bucket while keeping in_flight < init_a (cwnd headroom).
        for i in 0..20u8 {
            ha.client
                .conn()
                .datagrams()
                .send(Bytes::from(vec![i; 1100]), false)
                .unwrap();
        }
        let mut drained_a = 0usize;
        while ha
            .client
            .conn()
            .poll_transmit(ha.now, 1, &mut Vec::new())
            .is_some()
        {
            drained_a += 1;
        }
        assert!(drained_a > 0, "{label}: expected burst before deficit");

        // Rebuild controller while pacer has deficit and cwnd has headroom for more packets.
        switch_a.rebuild(Arc::new(ObservingFactory {
            inner: make_factory(init_a),
            obs: obs_a.clone(),
        }));
        let admit_a = wait_for_next_admitted_datagram(
            ha.client.conn(),
            &mut ha.now,
            Duration::from_millis(20),
        );
        // Assert actual packet admission time FIRST (100 ms fallback would admit in <= 2.0 ms).
        assert!(
            admit_a >= Duration::from_millis(3) + Duration::from_micros(500)
                && admit_a <= Duration::from_millis(10),
            "{label}: rebuilt first packet admitted at {admit_a:?} (expected 3.5..10 ms for 400 ms path RTT; 100 ms fallback emits <= 2.0 ms)"
        );
        let expected_pre_sample_a =
            ((f64::from(2.885_f32) * (init_a * 5 / 2) as f64) as u64).saturating_mul(8);
        {
            let obs = lock(&obs_a);
            assert_eq!(
                obs.last_metrics_path_min_rtt,
                Some(Duration::from_millis(400)),
                "{label}"
            );
            assert_eq!(
                obs.last_metrics_pacing_rate,
                Some(expected_pre_sample_a),
                "{label}"
            );
        }

        // Subtest B (A15): 10 ms measured path RTT vs 80 ms first model RTT sample -> first
        // pacing_rate uses 10 ms path RTT (1.2 MB/s -> next actual deficit packet emitted in
        // 1.0..2.5 ms), NOT 80 ms model RTT (150 KB/s -> >= 3.0 ms).
        let obs_rebuilt = Arc::new(Mutex::new(Observations::default()));
        let init_window = 10 * 1200u64;
        let switch = concord_quic::SwitchFactory::new(make_factory(init_window));
        let mut h = BbrHarness::connect(
            switch.clone(),
            Duration::from_millis(5),
            Duration::ZERO,
            Handshake::Direct,
        );
        h.drain();
        assert_eq!(h.client.conn().rtt(), Duration::from_millis(10));

        // Leave one packet from old controller in flight so rebuilt controller's anchor send has
        // flight_was_empty == false (pacing_rate stays 0 until the 80 ms sample batch).
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x70; 1100]), false)
            .unwrap();
        let old_inflight = h.client.emit(h.now).remove(0);

        switch.rebuild(Arc::new(ObservingFactory {
            inner: make_factory(init_window),
            obs: obs_rebuilt.clone(),
        }));

        // Anchor packet (unsampled because old_inflight keeps in_flight > 0).
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x76; 1100]), false)
            .unwrap();
        let anchor_pkt = h.client.emit(h.now).remove(0);
        h.deliver_client_packet(anchor_pkt);
        // Clear old_inflight now that the rebuilt sampler has its anchor, freeing cwnd.
        h.deliver_client_packet(old_inflight);

        // Send two packets and ACK them after 80 ms so model min_rtt = 80 ms while path min_rtt = 10 ms.
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x77; 1100]), false)
            .unwrap();
        h.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x78; 1100]), false)
            .unwrap();
        let sent_at = h.now;
        let mut emitted = h.client.emit(sent_at);
        assert!(
            emitted.len() >= 2,
            "{label}: expected at least 2 packets, got {}",
            emitted.len()
        );
        let pkt = emitted.remove(0);
        let pkt2 = emitted.remove(0);
        let recv_at = sent_at + Duration::from_millis(40);
        h.server.inbound.push_back((recv_at, pkt));
        h.server.inbound.push_back((recv_at, pkt2));
        h.server.ingest(recv_at, h.client.addr);
        let acks = h.server.emit(recv_at);
        assert!(!acks.is_empty());
        let ack_arrival = sent_at + Duration::from_millis(80);
        h.now = ack_arrival;
        for ack in acks {
            h.client.inbound.push_back((ack_arrival, ack));
        }
        h.client.ingest(ack_arrival, h.server.addr);

        // Exhaust the 10-MTU bucket (cwnd >= 15 KB > 12 KB bucket) and wait for the FIRST ACTUAL
        // PACKET admitted under the new pacing_rate. Assert admission FIRST so r08 fails here.
        for i in 0..20u8 {
            h.client
                .conn()
                .datagrams()
                .send(Bytes::from(vec![0x80 + i; 1100]), false)
                .unwrap();
        }
        let mut drained_b = 0usize;
        while h
            .client
            .conn()
            .poll_transmit(h.now, 1, &mut Vec::new())
            .is_some()
        {
            drained_b += 1;
        }
        assert!(
            drained_b > 0,
            "{label}: expected burst before pacer deficit"
        );
        let admit_b =
            wait_for_next_admitted_datagram(h.client.conn(), &mut h.now, Duration::from_millis(20));
        assert!(
            admit_b >= Duration::from_millis(1)
                && admit_b <= Duration::from_millis(2) + Duration::from_micros(500),
            "{label}: first packet after first pacing_rate admitted at {admit_b:?} (expected 1.0..2.5 ms for 10 ms path RTT; 80 ms model RTT takes >= 3.0 ms)"
        );
        assert_eq!(
            lock(&obs_rebuilt).last_end_acks_path_min_rtt,
            Some(Duration::from_millis(10)),
            "{label}"
        );
        let first_rate = h
            .client
            .conn()
            .congestion_state()
            .metrics(None)
            .pacing_rate
            .unwrap();
        assert_eq!(
            first_rate,
            (init_window * 100) * 8,
            "{label}: first pacing_rate must use 10 ms path min RTT, not 80 ms model RTT"
        );

        // Subtest C (A16): historical path min RTT is 80 ms; a 10 ms ACK updates
        // path.rtt.measured_min() BEFORE on_end_acks runs, so first pacing_rate sees 10 ms in the
        // same batch and the next actual packet admitted from deficit emits in 1.0..2.5 ms (stale
        // 80 ms RTT takes >= 3.0 ms).
        let obs_fast = Arc::new(Mutex::new(Observations::default()));
        let init_w2 = 10 * 1200u64;
        let switch2 = concord_quic::SwitchFactory::new(make_factory(init_w2));
        let mut h2 = BbrHarness::connect(
            switch2.clone(),
            Duration::from_millis(40),
            Duration::ZERO,
            Handshake::Direct,
        );
        h2.drain();
        // Leave one packet from old controller in flight so rebuilt controller's anchor send has
        // flight_was_empty == false (pacing_rate stays 0 until the fast 10 ms batch).
        h2.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x50; 1100]), false)
            .unwrap();
        let _old_inflight = h2.client.emit(h2.now);

        switch2.rebuild(Arc::new(ObservingFactory {
            inner: make_factory(init_w2),
            obs: obs_fast.clone(),
        }));

        // Anchor packet at 80 ms RTT (unsampled -> anchor set, max_bandwidth 0, path min RTT 80 ms).
        h2.client
            .conn()
            .datagrams()
            .send(Bytes::from(vec![0x51; 1100]), false)
            .unwrap();
        let anchor2 = h2.client.emit(h2.now).remove(0);
        h2.deliver_client_packet(anchor2);

        // Send two 650 B datagrams (~1370 B total < 10 ms refill even at the stale 80 ms rate,
        // yet too large to coalesce into one 1200 B packet) so the server emits an immediate ACK
        // in 10 ms while the pacer bucket refills to full capacity at fast_arrival (same baseline
        // as Subtest B).
        for i in 0..2u8 {
            h2.client
                .conn()
                .datagrams()
                .send(Bytes::from(vec![i; 650]), false)
                .unwrap();
        }
        let send_t = h2.now;
        let mut sent_batch = Vec::new();
        while let Some(pkt) = {
            let mut buf = Vec::new();
            h2.client
                .conn()
                .poll_transmit(send_t, 1, &mut buf)
                .map(|tx| Bytes::copy_from_slice(&buf[..tx.size]))
        } {
            sent_batch.push(pkt);
        }
        assert!(sent_batch.len() >= 2);
        // Deliver the entire burst to server after 5 ms and return immediate ACK at send_t + 10 ms
        // so in_flight drops well below cwnd while the next burst hits the pacer deficit (not cwnd).
        let srv_t = send_t + Duration::from_millis(5);
        for pkt in sent_batch {
            h2.server.inbound.push_back((srv_t, pkt));
        }
        h2.server.ingest(srv_t, h2.client.addr);
        let fast_acks = h2.server.emit(srv_t);
        assert!(!fast_acks.is_empty());
        let fast_arrival = send_t + Duration::from_millis(10);
        h2.now = fast_arrival;
        for ack in fast_acks {
            h2.client.inbound.push_back((fast_arrival, ack));
        }
        h2.client.ingest(fast_arrival, h2.server.addr);

        // Drain the bucket at fast_arrival and wait for the FIRST ACTUAL PACKET admitted.
        // Assert admission FIRST so r09 fails directly on the actual admission assertion.
        for i in 0..20u8 {
            h2.client
                .conn()
                .datagrams()
                .send(Bytes::from(vec![0x90 + i; 1100]), false)
                .unwrap();
        }
        let mut drained_c = 0usize;
        while h2
            .client
            .conn()
            .poll_transmit(h2.now, 1, &mut Vec::new())
            .is_some()
        {
            drained_c += 1;
        }
        assert!(drained_c > 0, "{label}: expected burst before deficit");
        let admit_c = wait_for_next_admitted_datagram(
            h2.client.conn(),
            &mut h2.now,
            Duration::from_millis(20),
        );
        assert!(
            admit_c >= Duration::from_millis(1)
                && admit_c <= Duration::from_millis(2) + Duration::from_micros(500),
            "{label}: same-batch first packet admitted at {admit_c:?} (expected 1.0..2.5 ms for 10 ms RTT; stale 80 ms RTT takes >= 3.0 ms)"
        );
        assert_eq!(
            lock(&obs_fast).last_end_acks_path_min_rtt,
            Some(Duration::from_millis(10)),
            "{label}"
        );
        let fast_rate = h2
            .client
            .conn()
            .congestion_state()
            .metrics(None)
            .pacing_rate
            .unwrap();
        assert_eq!(
            fast_rate,
            (init_w2 * 100) * 8,
            "{label}: on_end_acks must run after path.rtt.update so same-batch 10 ms RTT sets pacing_rate"
        );
    }
}

#[test]
fn standalone_mtu_probe_exits_quiescence_and_records_delivery() {
    let mut mtu_cfg = MtuDiscoveryConfig::default();
    mtu_cfg
        .upper_bound(1452)
        .minimum_change(20)
        .interval(Duration::from_secs(11));
    let mut client_transport = TransportConfig::default();
    client_transport
        .initial_mtu(1200)
        .mtu_discovery_config(Some(mtu_cfg));
    let mut server_transport = TransportConfig::default();
    server_transport
        .max_idle_timeout(None)
        .mtu_discovery_config(None);

    let mut h = BbrHarness::with_configs(
        BbrProfile::Standard.hysteria2_factory(40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
        client_transport,
        server_transport,
    );
    // Drop probes > 1350 B so initial MTUD finishes below upper_bound(1452) (around 1326 B)
    // and enters Phase::Complete(now + 11s), leaving >= 20 B headroom for the 11 s re-probe.
    let settle_deadline = h.now + Duration::from_secs(10);
    while h.now < settle_deadline {
        h.client.ingest(h.now, h.server.addr);
        h.server.ingest(h.now, h.client.addr);
        for pkt in h.client.emit(h.now) {
            if pkt.len() <= 1350 {
                enqueue_on_link(&mut h.server.inbound, h.now, h.one_way, h.serial, pkt);
            }
        }
        for pkt in h.server.emit(h.now) {
            enqueue_on_link(&mut h.client.inbound, h.now, h.one_way, h.serial, pkt);
        }
        let Some(next) = h
            .client
            .next_time()
            .into_iter()
            .chain(h.server.next_time())
            .min()
        else {
            break;
        };
        h.now = next.max(h.now + Duration::from_millis(1));
    }
    assert!(
        h.client.conn().stats().path.sent_plpmtud_probes >= 2,
        "expected initial MTUD search to run"
    );
    assert_eq!(lock(&h.obs).last_in_flight, 0);

    // Advance past the 11 s MTU re-probe interval (> 10 s MIN_RTT_EXPIRY); polling transmit
    // with no queued app data emits only a standalone MTU probe through finish_and_track.
    h.now += Duration::from_secs(12);
    let probes_before = h.client.conn().stats().path.sent_plpmtud_probes;
    let sends_before = lock(&h.obs).sends.len();
    let pkts = h.client.emit(h.now);
    assert_eq!(pkts.len(), 1);
    assert_eq!(
        h.client.conn().stats().path.sent_plpmtud_probes,
        probes_before + 1
    );
    {
        let obs = lock(&h.obs);
        assert_eq!(obs.sends.len(), sends_before + 1);
        let (pkt, limited) = obs.sends.last().unwrap();
        assert!(pkt.flight_was_empty && *limited == Some(true));
    }

    // Delivering the standalone MTU probe's ACK must admit its delivery record, account its
    // bytes, and refresh min_rtt without entering ProbeRtt.
    let total_acked_before =
        parse_debug_u64(lock(&h.obs).last_state.as_deref().unwrap(), "total_acked");
    let records_before = lock(&h.obs).ack_records.len();
    h.deliver_client_packet(pkts.into_iter().next().unwrap());
    let obs = lock(&h.obs);
    assert!(
        obs.ack_records[records_before..].iter().any(|&has| has),
        "standalone MTU probe ACK did not carry a delivery record: {:?}",
        &obs.ack_records[records_before..]
    );
    let state = obs.last_state.clone().unwrap();
    assert!(
        parse_debug_u64(&state, "total_acked") > total_acked_before,
        "standalone MTU probe bytes were not admitted into sampler: {state}"
    );
    assert!(
        state.contains("mode: Startup"),
        "standalone MTU probe did not latch quiescence exit: {state}"
    );
}

#[test]
fn path_validation_and_migration_protect_app_limited_and_records() {
    let server_obs = Arc::new(Mutex::new(Observations::default()));
    let server_switch = concord_quic::SwitchFactory::new(Arc::new(ObservingFactory {
        inner: BbrProfile::Standard.hysteria2_factory(40 * 1200),
        obs: server_obs.clone(),
    }));
    let mut server_transport = TransportConfig::default();
    server_transport
        .max_idle_timeout(None)
        .mtu_discovery_config(None)
        .congestion_controller_factory(server_switch);
    let mut client_transport = TransportConfig::default();
    client_transport.mtu_discovery_config(None);

    let mut h = BbrHarness::with_configs(
        bbr_factory(BbrProfile::Standard, 40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
        client_transport,
        server_transport,
    );
    h.drain();

    let old_addr = h.client.addr;
    let probe_addr = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 41098));
    let new_addr = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 3), 41099));

    // Subtest A: ACK on the unvalidated CURRENT path (matching path_generation) must not clear
    // app_limited while path.challenge is Some.
    // Client sends a non-probing datagram from probe_addr so server migrates to unvalidated
    // probe_addr (path.challenge = Some, path.challenge_pending = true) with anti-amplification credit.
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xAA; 1100]), false)
        .unwrap();
    let migrate_pkt = h.client.emit(h.now).pop().unwrap();
    h.now += Duration::from_millis(20);
    h.server.inbound.push_back((h.now, migrate_pkt));
    h.server.ingest(h.now, probe_addr);
    assert_eq!(h.server.conn().remote_address(), probe_addr);
    // Discard server's PATH_CHALLENGE so probe_addr stays unvalidated and challenge_pending clears.
    let _challenges = h.server.emit_with_dest(h.now);

    // Idle > quantum, then send a datagram ON the unvalidated current path (probe_addr, same
    // path_generation). This marks app_limited with this current-path packet's pn as boundary.
    h.now += Duration::from_millis(20);
    h.server
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xBB; 1100]), false)
        .unwrap();
    let curr_path_pkt = h
        .server
        .emit_with_dest(h.now)
        .into_iter()
        .find(|(dest, _)| *dest == probe_addr)
        .map(|(_, bytes)| bytes)
        .expect("server must send datagram on unvalidated probe_addr");
    assert_eq!(lock(&server_obs).last_sent_limited(), Some(true));
    assert!(app_limited(h.server.conn().congestion_state()));

    // Client receives curr_path_pkt (which carries PATH_CHALLENGE while probe_addr is unvalidated).
    // Drop client's first reply packet (which pops PATH_RESPONSE), then let client's PTO re-emit
    // an ACK for curr_path_pkt with no PATH_RESPONSE so probe_addr stays unvalidated on receipt.
    let cli_recv = h.now + h.one_way;
    h.client.inbound.push_back((cli_recv, curr_path_pkt));
    h.client.ingest(cli_recv, h.server.addr);
    h.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xAC; 1100]), false)
        .unwrap();
    let _dropped_path_response = h.client.emit(cli_recv);
    let ack_t = h.client.conn().poll_timeout().unwrap();
    h.client.conn().handle_timeout(ack_t);
    let cli_acks = h.client.emit(ack_t);
    assert!(!cli_acks.is_empty());
    let srv_acks_before = h.server.conn().stats().frame_rx.acks;
    let srv_resp_before = h.server.conn().stats().frame_rx.path_response;
    h.now = ack_t + h.one_way;
    for ack in &cli_acks {
        h.server.inbound.push_back((h.now, ack.clone()));
    }
    h.server.ingest(h.now, probe_addr);
    assert!(
        h.server.conn().stats().frame_rx.acks > srv_acks_before,
        "server must process the ACK frame for curr_path_pkt"
    );
    assert_eq!(
        h.server.conn().stats().frame_rx.path_response,
        srv_resp_before,
        "probe_addr must remain unvalidated"
    );
    assert!(
        app_limited(h.server.conn().congestion_state()),
        "ACK for current-path packet during path validation must not clear app_limited"
    );

    // Subtest B: failed path validation rolls back to old_addr; an ACK for a packet sent on the
    // failed probe_addr must arrive as Acked(_, None).
    h.server
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xBC; 1100]), false)
        .unwrap();
    let failed_path_pkt = h
        .server
        .emit_with_dest(h.now)
        .into_iter()
        .find(|(dest, _)| *dest == probe_addr)
        .map(|(_, bytes)| bytes)
        .expect("server must send packet on probe_addr");

    // Advance past PathValidation timeout (3 * PTO) without PATH_RESPONSE -> rollback to old_addr.
    h.now += Duration::from_secs(10);
    let _ = h.server.emit_with_dest(h.now);
    assert_eq!(h.server.conn().remote_address(), old_addr);

    let records_before = lock(&server_obs).ack_records.len();
    let cli_recv2 = h.now + h.one_way;
    h.client.inbound.push_back((cli_recv2, failed_path_pkt));
    h.client.ingest(cli_recv2, h.server.addr);
    let ack_t2 = cli_recv2 + Duration::from_millis(30);
    let late_acks = h.client.emit(ack_t2);
    assert!(!late_acks.is_empty());
    h.now = ack_t2 + h.one_way;
    for ack in late_acks {
        h.server.inbound.push_back((h.now, ack));
    }
    h.server.ingest(h.now, old_addr);
    {
        let obs = lock(&server_obs);
        let new_entries = &obs.ack_records[records_before..];
        assert!(
            !new_entries.is_empty() && new_entries.iter().all(|&has| !has),
            "rollback must strip delivery records from failed-path packets: {new_entries:?}"
        );
    }

    // Subtest C: validated migration to new_addr ignores delayed ACK for old_addr packet.
    // Zero-length client CID keeps old_path_pkt decryptable after migration without CID retirement.
    struct ZeroCid;
    impl ConnectionIdGenerator for ZeroCid {
        fn generate_cid(&mut self) -> ConnectionId {
            ConnectionId::new(&[])
        }
        fn cid_len(&self) -> usize {
            0
        }
        fn cid_lifetime(&self) -> Option<Duration> {
            None
        }
    }
    let mut client_ep_cfg = EndpointConfig::default();
    client_ep_cfg.cid_generator(|| Box::new(ZeroCid));
    let server_obs2 = Arc::new(Mutex::new(Observations::default()));
    let mut server_transport2 = TransportConfig::default();
    server_transport2
        .max_idle_timeout(None)
        .mtu_discovery_config(None)
        .congestion_controller_factory(Arc::new(ObservingFactory {
            inner: BbrProfile::Standard.hysteria2_factory(40 * 1200),
            obs: server_obs2.clone(),
        }));
    let mut client_transport2 = TransportConfig::default();
    client_transport2.mtu_discovery_config(None);
    let mut h2 = BbrHarness::with_endpoint_and_configs(
        bbr_factory(BbrProfile::Standard, 40 * 1200),
        Duration::from_millis(20),
        Duration::from_millis(1),
        Handshake::Direct,
        client_ep_cfg,
        client_transport2,
        server_transport2,
    );
    h2.drain();
    let old_addr2 = h2.client.addr;

    h2.server
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xCC; 1100]), false)
        .unwrap();
    let old_path_pkt = h2
        .server
        .emit_with_dest(h2.now)
        .into_iter()
        .find(|(dest, _)| *dest == old_addr2)
        .map(|(_, bytes)| bytes)
        .expect("server must send datagram on old_addr");

    // Client migrates to new_addr immediately so path_resps measures RTT = 10 ms and
    // old_path_pkt's age (10 ms) stays below time_threshold (9/8 * 10 ms = 11.25 ms).
    h2.client
        .conn()
        .datagrams()
        .send(Bytes::from(vec![0xDD; 1100]), false)
        .unwrap();
    let mig2 = h2.client.emit(h2.now).pop().unwrap();
    h2.server.inbound.push_back((h2.now, mig2));
    h2.server.ingest(h2.now, new_addr);
    let srv_mig_pkts = h2.server.emit_with_dest(h2.now);
    let cli_t = h2.now + Duration::from_millis(5);
    for (dest, pkt) in srv_mig_pkts {
        if dest == new_addr {
            h2.client.inbound.push_back((cli_t, pkt));
        }
    }
    h2.client.ingest(cli_t, h2.server.addr);
    let path_resps = h2.client.emit(cli_t);
    assert!(!path_resps.is_empty());
    h2.now = cli_t + Duration::from_millis(5);
    for pkt in path_resps {
        h2.server.inbound.push_back((h2.now, pkt));
    }
    h2.server.ingest(h2.now, new_addr);
    assert_eq!(h2.server.conn().remote_address(), new_addr);

    // Deliver the delayed old_addr packet to client now, and return its ACK from validated new_addr.
    let records_before_mig = lock(&server_obs2).ack_records.len();
    let cli_t2 = h2.now + Duration::from_millis(1);
    h2.client.inbound.push_back((cli_t2, old_path_pkt));
    h2.client.ingest(cli_t2, h2.server.addr);
    let ack_t3 = cli_t2 + Duration::from_millis(30);
    let old_acks = h2.client.emit(ack_t3);
    assert!(!old_acks.is_empty());
    h2.now = ack_t3 + Duration::from_millis(5);
    for ack in old_acks {
        h2.server.inbound.push_back((h2.now, ack));
    }
    h2.server.ingest(h2.now, new_addr);
    let obs = lock(&server_obs2);
    let mig_entries = &obs.ack_records[records_before_mig..];
    assert!(
        !mig_entries.is_empty() && mig_entries.iter().all(|&has| !has),
        "migrated path must strip delivery records from old-path packets: {mig_entries:?}"
    );
}

#[test]
fn bottleneck_bulk_transfer_paces_drain_and_tracks_link_rate() {
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Phase {
        Startup,
        Drain,
        ProbeUp,
        ProbeDown,
        Other,
    }
    #[derive(Default)]
    struct PhaseStats {
        bytes: u64,
        dur: Duration,
    }
    impl PhaseStats {
        fn rate_bps(&self) -> f64 {
            self.bytes as f64 / self.dur.as_secs_f64()
        }
    }

    let link_bps: u64 = 1_200_000; // 1.2 MB/s = 9.6 Mbit/s
    let one_way = Duration::from_millis(20); // 40 ms base RTT -> 48 KB BDP
    let mut h = BbrHarness::connect(
        bbr_factory(BbrProfile::Standard, 32 * 1200),
        one_way,
        Duration::from_millis(1),
        Handshake::Direct,
    );

    let start = h.now;
    let end = start + Duration::from_secs(4);
    let mut startup = PhaseStats::default();
    let mut drain = PhaseStats::default();
    let mut probe_up = PhaseStats::default();
    let mut probe_down = PhaseStats::default();
    let mut steady_bws = Vec::new();
    let mut prev_t = start;
    let mut active_phase = Phase::Startup;
    let mut fwd_last_finish: Option<Instant> = None;
    let mut span_entry_backlog = Duration::ZERO;
    let mut drain_spans: Vec<(Duration, Duration)> = Vec::new();
    let mut probe_down_spans: Vec<(Duration, Duration)> = Vec::new();

    let backlog_at = |t: Instant, last_finish: Option<Instant>| {
        last_finish.map_or(Duration::ZERO, |f| f.saturating_duration_since(t + one_way))
    };

    while h.now < end {
        // Attribute the elapsed interval [prev_t, h.now) to the phase that was active during it.
        let dt = h.now.saturating_duration_since(prev_t);
        prev_t = h.now;
        match active_phase {
            Phase::Startup => startup.dur += dt,
            Phase::Drain => drain.dur += dt,
            Phase::ProbeUp => probe_up.dur += dt,
            Phase::ProbeDown => probe_down.dur += dt,
            Phase::Other => {}
        }

        h.client.ingest(h.now, h.server.addr);
        h.server.ingest(h.now, h.client.addr);
        drain_recv(&mut h.server, h.stream);
        let _ = h.client.conn().send_stream(h.stream).write(&h.chunk);

        let state = lock(&h.obs).last_state.clone().unwrap_or_default();
        let in_probe_bw = state.contains("mode: ProbeBw");
        let next_phase = if state.contains("mode: Startup") {
            Phase::Startup
        } else if state.contains("mode: Drain") {
            Phase::Drain
        } else if in_probe_bw && state.contains("pacing_gain: 1.25") {
            Phase::ProbeUp
        } else if in_probe_bw && state.contains("pacing_gain: 0.75") {
            Phase::ProbeDown
        } else {
            Phase::Other
        };
        if next_phase != active_phase {
            // Read queue backlog at the exact phase boundary even when no packet is emitted there.
            let b = backlog_at(h.now, fwd_last_finish);
            match active_phase {
                Phase::Drain => drain_spans.push((span_entry_backlog, b)),
                Phase::ProbeDown => probe_down_spans.push((span_entry_backlog, b)),
                _ => {}
            }
            if matches!(next_phase, Phase::Drain | Phase::ProbeDown) {
                span_entry_backlog = b;
            }
            active_phase = next_phase;
        }

        let mut sent_now = 0u64;
        for pkt in h.client.emit(h.now) {
            sent_now += pkt.len() as u64;
            let serial =
                Duration::from_nanos((pkt.len() as u128 * 1_000_000_000 / link_bps as u128) as u64);
            let base = h.now + one_way;
            let pkt_start = fwd_last_finish.map_or(base, |prev_finish| prev_finish.max(base));
            let finish = pkt_start + serial;
            fwd_last_finish = Some(finish);
            h.server.inbound.push_back((finish, pkt));
        }
        match active_phase {
            Phase::Startup => startup.bytes += sent_now,
            Phase::Drain => drain.bytes += sent_now,
            Phase::ProbeUp => probe_up.bytes += sent_now,
            Phase::ProbeDown => probe_down.bytes += sent_now,
            Phase::Other => {}
        }

        for pkt in h.server.emit(h.now) {
            enqueue_on_link(
                &mut h.client.inbound,
                h.now,
                one_way,
                Duration::from_micros(50),
                pkt,
            );
        }

        if in_probe_bw && h.now > start + Duration::from_secs(2) {
            steady_bws.push(parse_max_bandwidth(&state));
        }

        let Some(next) = h
            .client
            .next_time()
            .into_iter()
            .chain(h.server.next_time())
            .min()
        else {
            break;
        };
        h.now = next.max(h.now + Duration::from_micros(250));
    }

    let final_b = backlog_at(h.now, fwd_last_finish);
    match active_phase {
        Phase::Drain => drain_spans.push((span_entry_backlog, final_b)),
        Phase::ProbeDown => probe_down_spans.push((span_entry_backlog, final_b)),
        _ => {}
    }

    // Drain checked independently: continuous span shows strict net backlog drop from entry to
    // exit, and actual send rate drops below Startup and link rate.
    assert!(
        drain_spans
            .iter()
            .any(|&(entry, exit)| entry > Duration::ZERO && exit < entry),
        "Drain did not show a net queue backlog drop within a continuous span: {drain_spans:?}"
    );
    assert!(
        !startup.dur.is_zero() && !drain.dur.is_zero() && drain.bytes > 0,
        "missing Startup ({:?}) or Drain ({:?}, {} B)",
        startup.dur,
        drain.dur,
        drain.bytes
    );
    let startup_rate = startup.rate_bps();
    let drain_rate = drain.rate_bps();
    assert!(
        drain_rate < startup_rate * 0.85 && drain_rate < link_bps as f64 * 0.95,
        "Drain send rate {drain_rate:.0} B/s did not slow down below Startup {startup_rate:.0} B/s and link {link_bps}"
    );

    // ProbeBW 0.75x checked independently: continuous span shows strict net backlog drop from
    // entry to exit (checked BEFORE send rate so a non-draining 0.75x fails here), and actual
    // send rate drops below ProbeUp and link rate.
    assert!(
        probe_down_spans
            .iter()
            .any(|&(entry, exit)| entry > Duration::ZERO && exit < entry),
        "ProbeBW 0.75x did not show a net queue backlog drop within a continuous span: {probe_down_spans:?}"
    );
    assert!(
        !probe_up.dur.is_zero()
            && probe_up.bytes > 0
            && !probe_down.dur.is_zero()
            && probe_down.bytes > 0,
        "missing ProbeBW ProbeUp ({:?}, {} B) or ProbeDown 0.75x ({:?}, {} B)",
        probe_up.dur,
        probe_up.bytes,
        probe_down.dur,
        probe_down.bytes
    );
    let probe_up_rate = probe_up.rate_bps();
    let probe_down_rate = probe_down.rate_bps();
    assert!(
        probe_down_rate < probe_up_rate * 0.85 && probe_down_rate < link_bps as f64 * 0.95,
        "ProbeBW 0.75x send rate {probe_down_rate:.0} B/s did not slow down below ProbeUp {probe_up_rate:.0} B/s and link {link_bps}"
    );

    assert!(
        !steady_bws.is_empty(),
        "no steady-state ProbeBw bandwidth samples"
    );
    let max_steady_bw = *steady_bws.iter().max().unwrap();
    let min_steady_bw = *steady_bws.iter().min().unwrap();
    assert!(
        max_steady_bw <= (link_bps as f64 * 1.1) as u64,
        "steady-state bandwidth {max_steady_bw} exceeded 1.1x link {link_bps}"
    );
    assert!(
        min_steady_bw >= (link_bps as f64 * 0.8) as u64,
        "steady-state bandwidth {min_steady_bw} fell below 0.8x link {link_bps}"
    );
}
