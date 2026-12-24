//! A QUIC server that rejects every ECH offer and answers with the `retry_configs` a test picks.
//! What the client offered is read back as the `config_id` of each handshake.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::disallowed_methods,
    reason = "test fixtures, assertions and a loopback socket"
)]

use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::waiters::Ticket;
use concord_common::{Address, BoxStream, DialCx, Initiator, NodeDialer, PacketBuf, PacketSession};
use concord_config::proxy::CommonOpts;
use concord_quic::{Hop, ObfsSpec, transport_config};
use concord_tls::{EchLookup, TlsOptions, TrustStore};
use quinn::crypto::rustls::QuicServerConfig;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, EchRetryConfigs, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use sha2::{Digest, Sha256};
use tokio_util::task::AbortOnDropHandle;

use super::{LinkTransport, QuicLink, client_endpoint_config, quic_crypto};
use crate::testing::{LoopbackHop, test_env_with};
use crate::util::lock;

const PUBLIC_NAME: &str = "ech.com";
const INNER_NAME: &str = "inner.test";
static LIST: &[u8] = include_bytes!("../../../../vendor/boring/test/echconfiglist");

fn list(config_id: u8) -> Vec<u8> {
    let mut list = LIST.to_vec();
    list[6] = config_id;
    list
}

type SelfSigned = rcgen::CertifiedKey<rcgen::KeyPair>;

fn self_signed(name: &str) -> SelfSigned {
    rcgen::generate_simple_self_signed(vec![name.to_owned()]).unwrap()
}

fn presented(made: &SelfSigned) -> Arc<CertifiedKey> {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    Arc::new(CertifiedKey::from_der(vec![made.cert.der().clone()], key, &provider).unwrap())
}

#[derive(Debug)]
struct Certificates {
    usual: Arc<CertifiedKey>,
    first: Mutex<VecDeque<Arc<CertifiedKey>>>,
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let next = lock(&self.first).pop_front();
        Some(next.unwrap_or_else(|| self.usual.clone()))
    }
}

#[derive(Debug, Default)]
struct Answers {
    send: Mutex<Option<Vec<u8>>>,
    first: Mutex<VecDeque<Vec<u8>>>,
    offered: Mutex<Vec<Option<u8>>>,
    delays: Mutex<VecDeque<Duration>>,
}

impl EchRetryConfigs for Answers {
    fn answer(&self, offered: Option<u8>) -> Option<Vec<u8>> {
        lock(&self.offered).push(offered);
        let delay = lock(&self.delays).pop_front();
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        let first = lock(&self.first).pop_front();
        first.or_else(|| lock(&self.send).clone())
    }
}

struct Server {
    port: u16,
    certificate: String,
    leaf: Vec<u8>,
    certificates: Arc<Certificates>,
    answers: Arc<Answers>,
    _accepting: AbortOnDropHandle<()>,
}

impl Server {
    fn start() -> Server {
        Server::named(PUBLIC_NAME)
    }

    fn named(name: &str) -> Server {
        let made = self_signed(name);
        let certificates = Arc::new(Certificates {
            usual: presented(&made),
            first: Mutex::default(),
        });
        let answers = Arc::new(Answers::default());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(certificates.clone());
        tls.alpn_protocols = vec![b"h3".to_vec()];
        tls.ech_retry_configs = Some(answers.clone());
        let config = quinn::ServerConfig::with_crypto(Arc::new(
            QuicServerConfig::try_from(Arc::new(tls)).unwrap(),
        ));
        let endpoint = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
        let port = endpoint.local_addr().unwrap().port();
        let accepting = tokio::spawn(async move {
            let mut handshakes = tokio::task::JoinSet::new();
            while let Some(incoming) = endpoint.accept().await {
                handshakes.spawn(async move {
                    let _ = incoming.await;
                });
            }
        });
        Server {
            port,
            certificate: made.cert.pem(),
            leaf: made.cert.der().to_vec(),
            certificates,
            answers,
            _accepting: AbortOnDropHandle::new(accepting),
        }
    }

    fn answer(&self, list: Option<Vec<u8>>) {
        *lock(&self.answers.send) = list;
    }

