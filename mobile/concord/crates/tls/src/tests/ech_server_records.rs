use std::io;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use concord_test_support::tcp_pair;
use rustls::crypto::cipher::{InboundOpaqueMessage, MessageDecrypter};
use rustls::pki_types::ServerName;
use rustls::{
    ClientConfig, ContentType, HandshakeKind, HandshakeType, ProtocolVersion, RootCertStore,
    SupportedCipherSuite,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::support::{Ca, Sealer, key_pem_of, pem_of};
use crate::policy::provider;
use crate::record::{test_decrypter, test_encrypter};
use crate::server::{
    Certs, ClientAuth, EchCerts, EchKeys, ServerOptions, ServerTls, TcpCerts, TlsServer,
};

use crate::server::testing::{accept_boring_fallback, accept_flushing_preface_to_records};

const PUBLIC_NAME: &str = "public.ech.test";
const INNER_NAME: &str = "inner.ech.test";

#[derive(Clone, Copy, Debug)]
enum ServerKind {
    Rustls,
    BoringEch,
    BoringEchFallback,
}

fn build_server(kind: ServerKind, leaf: &super::support::Leaf) -> (TlsServer, Option<Vec<u8>>) {
    let cert_pem = pem_of(leaf.leaf_der());
    let key_pem = key_pem_of(&leaf.key_der);
    let (certs, ech_list): (TcpCerts, _) = match kind {
        ServerKind::Rustls => (
            Arc::new(Certs::new(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap()).into(),
            None,
        ),
        ServerKind::BoringEch | ServerKind::BoringEchFallback => {
            let (list_b64, pem) = concord_test_support::ech::FIRST;
            let keys = Arc::new(EchKeys::new(pem.as_bytes()).unwrap());
            let certs =
                Arc::new(EchCerts::new(cert_pem.as_bytes(), key_pem.as_bytes(), keys).unwrap());
            (certs.into(), Some(STANDARD.decode(list_b64).unwrap()))
        }
    };
    let options = ServerOptions {
        certs,
        client_auth: ClientAuth::None,
        client_ca_pem: None,
        alpn: vec![],
    };
    (TlsServer::new(&options).unwrap(), ech_list)
}

async fn accept_kind(
    kind: ServerKind,
    server: &TlsServer,
    tcp: TcpStream,
) -> io::Result<ServerTls<TcpStream>> {
    match kind {
        ServerKind::BoringEchFallback => accept_boring_fallback(server, tcp).await,
        _ => server.accept(tcp).await,
    }
}

struct Opener {
    decrypter: Box<dyn MessageDecrypter>,
    seq: u64,
}

impl Opener {
    async fn read_record(&mut self, tcp: &mut TcpStream) -> (ContentType, Vec<u8>) {
        let mut head = [0u8; 5];
        timeout(Duration::from_secs(5), tcp.read_exact(&mut head))
            .await
            .unwrap()
            .unwrap();
        let typ = ContentType::from(head[0]);
        let version = ProtocolVersion::from(u16::from_be_bytes([head[1], head[2]]));
        let len = usize::from(u16::from_be_bytes([head[3], head[4]]));
        let mut body = vec![0u8; len];
        timeout(Duration::from_secs(5), tcp.read_exact(&mut body))
            .await
            .unwrap()
            .unwrap();
        let plain = self
            .decrypter
            .decrypt(InboundOpaqueMessage::new(typ, version, &mut body), self.seq)
            .unwrap();
        self.seq += 1;
        (plain.typ, plain.payload.to_vec())
    }
}

pub(super) fn ech_connector(
    ca: &Ca,
    ech_list: Vec<u8>,
    resumption: bool,
) -> tokio_rustls::TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(ca.der.clone()).unwrap();
    let ech_cfg = rustls::client::EchConfig::new(
        rustls_pki_types::EchConfigListBytes::from(ech_list),
        rustls::crypto::aws_lc_rs::hpke::ALL_SUPPORTED_SUITES,
    )
    .unwrap();
    let mut cfg = ClientConfig::builder_with_provider(provider())
        .with_ech(rustls::client::EchMode::Enable(ech_cfg))
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    if !resumption {
        cfg.resumption = rustls::client::Resumption::disabled();
    }
    cfg.enable_secret_extraction = true;
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

async fn open_raw_ech_session(
    server: &TlsServer,
    connector: &tokio_rustls::TlsConnector,
) -> (
    TcpStream,
    Sealer,
    Opener,
    rustls::kernel::KernelConnection<rustls::client::ClientConnectionData>,
    SupportedCipherSuite,
    ServerTls<TcpStream>,
) {
    let (client_tcp, server_tcp) = tcp_pair().await;
    let name = ServerName::try_from(INNER_NAME).unwrap();
    let (client, served) = tokio::join!(
        connector.connect(name, client_tcp),
        server.accept(server_tcp)
    );
    let (client, served) = (client.unwrap(), served.unwrap());
    assert!(served.is_record());
    let (tcp, conn) = client.into_inner();
    let (secrets, kernel) = conn.dangerous_into_kernel_connection().unwrap();
    let suite = kernel.negotiated_cipher_suite();
    let sealer = Sealer {
        encrypter: test_encrypter(suite, secrets.tx.1, secrets.tx.0).unwrap(),
        seq: secrets.tx.0,
    };
    let opener = Opener {
        decrypter: test_decrypter(suite, secrets.rx.1).unwrap(),
        seq: secrets.rx.0,
    };
    (tcp, sealer, opener, kernel, suite, served)
}

async fn send_key_update(
    tcp: &mut TcpStream,
    sealer: &mut Sealer,
    kernel: &mut rustls::kernel::KernelConnection<rustls::client::ClientConnectionData>,
    suite: SupportedCipherSuite,
    request: u8,
) {
    let msg = [u8::from(HandshakeType::KeyUpdate), 0, 0, 1, request];
    tcp.write_all(&sealer.seal(ContentType::Handshake, &msg))
        .await
        .unwrap();
    let (_, next_tx) = kernel.update_tx_secret().unwrap();
    sealer.encrypter = test_encrypter(suite, next_tx, 0).unwrap();
    sealer.seq = 0;
}

#[tokio::test]
async fn ordinary_ech_accept_replies_to_key_update_before_rekeying() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[PUBLIC_NAME, INNER_NAME]);
    let (server, ech_list) = build_server(ServerKind::BoringEch, &leaf);
    let connector = ech_connector(&ca, ech_list.unwrap(), false);
    let (mut tcp, mut sealer, mut opener, mut kernel, suite, mut served) =
        open_raw_ech_session(&server, &connector).await;

    send_key_update(&mut tcp, &mut sealer, &mut kernel, suite, 1).await;
    tcp.write_all(&sealer.seal(ContentType::ApplicationData, b"ping"))
        .await
        .unwrap();
    let mut got = [0u8; 4];
    timeout(Duration::from_secs(5), served.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got, b"ping");

    served.write_all(b"pong").await.unwrap();
    served.flush().await.unwrap();
    let (typ, payload) = opener.read_record(&mut tcp).await;
    assert_eq!(typ, ContentType::Handshake);
    assert_eq!(payload, [u8::from(HandshakeType::KeyUpdate), 0, 0, 1, 0]);
    let (_, next_rx) = kernel.update_rx_secret().unwrap();
    opener.decrypter = test_decrypter(suite, next_rx).unwrap();
    opener.seq = 0;
    let (typ, payload) = opener.read_record(&mut tcp).await;
    assert_eq!(typ, ContentType::ApplicationData);
    assert_eq!(payload, b"pong");
}

