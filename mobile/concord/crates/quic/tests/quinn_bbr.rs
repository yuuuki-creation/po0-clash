// The excluded vendor crate shares the workspace test gate and target through its actual source.
#![allow(
    clippy::indexing_slicing,
    dead_code,
    unused_imports,
    reason = "compiles vendored quinn-proto BBR source directly to run its internal unit tests"
)]

pub use std::time::{Duration, Instant};

pub mod connection {
    use std::any::Any;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::{Arc, OnceLock};

    use bytes::BytesMut;
    use quinn_proto::congestion::{
        AckedSendTime, BbrConfig, Controller, ControllerFactory, ControllerMetrics, DeliveryRecord,
        PacketSent,
    };
    use quinn_proto::crypto::rustls::{QuicClientConfig, QuicServerConfig};
    use quinn_proto::{
        ClientConfig, DatagramEvent, EcnCodepoint, Endpoint, ServerConfig, TransportConfig,
    };

    pub use quinn_proto::RttEstimator;

    pub trait TestRttEstimator {
        fn new(initial_rtt: super::Duration) -> Self;
    }

    impl TestRttEstimator for RttEstimator {
        fn new(initial_rtt: super::Duration) -> Self {
            capture_rtt(initial_rtt)
        }
    }

    struct CaptureFactory(Arc<OnceLock<RttEstimator>>);
    struct CaptureController {
        inner: Box<dyn Controller>,
        slot: Arc<OnceLock<RttEstimator>>,
    }

    impl ControllerFactory for CaptureFactory {
        fn build(self: Arc<Self>, now: super::Instant, current_mtu: u16) -> Box<dyn Controller> {
            Box::new(CaptureController {
                inner: Arc::new(BbrConfig::default()).build(now, current_mtu),
                slot: self.0.clone(),
            })
        }
    }

    impl Controller for CaptureController {
        fn on_packet_sent(
            &mut self,
            now: super::Instant,
            packet: PacketSent,
        ) -> Option<DeliveryRecord> {
            self.inner.on_packet_sent(now, packet)
        }

        fn on_ack(
            &mut self,
            now: super::Instant,
            sent: AckedSendTime,
            bytes: u64,
            app_limited: bool,
            rtt: &RttEstimator,
        ) {
            let _ = self.slot.set(*rtt);
            self.inner.on_ack(now, sent, bytes, app_limited, rtt);
        }

        fn on_end_acks(
            &mut self,
            now: super::Instant,
            in_flight: u64,
            prior_in_flight: u64,
            path_min_rtt: Option<super::Duration>,
            next_packet_numbers: [u64; 3],
        ) {
            self.inner.on_end_acks(
                now,
                in_flight,
                prior_in_flight,
                path_min_rtt,
                next_packet_numbers,
            )
        }

        fn on_congestion_event(
            &mut self,
            now: super::Instant,
            sent: super::Instant,
            is_persistent: bool,
            lost: u64,
        ) {
            self.inner
                .on_congestion_event(now, sent, is_persistent, lost);
        }

        fn on_mtu_update(&mut self, new_mtu: u16) {
            self.inner.on_mtu_update(new_mtu);
        }

        fn window(&self) -> u64 {
            self.inner.window()
        }

        fn metrics(&self, path_min_rtt: Option<super::Duration>) -> ControllerMetrics {
            self.inner.metrics(path_min_rtt)
        }

        fn clone_box(&self) -> Box<dyn Controller> {
            Box::new(Self {
                inner: self.inner.clone_box(),
                slot: self.slot.clone(),
            })
        }

        fn initial_window(&self) -> u64 {
            self.inner.initial_window()
        }

        fn into_any(self: Box<Self>) -> Box<dyn Any> {
            self
        }
    }

    fn capture_rtt(initial_rtt: super::Duration) -> RttEstimator {
        static RTT: OnceLock<RttEstimator> = OnceLock::new();
        *RTT.get_or_init(|| {
            let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let cert_der = rustls::pki_types::CertificateDer::from(cert.cert);
            let key_der =
                rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der())
                    .unwrap();
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let server_tls = rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert_der.clone()], key_der)
                .unwrap();
            let mut roots = rustls::RootCertStore::empty();
            roots.add(cert_der).unwrap();
            let client_tls = rustls::ClientConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();

            let slot = Arc::new(OnceLock::new());
            let mut client_transport = TransportConfig::default();
            client_transport
                .initial_rtt(initial_rtt)
                .congestion_controller_factory(Arc::new(CaptureFactory(slot.clone())));
            let server_cfg = ServerConfig::with_crypto(Arc::new(
                QuicServerConfig::try_from(server_tls).unwrap(),
            ));
            let mut client_cfg =
                ClientConfig::new(Arc::new(QuicClientConfig::try_from(client_tls).unwrap()));
            client_cfg.transport_config(Arc::new(client_transport));

            let mut client_ep = Endpoint::new(Default::default(), None, false, None);
            let mut server_ep =
                Endpoint::new(Default::default(), Some(Arc::new(server_cfg)), false, None);
            let mut now = super::Instant::now();
            let client_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 43001));
            let server_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 43002));
            let (_ch, mut client_conn) = client_ep
                .connect(now, client_cfg, server_addr, "localhost")
                .unwrap();
            let mut server_conn = None;
            let mut buf = Vec::new();
            let mut resp = Vec::new();

            for _ in 0..8 {
                if let Some(rtt) = slot.get() {
                    return *rtt;
                }
                while let Some(tx) = client_conn.poll_transmit(now, 1, &mut buf) {
                    let pkt = BytesMut::from(&buf[..tx.size]);
                    buf.clear();
                    now += super::Duration::from_millis(20);
                    match server_ep.handle(
                        now,
                        client_addr,
                        None,
                        None::<EcnCodepoint>,
                        pkt,
                        &mut resp,
                    ) {
                        Some(DatagramEvent::NewConnection(inc)) => {
                            let (_, c) = server_ep.accept(inc, now, &mut resp, None).unwrap();
                            server_conn = Some(c);
                        }
                        Some(DatagramEvent::ConnectionEvent(_, ev)) => {
                            server_conn.as_mut().unwrap().handle_event(ev);
                        }
                        _ => {}
                    }
                }
                if let Some(sc) = server_conn.as_mut() {
                    while let Some(tx) = sc.poll_transmit(now, 1, &mut buf) {
                        let pkt = BytesMut::from(&buf[..tx.size]);
                        buf.clear();
                        now += super::Duration::from_millis(20);
                        if let Some(DatagramEvent::ConnectionEvent(_, ev)) = client_ep.handle(
                            now,
                            server_addr,
                            None,
                            None::<EcnCodepoint>,
                            pkt,
                            &mut resp,
                        ) {
                            client_conn.handle_event(ev);
                        }
                    }
                }
            }
            *slot
                .get()
                .expect("captured RttEstimator from handshake ACK")
        })
    }
}

#[path = "."]
pub mod congestion {
    pub const BASE_DATAGRAM_SIZE: u64 = 1200;
    pub use quinn_proto::congestion::{
        AckedSendTime, Controller, ControllerFactory, ControllerMetrics, DeliveryRecord,
        PacketSent, SpaceId,
    };

    #[path = "../../../vendor/quinn-proto/src/congestion/bbr/mod.rs"]
    pub mod bbr;
}