    fn link(&self, options: TlsOptions, trusted: &str) -> QuicLink {
        let options = TlsOptions {
            server_name: Some(INNER_NAME.to_owned()),
            ..options
        };
        let trust = TrustStore::new(trusted.as_bytes(), Vec::new());
        QuicLink {
            egress: crate::node::Egress::new("q", &Default::default()),
            server: Address::new("127.0.0.1", self.port),
            server_name: Some(INNER_NAME.to_owned()),
            crypto: quic_crypto(&options, trust, &["h3"]).unwrap(),
            transport: LinkTransport::Fixed(Arc::new(transport_config())),
            obfs: ObfsSpec::None,
            hop: None,
            tasks: crate::testing::test_tasks(),
        }
    }

    fn pin(&self) -> Option<String> {
        Some(hex::encode(Sha256::digest(&self.leaf)))
    }

    fn fixed(&self) -> QuicLink {
        let options = TlsOptions {
            ech_config_list: Some(list(0)),
            ..TlsOptions::default()
        };
        self.link(options, &self.certificate)
    }

    /// The `config_id` of each handshake of one dial, which this server always fails.
    async fn dial(&self, link: &QuicLink) -> (Vec<Option<u8>>, io::Error) {
        let env = crate::testing::test_env();
        let cx = DialCx::new(&env, Initiator::Other, None);
        let err = link.connect(&cx).await.err().unwrap();
        (std::mem::take(&mut *lock(&self.answers.offered)), err)
    }

    async fn rejected(&self, link: &QuicLink) -> Vec<Option<u8>> {
        let (offered, err) = self.dial(link).await;
        assert!(
            err.to_string()
                .contains("ServerRejectedEncryptedClientHello"),
            "{err}"
        );
        offered
    }
}

#[tokio::test]
async fn a_rejected_offer_is_retried_once_with_the_servers_list() {
    let server = Server::start();
    let link = server.fixed();
    server.answer(Some(list(1)));
    assert_eq!(server.rejected(&link).await, [Some(0), Some(1)]);
}

#[tokio::test]
async fn later_dials_offer_the_servers_list() {
    let server = Server::start();
    let link = server.fixed();
    server.answer(Some(list(1)));
    server.rejected(&link).await;
    server.answer(None);
    assert_eq!(server.rejected(&link).await, [Some(1)]);
}

#[tokio::test]
async fn a_server_that_rotates_again_is_retried_again() {
    let server = Server::start();
    let link = server.fixed();
    server.answer(Some(list(1)));
    server.rejected(&link).await;
    server.answer(Some(list(2)));
    assert_eq!(server.rejected(&link).await, [Some(1), Some(2)]);
}

#[tokio::test]
async fn a_rejection_without_a_list_is_not_retried() {
    let server = Server::start();
    let link = server.fixed();
    assert_eq!(server.rejected(&link).await, [Some(0)]);
}

/// Two dials, so that a list taken by the first would show in the second's offer.
async fn takes_no_list(server: &Server, options: TlsOptions, trusted: &str) {
    let link = server.link(options, trusted);
    server.answer(Some(list(1)));
    for _ in 0..2 {
        let (offered, err) = server.dial(&link).await;
        assert_eq!(offered, [Some(0)], "{err}");
        assert!(
            !err.to_string()
                .contains("ServerRejectedEncryptedClientHello"),
            "{err}"
        );
    }
}

fn offering(options: TlsOptions) -> TlsOptions {
    TlsOptions {
        ech_config_list: Some(list(0)),
        ..options
    }
}

#[tokio::test]
async fn a_list_from_a_server_that_fails_verification_is_not_used() {
    let server = Server::start();
    let other = self_signed(PUBLIC_NAME).cert.pem();
    takes_no_list(&server, offering(TlsOptions::default()), &other).await;
}

#[tokio::test]
async fn skip_cert_verify_does_not_admit_a_retry_list() {
    let server = Server::start();
    let other = self_signed(PUBLIC_NAME).cert.pem();
    let options = TlsOptions {
        skip_cert_verify: true,
        ..TlsOptions::default()
    };
    takes_no_list(&server, offering(options), &other).await;
}

#[tokio::test]
async fn name_cert_verify_does_not_admit_a_retry_list() {
    let server = Server::named("other.test");
    let options = TlsOptions {
        name_cert_verify: Some("other.test".to_owned()),
        ..TlsOptions::default()
    };
    takes_no_list(&server, offering(options), &server.certificate).await;
}