#[tokio::test]
async fn ordinary_ech_accept_caps_consecutive_key_updates_and_ignores_empty_appdata() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[PUBLIC_NAME, INNER_NAME]);
    let (server, ech_list) = build_server(ServerKind::BoringEch, &leaf);
    let connector = ech_connector(&ca, ech_list.unwrap(), false);
    let (mut tcp, mut sealer, _, mut kernel, suite, mut served) =
        open_raw_ech_session(&server, &connector).await;

    for _ in 0..32 {
        send_key_update(&mut tcp, &mut sealer, &mut kernel, suite, 0).await;
    }
    tcp.write_all(&sealer.seal(ContentType::ApplicationData, b"ok32"))
        .await
        .unwrap();
    let mut got32 = [0u8; 4];
    timeout(Duration::from_secs(5), served.read_exact(&mut got32))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got32, b"ok32");

    for _ in 0..32 {
        send_key_update(&mut tcp, &mut sealer, &mut kernel, suite, 0).await;
    }
    tcp.write_all(&sealer.seal(ContentType::ApplicationData, b"rst!"))
        .await
        .unwrap();
    let mut got_rst = [0u8; 4];
    timeout(Duration::from_secs(5), served.read_exact(&mut got_rst))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got_rst, b"rst!");

    for _ in 0..16 {
        send_key_update(&mut tcp, &mut sealer, &mut kernel, suite, 0).await;
    }
    tcp.write_all(&sealer.seal(ContentType::ApplicationData, b""))
        .await
        .unwrap();
    for _ in 0..17 {
        send_key_update(&mut tcp, &mut sealer, &mut kernel, suite, 0).await;
    }
    let err = timeout(Duration::from_secs(5), served.read(&mut [0u8; 1]))
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        err.to_string().contains("too many consecutive KeyUpdates"),
        "{err}"
    );
}

#[tokio::test]
async fn ordinary_ech_accept_rejects_record_interleaved_with_incomplete_handshake() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[PUBLIC_NAME, INNER_NAME]);
    let (server, ech_list) = build_server(ServerKind::BoringEch, &leaf);
    let connector = ech_connector(&ca, ech_list.unwrap(), false);
    let (mut tcp, mut sealer, _, _, _, mut served) =
        open_raw_ech_session(&server, &connector).await;

    tcp.write_all(&sealer.seal(
        ContentType::Handshake,
        &[u8::from(HandshakeType::KeyUpdate)],
    ))
    .await
    .unwrap();
    tcp.write_all(&sealer.seal(ContentType::ApplicationData, b"evil"))
        .await
        .unwrap();
    let err = timeout(Duration::from_secs(5), served.read(&mut [0u8; 1]))
        .await
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("interleaved"), "{err}");
}

#[tokio::test]
async fn rustls_and_boring_accept_agree_on_close_notify_and_truncation_eof() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[PUBLIC_NAME, INNER_NAME]);
    for kind in [
        ServerKind::Rustls,
        ServerKind::BoringEch,
        ServerKind::BoringEchFallback,
    ] {
        let (server, _) = build_server(kind, &leaf);
        let assert_handoff = |s: &ServerTls<TcpStream>| match kind {
            ServerKind::BoringEch => {
                assert!(s.is_record(), "{kind:?} must hand off to RecordStream")
            }
            ServerKind::BoringEchFallback => {
                assert!(!s.is_record(), "{kind:?} must exercise BoringSSL fallback")
            }
            ServerKind::Rustls => {}
        };
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            // The forced fallback has no TLS 1.3 traffic secrets. TLS 1.2 AEAD exports its
            // key block directly, and is covered by the real RecordStream handoff above.
            if matches!(kind, ServerKind::BoringEchFallback) && version == &rustls::version::TLS12 {
                continue;
            }
            let mut roots = RootCertStore::empty();
            roots.add(ca.der.clone()).unwrap();
            let mut cfg = ClientConfig::builder_with_provider(provider())
                .with_protocol_versions(&[version])
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            cfg.resumption = rustls::client::Resumption::disabled();
            let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));

            let (c_tcp, s_tcp) = tcp_pair().await;
            let name = ServerName::try_from(INNER_NAME).unwrap();
            let (c, s) = tokio::join!(
                connector.connect(name, c_tcp),
                accept_kind(kind, &server, s_tcp)
            );
            let (mut c, mut s) = (c.unwrap(), s.unwrap());
            assert_handoff(&s);
            c.write_all(b"half").await.unwrap();
            c.flush().await.unwrap();
            c.shutdown().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"half");
            let eof = timeout(Duration::from_secs(5), s.read(&mut [0u8; 1]))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(eof, 0, "{kind:?} {version:?} clean close_notify");

            let (c_tcp, s_tcp) = tcp_pair().await;
            let name = ServerName::try_from(INNER_NAME).unwrap();
            let (c, s) = tokio::join!(
                connector.connect(name, c_tcp),
                accept_kind(kind, &server, s_tcp)
            );
            let (mut c, mut s) = (c.unwrap(), s.unwrap());
            assert_handoff(&s);
            c.write_all(b"bare").await.unwrap();
            c.flush().await.unwrap();
            let (mut raw, _) = c.into_inner();
            raw.shutdown().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"bare");
            let err = timeout(Duration::from_secs(5), s.read(&mut [0u8; 1]))
                .await
                .unwrap()
                .unwrap_err();
            drop(raw);
            assert_eq!(
                err.kind(),
                io::ErrorKind::UnexpectedEof,
                "{kind:?} {version:?} bare record-boundary EOF: {err}"
            );

            let (c_tcp, s_tcp) = tcp_pair().await;
            let name = ServerName::try_from(INNER_NAME).unwrap();
            let (c, s) = tokio::join!(
                connector.connect(name, c_tcp),
                accept_kind(kind, &server, s_tcp)
            );
            let (mut c, mut s) = (c.unwrap(), s.unwrap());
            assert_handoff(&s);
            c.write_all(b"part").await.unwrap();
            c.flush().await.unwrap();
            let (mut raw, _) = c.into_inner();
            raw.write_all(&[23, 3, 3, 0, 32, 1, 2, 3]).await.unwrap();
            raw.shutdown().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"part");
            let err = timeout(Duration::from_secs(5), s.read(&mut [0u8; 1]))
                .await
                .unwrap()
                .unwrap_err();
            drop(raw);
            assert_eq!(
                err.kind(),
                io::ErrorKind::UnexpectedEof,
                "{kind:?} {version:?} mid-record EOF: {err}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn certs_rejects_bad_boring_cert_on_init_and_replace() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[INNER_NAME]);
    let good_cert = pem_of(leaf.leaf_der());
    let key_pem = key_pem_of(&leaf.key_der);
    let bad_intermediate = format!(
        "{good_cert}-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(b"not-valid-x509-der")
    );
    let mut roots = RootCertStore::empty();
    roots.add(ca.der.clone()).unwrap();
    let mut cfg = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.resumption = rustls::client::Resumption::disabled();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));

    // BoringSSL-enabled Certs rejects a broken intermediate upfront at construction.
    let (_, ech_pem) = concord_test_support::ech::FIRST;
    let ech_keys = Arc::new(EchKeys::new(ech_pem.as_bytes()).unwrap());
    assert!(
        EchCerts::new(
            bad_intermediate.as_bytes(),
            key_pem.as_bytes(),
            ech_keys.clone(),
        )
        .is_err()
    );

    // A failed BoringSSL cert reload keeps the previously loaded certificate serving handshakes.
    let certs =
        Arc::new(EchCerts::new(good_cert.as_bytes(), key_pem.as_bytes(), ech_keys).unwrap());
    let server = TlsServer::new(&ServerOptions {
        certs: certs.clone(),
        client_auth: ClientAuth::None,
        client_ca_pem: None,
        alpn: vec![],
    })
    .unwrap();
    assert!(
        certs
            .replace(bad_intermediate.as_bytes(), key_pem.as_bytes())
            .is_err()
    );
    let unrelated_key = key_pem_of(&ca.leaf(&[INNER_NAME]).key_der);
    assert!(
        certs
            .replace(good_cert.as_bytes(), unrelated_key.as_bytes())
            .is_err()
    );
    let (c_tcp, s_tcp) = tcp_pair().await;
    let name = ServerName::try_from(INNER_NAME).unwrap();
    let (c, s) = tokio::join!(connector.connect(name, c_tcp), server.accept(s_tcp));
    c.unwrap();
    s.unwrap();
}