#[tokio::test]
async fn a_certificate_pin_does_not_admit_a_retry_list() {
    let server = Server::start();
    let other = self_signed(PUBLIC_NAME).cert.pem();
    let options = TlsOptions {
        fingerprint: server.pin(),
        ..TlsOptions::default()
    };
    takes_no_list(&server, offering(options), &other).await;
}

#[tokio::test]
async fn a_server_verified_for_the_public_name_is_retried_under_each_policy() {
    for policy in ["skip", "name", "pin"] {
        let server = Server::start();
        let options = match policy {
            "skip" => TlsOptions {
                skip_cert_verify: true,
                ..TlsOptions::default()
            },
            "name" => TlsOptions {
                name_cert_verify: Some("other.test".to_owned()),
                ..TlsOptions::default()
            },
            _ => TlsOptions {
                fingerprint: server.pin(),
                ..TlsOptions::default()
            },
        };
        let link = server.link(offering(options), &server.certificate);
        server.answer(Some(list(1)));
        let (offered, err) = server.dial(&link).await;
        assert_eq!(offered, [Some(0), Some(1)], "{policy}: {err}");
    }
}

#[tokio::test]
async fn a_second_rejection_is_verified_for_the_public_name_too() {
    let server = Server::start();
    let options = TlsOptions {
        skip_cert_verify: true,
        ..TlsOptions::default()
    };
    let link = server.link(offering(options), &server.certificate);
    lock(&server.certificates.first).extend([
        server.certificates.usual.clone(),
        presented(&self_signed(PUBLIC_NAME)),
    ]);
    lock(&server.answers.first).push_back(list(1));
    server.answer(Some(list(2)));
    let (offered, err) = server.dial(&link).await;
    assert_eq!(offered, [Some(0), Some(1)], "{err}");
    server.answer(None);
    assert_eq!(server.rejected(&link).await, [Some(1)]);
}

#[tokio::test]
async fn a_handshake_on_a_callers_socket_takes_only_a_verified_list() {
    for verified in [false, true] {
        let server = Server::start();
        let options = TlsOptions {
            skip_cert_verify: true,
            ..TlsOptions::default()
        };
        let trusted = if verified {
            server.certificate.clone()
        } else {
            self_signed(PUBLIC_NAME).cert.pem()
        };
        let link = server.link(offering(options), &trusted);
        server.answer(Some(list(1)));
        let env = crate::testing::test_env();
        let cx = DialCx::new(&env, Initiator::Other, None);
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let remote = SocketAddr::from((Ipv4Addr::LOCALHOST, server.port));
        assert!(link.connect_on(&cx, socket, remote).await.is_err());
        assert_eq!(
            std::mem::take(&mut *lock(&server.answers.offered)),
            [Some(0)]
        );
        server.answer(None);
        let (offered, err) = server.dial(&link).await;
        assert_eq!(offered, [Some(u8::from(verified))], "{err}");
    }
}

#[tokio::test]
async fn every_entry_point_retries_a_rejected_offer() {
    let env = crate::testing::test_env();
    let cx = DialCx::new(&env, Initiator::Other, None);
    for entry in ["connect", "connect_endpoint", "connect_any"] {
        let server = Server::start();
        let link = server.fixed();
        server.answer(Some(list(1)));
        let dialed = match entry {
            "connect" => link.connect(&cx).await,
            "connect_endpoint" => link.connect_endpoint(&cx, client_endpoint_config()).await,
            _ => link.connect_any(&cx).await,
        };
        assert!(dialed.is_err(), "{entry}");
        assert_eq!(
            *lock(&server.answers.offered),
            [Some(0), Some(1)],
            "{entry}"
        );
    }
}

/// Each port is a server of its own, so a retry that drew again would show at the other one.
#[tokio::test]
async fn the_retry_keeps_the_port_the_first_handshake_drew() {
    let servers = [Server::start(), Server::start()];
    let trusted = format!("{}{}", servers[0].certificate, servers[1].certificate);
    for server in &servers {
        server.answer(Some(list(1)));
    }
    let env = crate::testing::test_env();
    let cx = DialCx::new(&env, Initiator::Other, None);
    for _ in 0..16 {
        let mut link = servers[0].link(offering(TlsOptions::default()), &trusted);
        link.hop = Some(Hop {
            ports: servers.iter().map(|server| server.port).collect(),
            min: Duration::from_secs(3600),
            max: Duration::from_secs(3600),
        });
        assert!(link.connect(&cx).await.is_err());
        let mut offered = servers
            .each_ref()
            .map(|server| std::mem::take(&mut *lock(&server.answers.offered)));
        offered.sort();
        assert_eq!(offered, [vec![], vec![Some(0), Some(1)]]);
    }
}