#[derive(Clone, Copy)]
enum ProbeMode {
    Accept { expect_record: bool },
    BoringFallback,
    FlushingPrefaceToRecords,
}

async fn probe_handshake_kind(
    server: &TlsServer,
    connector: &tokio_rustls::TlsConnector,
    mode: ProbeMode,
) -> HandshakeKind {
    let (c_tcp, s_tcp) = tcp_pair().await;
    let name = ServerName::try_from(INNER_NAME).unwrap();
    let expected: &[u8] = match mode {
        ProbeMode::FlushingPrefaceToRecords => b"pok",
        ProbeMode::Accept { .. } | ProbeMode::BoringFallback => b"ok",
    };
    let client_fut = async move {
        let mut s = connector.connect(name, c_tcp).await.unwrap();
        let kind = s.get_ref().1.handshake_kind().unwrap();
        s.write_all(b"hi").await.unwrap();
        s.flush().await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        assert_eq!(buf, expected);
        kind
    };
    let server_fut = async move {
        let mut s = match mode {
            ProbeMode::Accept { expect_record } => {
                let s = server.accept(s_tcp).await.unwrap();
                assert_eq!(s.is_record(), expect_record);
                s
            }
            ProbeMode::BoringFallback => {
                let s = accept_boring_fallback(server, s_tcp).await.unwrap();
                assert!(!s.is_record());
                s
            }
            ProbeMode::FlushingPrefaceToRecords => {
                let s = accept_flushing_preface_to_records(server, s_tcp, b"p")
                    .await
                    .unwrap();
                assert!(s.is_record());
                s
            }
        };
        let mut got = [0u8; 2];
        s.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hi");
        s.write_all(b"ok").await.unwrap();
        s.flush().await.unwrap();
        s.shutdown().await.unwrap();
    };
    let (kind, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(client_fut, server_fut)
    })
    .await
    .unwrap();
    kind
}