/// A `dialer-proxy` that carries the first handshake and stalls the second, either before it
/// hands out a session or with one that delivers nothing. It stops the clock first: what is
/// left of the dial waits on timers alone.
struct StallingHop {
    hop: LoopbackHop,
    asked: AtomicUsize,
    silent: bool,
}

#[async_trait]
impl NodeDialer for StallingHop {
    async fn dial_via(&self, name: &str, cx: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        self.hop.dial_via(name, cx, dst).await
    }

    async fn associate_via(
        &self,
        name: &str,
        cx: &DialCx<'_>,
        hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
            return self.hop.associate_via(name, cx, hint).await;
        }
        tokio::time::pause();
        if !self.silent {
            std::future::pending::<()>().await;
        }
        Ok(Arc::new(Silent))
    }
}

struct Silent;

impl PacketSession for Silent {
    fn poll_send_with(
        &self,
        _: &mut Context<'_>,
        _: Option<&mut Ticket>,
        _: &mut PacketBuf,
        _: &Address,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_recv(&self, _: &mut Context<'_>, _: &mut PacketBuf) -> Poll<io::Result<Address>> {
        Poll::Pending
    }
}

/// The rejection takes 2 s of the 5 s a dial without a deadline gets, so a retry that took a
/// deadline of its own would end at 7 s.
async fn a_stalled_retry_ends_at_the_first_deadline(silent: bool) {
    let server = Server::start();
    let hop = Arc::new(StallingHop {
        hop: LoopbackHop::default(),
        asked: AtomicUsize::new(0),
        silent,
    });
    let env = test_env_with(hop.clone());
    let cx = DialCx::new(&env, Initiator::Other, None);
    let mut link = server.fixed();
    let carried = CommonOpts {
        dialer_proxy: "hop".to_owned(),
        ..CommonOpts::default()
    };
    link.egress = crate::node::Egress::new("q", &carried);
    server.answer(Some(list(1)));
    lock(&server.answers.delays).push_back(Duration::from_secs(2));
    let began = tokio::time::Instant::now();
    let dialed = tokio::time::timeout(Duration::from_secs(20), link.connect(&cx)).await;
    let took = began.elapsed();
    let err = dialed
        .expect("the dial outlived its deadline")
        .err()
        .unwrap();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert_eq!(hop.asked.load(Ordering::SeqCst), 2);
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[tokio::test]
async fn a_carrier_that_stalls_the_retry_is_cut_at_the_first_handshakes_deadline() {
    a_stalled_retry_ends_at_the_first_deadline(false).await;
}

#[tokio::test]
async fn the_retry_runs_inside_the_first_handshakes_deadline() {
    a_stalled_retry_ends_at_the_first_deadline(true).await;
}

#[derive(Debug)]
struct Lookup(Mutex<Vec<u8>>);

#[async_trait]
impl EchLookup for Lookup {
    async fn config_list(&self, _: &str) -> io::Result<Vec<u8>> {
        Ok(lock(&self.0).clone())
    }
}

#[tokio::test]
async fn a_looked_up_list_is_not_replaced_from_an_unverified_server() {
    let server = Server::start();
    let other = self_signed(PUBLIC_NAME).cert.pem();
    let options = TlsOptions {
        skip_cert_verify: true,
        ech_lookup: Some(Arc::new(Lookup(Mutex::new(list(0))))),
        ..TlsOptions::default()
    };
    takes_no_list(&server, options, &other).await;
}

#[tokio::test]
async fn a_looked_up_list_gives_way_to_the_servers_until_the_lookup_changes() {
    let server = Server::start();
    let record = Arc::new(Lookup(Mutex::new(list(0))));
    let options = TlsOptions {
        ech_lookup: Some(record.clone()),
        ..TlsOptions::default()
    };
    let link = server.link(options, &server.certificate);
    server.answer(Some(list(1)));
    assert_eq!(server.rejected(&link).await, [Some(0), Some(1)]);
    server.answer(None);
    assert_eq!(server.rejected(&link).await, [Some(1)]);
    *lock(&record.0) = list(3);
    assert_eq!(server.rejected(&link).await, [Some(3)]);
}