async fn assert_handshake_pair(
    server: &TlsServer,
    connector: &tokio_rustls::TlsConnector,
    mode: ProbeMode,
    second: HandshakeKind,
) {
    assert_eq!(
        probe_handshake_kind(server, connector, mode).await,
        HandshakeKind::Full
    );
    assert_eq!(probe_handshake_kind(server, connector, mode).await, second);
}

#[tokio::test]
async fn ech_server_disables_session_resumption_while_rustls_resumes() {
    let ca = Ca::new();
    let leaf = ca.leaf(&[PUBLIC_NAME, INNER_NAME]);
    let plain_resuming = || {
        let mut roots = RootCertStore::empty();
        roots.add(ca.der.clone()).unwrap();
        let cfg = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(cfg))
    };

    let (rustls_srv, _) = build_server(ServerKind::Rustls, &leaf);
    assert_handshake_pair(
        &rustls_srv,
        &plain_resuming(),
        ProbeMode::Accept {
            expect_record: false,
        },
        HandshakeKind::Resumed,
    )
    .await;

    let (list_b64, pem) = concord_test_support::ech::FIRST;
    let ticket_ech_list = STANDARD.decode(list_b64).unwrap();
    let ticket_ech_keys = Arc::new(EchKeys::new(pem.as_bytes()).unwrap());
    let ticket_certs = Arc::new(
        EchCerts::new(
            pem_of(leaf.leaf_der()).as_bytes(),
            key_pem_of(&leaf.key_der).as_bytes(),
            ticket_ech_keys,
        )
        .unwrap(),
    );
    let boring_with_tickets = crate::server::testing::boring_with_tickets(&ServerOptions {
        certs: ticket_certs,
        client_auth: ClientAuth::None,
        client_ca_pem: None,
        alpn: vec![],
    });

    for mode in [
        ProbeMode::BoringFallback,
        ProbeMode::FlushingPrefaceToRecords,
    ] {
        let client = ech_connector(&ca, ticket_ech_list.clone(), true);
        assert_handshake_pair(&boring_with_tickets, &client, mode, HandshakeKind::Resumed).await;
    }

    let raw_ticket_client = ech_connector(&ca, ticket_ech_list, true);
    let (c_tcp, s_tcp) = tcp_pair().await;
    let name = ServerName::try_from(INNER_NAME).unwrap();
    let (c, s) = tokio::join!(
        raw_ticket_client.connect(name, c_tcp),
        accept_flushing_preface_to_records(&boring_with_tickets, s_tcp, b"p")
    );
    let (c, mut s) = (c.unwrap(), s.unwrap());
    assert!(s.is_record());
    let (mut tcp, conn) = c.into_inner();
    let (secrets, kernel) = conn.dangerous_into_kernel_connection().unwrap();
    let suite = kernel.negotiated_cipher_suite();
    let mut opener = Opener {
        decrypter: test_decrypter(suite, secrets.rx.1).unwrap(),
        seq: secrets.rx.0,
    };
    s.write_all(b"ok").await.unwrap();
    s.flush().await.unwrap();
    let (first_typ, first_payload) = opener.read_record(&mut tcp).await;
    assert_eq!(first_typ, ContentType::Handshake);
    assert_eq!(
        first_payload.first().copied(),
        Some(u8::from(HandshakeType::NewSessionTicket))
    );
    let mut app_data = Vec::new();
    while app_data.len() < 3 {
        let (typ, payload) = opener.read_record(&mut tcp).await;
        if typ == ContentType::ApplicationData {
            app_data.extend_from_slice(&payload);
        }
    }
    assert_eq!(app_data, b"pok");

    let (boring_ech, ech_list) = build_server(ServerKind::BoringEch, &leaf);
    let ech_list = ech_list.unwrap();
    assert_handshake_pair(
        &boring_ech,
        &plain_resuming(),
        ProbeMode::Accept {
            expect_record: true,
        },
        HandshakeKind::Full,
    )
    .await;
    for mode in [
        ProbeMode::Accept {
            expect_record: true,
        },
        ProbeMode::FlushingPrefaceToRecords,
        ProbeMode::BoringFallback,
    ] {
        let client = ech_connector(&ca, ech_list.clone(), true);
        assert_handshake_pair(&boring_ech, &client, mode, HandshakeKind::Full).await;
    }

    for mode in [
        ProbeMode::Accept {
            expect_record: true,
        },
        ProbeMode::FlushingPrefaceToRecords,
        ProbeMode::BoringFallback,
    ] {
        let raw_ech_client = ech_connector(&ca, ech_list.clone(), true);
        let (c_tcp, s_tcp) = tcp_pair().await;
        let name = ServerName::try_from(INNER_NAME).unwrap();
        let (c, s) = match mode {
            ProbeMode::Accept { .. } => {
                tokio::join!(
                    raw_ech_client.connect(name, c_tcp),
                    boring_ech.accept(s_tcp)
                )
            }
            ProbeMode::FlushingPrefaceToRecords => tokio::join!(
                raw_ech_client.connect(name, c_tcp),
                accept_flushing_preface_to_records(&boring_ech, s_tcp, b"p")
            ),
            ProbeMode::BoringFallback => tokio::join!(
                raw_ech_client.connect(name, c_tcp),
                accept_boring_fallback(&boring_ech, s_tcp)
            ),
        };
        let (c, mut s) = (c.unwrap(), s.unwrap());
        assert_eq!(s.is_record(), !matches!(mode, ProbeMode::BoringFallback));
        let (mut tcp, conn) = c.into_inner();
        let (secrets, kernel) = conn.dangerous_into_kernel_connection().unwrap();
        let suite = kernel.negotiated_cipher_suite();
        let mut opener = Opener {
            decrypter: test_decrypter(suite, secrets.rx.1).unwrap(),
            seq: secrets.rx.0,
        };
        s.write_all(b"ok").await.unwrap();
        s.flush().await.unwrap();
        let (typ, payload) = opener.read_record(&mut tcp).await;
        assert_eq!(typ, ContentType::ApplicationData);
        match mode {
            ProbeMode::FlushingPrefaceToRecords => {
                assert_eq!(payload, b"p");
                let (typ2, payload2) = opener.read_record(&mut tcp).await;
                assert_eq!(typ2, ContentType::ApplicationData);
                assert_eq!(payload2, b"ok");
            }
            ProbeMode::Accept { .. } | ProbeMode::BoringFallback => {
                assert_eq!(payload, b"ok");
            }
        }
    }
}
