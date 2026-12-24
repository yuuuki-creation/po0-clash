#![allow(
    clippy::disallowed_methods,
    reason = "loopback test servers and mock clients"
)]

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use concord_common::packet::PacketBuf;
use concord_common::{Address, HostResolver, Initiator, IpVersion, PacketSession};
use hickory_proto::op::Message;
use hickory_proto::rr::RecordType;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify};

use super::lookup_v4;
use super::support::*;
use crate::client::{Client, ClientRef, Params, by_deadline};
use crate::dialer::{Connector, Cx, Shared, UdpLink, Via};
use crate::doh::{DohClient, DohTarget};
use crate::doh3::{Doh3Client, PreferH3Client};
use crate::doq::DoqClient;
use crate::msg;
use crate::plain::exchange_datagram;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn quic_server_config(alpn: &[u8]) -> quinn::ServerConfig {
    use quinn::crypto::rustls::QuicServerConfig;
    let (mut tls, _) = concord_test_support::localhost_tls(&[&rustls::version::TLS13]);
    tls.alpn_protocols = vec![alpn.to_vec()];
    quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()))
}

fn test_connector() -> Arc<Connector> {
    let sink = Arc::new(Sink::default());
    let deps = deps(&sink);
    Arc::new(Connector::new(
        Arc::new(Shared::of(&deps)),
        Via::Direct,
        None,
    ))
}

#[tokio::test]
async fn doq_rejects_zero_length_prefix_and_short_frame() {
    let endpoint =
        quinn::Endpoint::server(quic_server_config(b"doq"), "127.0.0.1:0".parse().unwrap())
            .unwrap();
    let addr = endpoint.local_addr().unwrap();
    let mode = Arc::new(AtomicU8::new(0)); // 0 = zero-length prefix, 1 = declared > actual
    let hits = Arc::new(AtomicUsize::new(0));
    let mode_srv = Arc::clone(&mode);
    let hits_srv = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let mode = Arc::clone(&mode_srv);
            let hits = Arc::clone(&hits_srv);
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else {
                    return;
                };
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let Ok(body) = recv.read_to_end(65_535).await else {
                        return;
                    };
                    let req = msg::decode(&body[2..]).unwrap();
                    hits.fetch_add(1, Ordering::SeqCst);
                    let wire = answer_with(Ipv4Addr::new(10, 0, 53, 1))(&req)
                        .unwrap()
                        .to_vec()
                        .unwrap();
                    let frame = match mode.load(Ordering::SeqCst) {
                        0 => {
                            // Zero-length prefix followed by a valid DNS response.
                            let mut out = 0u16.to_be_bytes().to_vec();
                            out.extend_from_slice(&wire);
                            out
                        }
                        _ => {
                            // Declared length larger than the actual payload bytes sent.
                            let declared = (wire.len() as u16) + 20;
                            let mut out = declared.to_be_bytes().to_vec();
                            out.extend_from_slice(&wire);
                            out
                        }
                    };
                    let _ = send.write_all(&frame).await;
                    let _ = send.finish();
                }
            });
        }
    });

    let up = up(&format!(
        "quic://127.0.0.1:{}#skip-cert-verify=true",
        addr.port()
    ));
    let client = DoqClient::new(
        "127.0.0.1".into(),
        addr.port(),
        test_connector(),
        &Params(&up),
    )
    .unwrap();
    let req = msg::build_query("doq-frame.test", RecordType::A).unwrap();
    let cx = Cx::new(Initiator::App);

    let err_zero = client.exchange(&req, cx).await.unwrap_err();
    assert_eq!(err_zero.kind(), io::ErrorKind::InvalidData);
    assert_eq!(err_zero.to_string(), "empty DoQ response");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    mode.store(1, Ordering::SeqCst);
    assert!(client.exchange(&req, cx).await.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn doh_and_doh3_reject_nonzero_response_id() {
    // 1. DoH (HTTPS H2) server returning response with ID 0x1234 instead of 0.
    let (mut tls, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
    tls.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let doh_addr = listener.local_addr().unwrap();
    let doh_hits = Arc::new(AtomicUsize::new(0));
    let doh_hits_srv = Arc::clone(&doh_hits);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let doh_hits = Arc::clone(&doh_hits_srv);
            tokio::spawn(async move {
                let Ok(stream) = acceptor.accept(stream).await else {
                    return;
                };
                let service =
                    hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| {
                        let doh_hits = Arc::clone(&doh_hits);
                        async move {
                            let q = req.uri().query().unwrap().strip_prefix("dns=").unwrap();
                            let decoded = URL_SAFE_NO_PAD.decode(q).unwrap();
                            let dns_req = msg::decode(&decoded).unwrap();
                            doh_hits.fetch_add(1, Ordering::SeqCst);
                            let mut resp =
                                answer_with(Ipv4Addr::new(10, 0, 53, 2))(&dns_req).unwrap();
                            resp.metadata.id = 0x1234;
                            let body = resp.to_vec().unwrap();
                            Ok::<_, std::convert::Infallible>(
                                http::Response::builder()
                                    .header("content-type", "application/dns-message")
                                    .body(http_body_util::Full::new(bytes::Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    });
                let _ =
                    hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
            });
        }
    });

    let doh_up = up(&format!(
        "https://127.0.0.1:{}/dns-query#skip-cert-verify=true",
        doh_addr.port()
    ));
    let doh = DohClient::new(
        DohTarget {
            secure: true,
            host: "127.0.0.1".into(),
            port: doh_addr.port(),
            path: "/dns-query".into(),
        },
        test_connector(),
        &Params(&doh_up),
    )
    .unwrap();
    let req = msg::build_query("bad-id.test", RecordType::A).unwrap();
    let cx = Cx::new(Initiator::App);
    let err = doh.exchange(&req, cx).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(doh_hits.load(Ordering::SeqCst), 1);

    // 2. DoH3 server returning response with ID 0x5678 instead of 0.
    let h3_server = serve_h3(Arc::new(|req| {
        let mut resp = answer_with(Ipv4Addr::new(10, 0, 53, 3))(req)?;
        resp.metadata.id = 0x5678;
        Some(resp)
    }))
    .await;
    let h3_up = up(&format!(
        "https://127.0.0.1:{}/dns-query#skip-cert-verify=true",
        h3_server.addr.port()
    ));
    let doh3 = Doh3Client::new(
        DohTarget {
            secure: true,
            host: "127.0.0.1".into(),
            port: h3_server.addr.port(),
            path: "/dns-query".into(),
        },
        test_connector(),
        &Params(&h3_up),
    )
    .unwrap();
    let err3 = doh3.exchange(&req, cx).await.unwrap_err();
    assert_eq!(err3.kind(), io::ErrorKind::InvalidData);
    assert_eq!(h3_server.hits(), 1);
}

struct ScriptedUdpSession {
    spoofed_peers: Vec<SocketAddr>,
    genuine_source: SocketAddr,
    incoming: Mutex<std::collections::VecDeque<(Vec<u8>, Address)>>,
    ready: Notify,
}

impl PacketSession for ScriptedUdpSession {
    fn poll_send_with(
        &self,
        _cx: &mut Context<'_>,
        _ticket: Option<&mut concord_common::waiters::Ticket>,
        packet: &mut PacketBuf,
        _target: &Address,
    ) -> Poll<io::Result<()>> {
        let req = msg::decode(packet.as_slice()).unwrap();
        let spoofed = answer_with(Ipv4Addr::new(10, 99, 99, 99))(&req)
            .unwrap()
            .to_vec()
            .unwrap();
        let genuine = answer_with(Ipv4Addr::new(10, 0, 54, 1))(&req)
            .unwrap()
            .to_vec()
            .unwrap();
        if let Ok(mut queue) = self.incoming.try_lock() {
            for peer in &self.spoofed_peers {
                queue.push_back((spoofed.clone(), Address::Socket(*peer)));
            }
            queue.push_back((genuine, Address::Socket(self.genuine_source)));
            self.ready.notify_one();
        }
        Poll::Ready(Ok(()))
    }

    fn poll_recv(&self, cx: &mut Context<'_>, packet: &mut PacketBuf) -> Poll<io::Result<Address>> {
        if let Ok(mut queue) = self.incoming.try_lock()
            && let Some((bytes, src)) = queue.pop_front()
        {
            packet.clear();
            packet.extend_from_slice(&bytes);
            return Poll::Ready(Ok(src));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn close(&self) {}
}

#[tokio::test]
async fn proxied_udp_ignores_reply_from_wrong_peer_and_accepts_genuine_peer() {
    let expected: SocketAddr = "198.51.100.53:53".parse().unwrap();
    let wrong_ip: SocketAddr = "203.0.113.66:53".parse().unwrap();
    let wrong_port: SocketAddr = "198.51.100.53:5353".parse().unwrap();
    let mapped_genuine: SocketAddr = "[::ffff:198.51.100.53]:53".parse().unwrap();
    let session = Arc::new(ScriptedUdpSession {
        spoofed_peers: vec![wrong_ip, wrong_port],
        genuine_source: mapped_genuine,
        incoming: Mutex::new(std::collections::VecDeque::new()),
        ready: Notify::new(),
    });
    let link = UdpLink::Session {
        session,
        peer: expected,
    };
    let req = msg::build_query("peer-check.test", RecordType::A).unwrap();
    let resp = exchange_datagram(&link, &req).await.unwrap();
    assert_eq!(msg::answer_ips(&resp), vec![ip("10.0.54.1")]);
}

#[tokio::test]
async fn doq_late_exchange_failure_does_not_evict_replacement_connection() {
    let endpoint =
        quinn::Endpoint::server(quic_server_config(b"doq"), "127.0.0.1:0".parse().unwrap())
            .unwrap();
    let addr = endpoint.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let (a_seen_tx, a_seen_rx) = tokio::sync::oneshot::channel();
    let (a_release_tx, a_release_rx) = tokio::sync::oneshot::channel();
    let a_seen = Arc::new(std::sync::Mutex::new(Some(a_seen_tx)));
    let a_release = Arc::new(tokio::sync::Mutex::new(Some(a_release_rx)));

    let accepts_srv = Arc::clone(&accepts);
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let conn_no = accepts_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let a_seen = Arc::clone(&a_seen);
            let a_release = Arc::clone(&a_release);
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else {
                    return;
                };
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let a_seen = Arc::clone(&a_seen);
                    let a_release = Arc::clone(&a_release);
                    tokio::spawn(async move {
                        let Ok(body) = recv.read_to_end(65_535).await else {
                            return;
                        };
                        let req = msg::decode(&body[2..]).unwrap();
                        let domain = msg::msg_domain(&req);
                        if conn_no == 1 && domain == "hold-a.test" {
                            if let Some(tx) = a_seen.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            if let Some(rx) = a_release.lock().await.take() {
                                let _ = rx.await;
                            }
                            // Fail request A late on connection #1 (zero-length frame -> InvalidData).
                            let _ = send.write_all(&0u16.to_be_bytes()).await;
                            let _ = send.finish();
                            return;
                        }
                        if conn_no == 1 && domain == "fail-b.test" {
                            // Fail request B immediately on connection #1 so it evicts #1 and dials #2.
                            let _ = send.write_all(&0u16.to_be_bytes()).await;
                            let _ = send.finish();
                            return;
                        }
                        let wire = answer_with(Ipv4Addr::new(10, 0, 55, conn_no as u8))(&req)
                            .unwrap()
                            .to_vec()
                            .unwrap();
                        let mut frame = (wire.len() as u16).to_be_bytes().to_vec();
                        frame.extend_from_slice(&wire);
                        let _ = send.write_all(&frame).await;
                        let _ = send.finish();
                    });
                }
            });
        }
    });

    let up = up(&format!(
        "quic://127.0.0.1:{}#skip-cert-verify=true",
        addr.port()
    ));
    let client = Arc::new(
        DoqClient::new(
            "127.0.0.1".into(),
            addr.port(),
            test_connector(),
            &Params(&up),
        )
        .unwrap(),
    );
    let cx = Cx::new(Initiator::App);

    // 1. Warm up connection #1 so both A and B share it as reused.
    let warm = msg::build_query("warm.test", RecordType::A).unwrap();
    let warm_resp = client.exchange(&warm, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&warm_resp), vec![ip("10.0.55.1")]);
    assert_eq!(accepts.load(Ordering::SeqCst), 1);

    // 2. Query A enters connection #1 and parks after server reads the request.
    let req_a = msg::build_query("hold-a.test", RecordType::A).unwrap();
    let task_a = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.exchange(&req_a, cx).await }
    });
    tokio::time::timeout(Duration::from_secs(2), a_seen_rx)
        .await
        .expect("query A must reach DoQ connection #1")
        .unwrap();

    // 3. Query B fails on connection #1, evicts #1, reconnects to #2, and succeeds on #2.
    let req_b = msg::build_query("fail-b.test", RecordType::A).unwrap();
    let resp_b = client.exchange(&req_b, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&resp_b), vec![ip("10.0.55.2")]);
    assert_eq!(accepts.load(Ordering::SeqCst), 2);

    // 4. Release query A to fail late on connection #1; its failure MUST NOT evict connection #2,
    // and its retry (plus subsequent query C) must reuse connection #2 (accepts stays 2).
    let _ = a_release_tx.send(());
    let resp_a = tokio::time::timeout(Duration::from_secs(2), task_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(msg::answer_ips(&resp_a), vec![ip("10.0.55.2")]);

    let req_c = msg::build_query("after-c.test", RecordType::A).unwrap();
    let resp_c = client.exchange(&req_c, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&resp_c), vec![ip("10.0.55.2")]);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        2,
        "late failure on DoQ connection #1 must not evict replacement connection #2"
    );
}

const MODE_FAST: u8 = 0;
const MODE_SILENT: u8 = 1;
const MODE_FAIL: u8 = 2;

struct SwitchClient {
    name: &'static str,
    ip: Ipv4Addr,
    mode: AtomicU8,
    hits: AtomicUsize,
    resets: AtomicUsize,
}

impl SwitchClient {
    fn new(name: &'static str, last_ip_octet: u8, mode: u8) -> Arc<Self> {
        Arc::new(Self {
            name,
            ip: Ipv4Addr::new(10, 0, 56, last_ip_octet),
            mode: AtomicU8::new(mode),
            hits: AtomicUsize::new(0),
            resets: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl Client for SwitchClient {
    async fn exchange(&self, req: &Message, cx: Cx) -> io::Result<Message> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        match self.mode.load(Ordering::SeqCst) {
            MODE_FAST => Ok(answer_with(self.ip)(req).unwrap()),
            MODE_SILENT => {
                tokio::time::sleep_until(cx.deadline).await;
                Err(io::ErrorKind::TimedOut.into())
            }
            _ => Err(io::Error::new(io::ErrorKind::ConnectionReset, "boom")),
        }
    }

    fn address(&self) -> String {
        self.name.to_string()
    }

    fn reset(&self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn prefer_h3_reset_reprobes_both_directions_including_silent_h3() {
    let h3 = SwitchClient::new("https://h3.test/dns-query", 3, MODE_FAST);
    let h2 = SwitchClient::new("https://h2.test/dns-query", 2, MODE_SILENT);
    let client = PreferH3Client::new(h3.clone() as ClientRef, h2.clone() as ClientRef);
    let req = msg::build_query("prefer.test", RecordType::A).unwrap();
    let cx = Cx::new(Initiator::App);

    // 1. Initial probe picks H3.
    let first = client.exchange(&req, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&first), vec![ip("10.0.56.3")]);
    let h2_before = h2.hits.load(Ordering::SeqCst);
    let second = client.exchange(&req, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&second), vec![ip("10.0.56.3")]);
    assert_eq!(h2.hits.load(Ordering::SeqCst), h2_before);

    // 2. Network reset: H3 goes silent while H2 is healthy. Must re-probe and answer via H2 immediately.
    h3.mode.store(MODE_SILENT, Ordering::SeqCst);
    h2.mode.store(MODE_FAST, Ordering::SeqCst);
    client.reset();
    assert_eq!(h3.resets.load(Ordering::SeqCst), 1);
    assert_eq!(h2.resets.load(Ordering::SeqCst), 1);
    let after_h3_silent =
        tokio::time::timeout(Duration::from_millis(200), client.exchange(&req, cx))
            .await
            .expect("reset must clear H3 choice instead of hanging on silent H3")
            .unwrap();
    assert_eq!(msg::answer_ips(&after_h3_silent), vec![ip("10.0.56.2")]);

    // 3. Network reset again: H3 is fast while H2 goes silent. Must re-probe and pick H3 again.
    h3.mode.store(MODE_FAST, Ordering::SeqCst);
    h2.mode.store(MODE_SILENT, Ordering::SeqCst);
    client.reset();
    let after_h3_back = tokio::time::timeout(Duration::from_millis(200), client.exchange(&req, cx))
        .await
        .expect("reset must clear H2 choice so H3 can be re-probed")
        .unwrap();
    assert_eq!(msg::answer_ips(&after_h3_back), vec![ip("10.0.56.3")]);

    // 4. Without reset, an explicit H3 error falls back to H2 and clears H3 choice.
    h3.mode.store(MODE_FAIL, Ordering::SeqCst);
    h2.mode.store(MODE_FAST, Ordering::SeqCst);
    let fell_back = client.exchange(&req, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&fell_back), vec![ip("10.0.56.2")]);
    h3.mode.store(MODE_SILENT, Ordering::SeqCst);
    let after_fallback =
        tokio::time::timeout(Duration::from_millis(200), client.exchange(&req, cx))
            .await
            .expect("H3 failure must clear sticky H3 choice")
            .unwrap();
    assert_eq!(msg::answer_ips(&after_fallback), vec![ip("10.0.56.2")]);

    h2.mode.store(MODE_FAIL, Ordering::SeqCst);
    h3.mode.store(MODE_FAST, Ordering::SeqCst);
    assert_eq!(
        client.exchange(&req, cx).await.unwrap_err().kind(),
        io::ErrorKind::ConnectionReset
    );
    let recovered = client.exchange(&req, cx).await.unwrap();
    assert_eq!(msg::answer_ips(&recovered), vec![ip("10.0.56.3")]);
}

#[tokio::test]
async fn a_silent_preferred_h3_is_cleared_at_the_deadline() {
    use crate::resolver::batch_exchange;

    let h3 = SwitchClient::new("https://h3.test/dns-query", 3, MODE_FAST);
    let h2 = SwitchClient::new("https://h2.test/dns-query", 2, MODE_SILENT);
    let prefer: [ClientRef; 1] = [Arc::new(PreferH3Client::new(h3.clone(), h2.clone()))];
    let req = msg::build_query("prefer.test", RecordType::A).unwrap();
    let soon = || {
        let mut cx = Cx::new(Initiator::App);
        cx.deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        cx
    };
    batch_exchange(&prefer, &req, soon()).await.unwrap();

    h3.mode.store(MODE_SILENT, Ordering::SeqCst);
    h2.mode.store(MODE_FAST, Ordering::SeqCst);
    assert!(batch_exchange(&prefer, &req, soon()).await.is_err());
    let next = batch_exchange(&prefer, &req, soon()).await.unwrap();
    assert_eq!(msg::answer_ips(&next.msg), vec![ip("10.0.56.2")]);
}

#[tokio::test]
async fn a_healthy_eager_fallback_answers_when_main_times_out() {
    let main = serve_udp(silent(), Duration::ZERO).await;
    let expected = Ipv4Addr::new(10, 0, 56, 9);
    let fallback = serve_udp(answer_with(expected), Duration::ZERO).await;
    let mut config = config(&[main.addr.to_string()]);
    config.fallback = vec![up(&fallback.addr.to_string())];
    config.fallback_lazy_query = false;
    let (resolver, _) = build(&config);

    assert_eq!(
        lookup_v4(&resolver, "eager-fallback.test").await.unwrap(),
        vec![IpAddr::V4(expected)]
    );
    assert_eq!(main.hits(), 1);
    assert_eq!(fallback.hits(), 1);
}

#[tokio::test]
async fn a_silent_preferred_h2_is_cleared_at_the_group_deadline() {
    tokio::join!(
        assert_silent_h2_is_reprobed_after_timeout(false),
        assert_silent_h2_is_reprobed_after_timeout(true),
    );
}

async fn assert_silent_h2_is_reprobed_after_timeout(prefer_in_fallback: bool) {
    use crate::resolver::{DNS_TIMEOUT, Group, GroupParts};

    let h3 = SwitchClient::new("https://h3.test/dns-query", 3, MODE_SILENT);
    let h2 = SwitchClient::new("https://h2.test/dns-query", 2, MODE_FAST);
    let prefer: ClientRef = Arc::new(PreferH3Client::new(h3.clone(), h2.clone()));
    let primary = SwitchClient::new("udp://primary.test:53", 1, MODE_FAIL);
    let (main, fallback) = if prefer_in_fallback {
        (vec![primary.clone() as ClientRef], vec![prefer])
    } else {
        (vec![prefer], Vec::new())
    };
    let group = Group::new(
        GroupParts {
            main,
            fallback,
            fallback_domain: Vec::new(),
            fallback_ip: Vec::new(),
            fallback_lazy: false,
            policy: Arc::new(Vec::new()),
            cache_algorithm: Default::default(),
            cache_size: 16,
            ipv6_timeout: Duration::ZERO,
            tasks: concord_common::Tasks::current(Default::default(), Default::default()),
        },
        Arc::new(Sink::default()),
    );
    let warm = msg::build_query("warm.test", RecordType::A).unwrap();
    let warmed = group.exchange(&warm, Initiator::App).await.unwrap();
    assert_eq!(msg::answer_ips(&warmed), vec![ip("10.0.56.2")]);

    h2.mode.store(MODE_SILENT, Ordering::SeqCst);
    h3.mode.store(MODE_FAST, Ordering::SeqCst);
    primary.mode.store(MODE_SILENT, Ordering::SeqCst);
    let slow = msg::build_query("slow.test", RecordType::A).unwrap();
    let start = tokio::time::Instant::now();
    let error = group.exchange(&slow, Initiator::App).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(start.elapsed() >= DNS_TIMEOUT);

    primary.mode.store(MODE_FAIL, Ordering::SeqCst);
    let next = msg::build_query("next.test", RecordType::A).unwrap();
    let answer = group.exchange(&next, Initiator::App).await.unwrap();
    assert_eq!(msg::answer_ips(&answer), vec![ip("10.0.56.3")]);
}

#[tokio::test]
async fn a_probe_started_before_reset_cannot_choose_for_the_new_network() {
    use tokio::sync::oneshot;

    struct OldH2 {
        reached: std::sync::Mutex<Option<oneshot::Sender<()>>>,
        release: Mutex<oneshot::Receiver<()>>,
    }

    #[async_trait]
    impl Client for OldH2 {
        async fn exchange(&self, req: &Message, cx: Cx) -> io::Result<Message> {
            by_deadline(cx, async {
                let reached = self.reached.lock().unwrap().take();
                let Some(reached) = reached else {
                    return std::future::pending().await;
                };
                reached.send(()).unwrap();
                (&mut *self.release.lock().await).await.unwrap();
                Ok(answer_with(Ipv4Addr::new(10, 0, 56, 2))(req).unwrap())
            })
            .await
        }

        fn address(&self) -> String {
            "https://old.test/dns-query".into()
        }
    }

    let (reached, started) = oneshot::channel();
    let (resume, release) = oneshot::channel();
    let h3 = SwitchClient::new("https://h3.test/dns-query", 3, MODE_SILENT);
    let client = Arc::new(PreferH3Client::new(
        h3.clone(),
        Arc::new(OldH2 {
            reached: std::sync::Mutex::new(Some(reached)),
            release: Mutex::new(release),
        }),
    ));
    let req = msg::build_query("after-reset.test", RecordType::A).unwrap();
    let cx = Cx::new(Initiator::App);
    let old_query = tokio::spawn({
        let client = client.clone();
        let req = req.clone();
        async move { client.exchange(&req, cx).await }
    });
    tokio::time::timeout(Duration::from_secs(2), started)
        .await
        .unwrap()
        .unwrap();

    client.reset();
    resume.send(()).unwrap();
    assert_eq!(
        msg::answer_ips(&old_query.await.unwrap().unwrap()),
        vec![ip("10.0.56.2")]
    );

    h3.mode.store(MODE_FAST, Ordering::SeqCst);
    let answer = tokio::time::timeout(Duration::from_secs(2), client.exchange(&req, cx))
        .await
        .expect("new network must probe H3")
        .unwrap();
    assert_eq!(msg::answer_ips(&answer), vec![ip("10.0.56.3")]);
}

#[tokio::test]
async fn system_dns_switch_and_clear_cache_block_stale_inflight_writeback() {
    let old_entered = Arc::new(Notify::new());
    let old_release = Arc::new(Notify::new());

    // Old system UDP server that parks on receiving the query until released.
    let old_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let old_addr = old_sock.local_addr().unwrap();
    let old_entered_srv = Arc::clone(&old_entered);
    let old_release_srv = Arc::clone(&old_release);
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, peer)) = old_sock.recv_from(&mut buf).await {
            let Ok(req) = msg::decode(&buf[..n]) else {
                continue;
            };
            old_entered_srv.notify_waiters();
            old_release_srv.notified().await;
            let resp = answer_with(Ipv4Addr::new(10, 0, 57, 1))(&req)
                .unwrap()
                .to_vec()
                .unwrap();
            let _ = old_sock.send_to(&resp, peer).await;
        }
    });

    let new_srv = serve_udp(answer_with(Ipv4Addr::new(10, 0, 57, 2)), Duration::ZERO).await;
    let (resolver, _) = build(&config(&["system".into()]));
    resolver.set_system_servers(vec![old_addr]);

    // Start query 1 against old system DNS and wait until it is in flight at old_sock.
    let entered = old_entered.notified();
    let old_query = tokio::spawn({
        let resolver = resolver.clone();
        async move {
            resolver
                .lookup("switch.test", IpVersion::Ipv4, Initiator::App)
                .await
                .unwrap()
                .v4
        }
    });
    entered.await;

    // Switch system DNS while old_query is still in flight.
    resolver.set_system_servers(vec![new_srv.addr]);

    // Release old_query first (before any new query fills cache): old answer MUST NOT populate cache.
    old_release.notify_waiters();
    assert_eq!(old_query.await.unwrap(), vec![ip("10.0.57.1")]);

    // Subsequent lookup must hit new_srv rather than reading stale 10.0.57.1 from cache.
    assert_eq!(
        lookup_v4(&resolver, "switch.test").await.unwrap(),
        vec![ip("10.0.57.2")]
    );
    assert_eq!(new_srv.hits(), 1);

    // Also verify a concurrent new query started after switch does NOT join an old in-flight query.
    resolver.set_system_servers(vec![old_addr]);
    let entered2 = old_entered.notified();
    let old_query2 = tokio::spawn({
        let resolver = resolver.clone();
        async move {
            resolver
                .lookup("join.test", IpVersion::Ipv4, Initiator::App)
                .await
                .unwrap()
                .v4
        }
    });
    entered2.await;
    resolver.set_system_servers(vec![new_srv.addr]);
    let fresh = tokio::time::timeout(
        Duration::from_millis(500),
        lookup_v4(&resolver, "join.test"),
    )
    .await
    .expect("post-switch query must not join pre-switch flight")
    .unwrap();
    assert_eq!(fresh, vec![ip("10.0.57.2")]);
    old_release.notify_waiters();
    assert_eq!(old_query2.await.unwrap(), vec![ip("10.0.57.1")]);
    // Cache must keep 10.0.57.2, not overwritten by late old_query2.
    assert_eq!(
        lookup_v4(&resolver, "join.test").await.unwrap(),
        vec![ip("10.0.57.2")]
    );
}

#[tokio::test]
async fn an_old_failure_does_not_remove_or_retry_over_a_live_new_flight() {
    use hickory_proto::op::ResponseCode;
    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    let old_server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let new_server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (resolver, _) = build(&config(&["system".into()]));
    resolver.set_system_servers(vec![old_server.local_addr().unwrap()]);

    let mut packet = [0; 4096];
    let old = lookup_v4(&resolver, "retry-race.test");
    tokio::pin!(old);
    assert!(futures_util::poll!(&mut old).is_pending());
    let (len, peer) = timeout(Duration::from_secs(2), old_server.recv_from(&mut packet))
        .await
        .unwrap()
        .unwrap();
    let mut failure = msg::empty_answer(&msg::decode(&packet[..len]).unwrap());
    failure.metadata.response_code = ResponseCode::ServFail;

    resolver.set_system_servers(vec![new_server.local_addr().unwrap()]);
    let new = lookup_v4(&resolver, "retry-race.test");
    tokio::pin!(new);
    assert!(futures_util::poll!(&mut new).is_pending());
    let (len, fresh_peer) = timeout(Duration::from_secs(2), new_server.recv_from(&mut packet))
        .await
        .unwrap()
        .unwrap();
    let answer =
        answer_with(Ipv4Addr::new(10, 0, 57, 9))(&msg::decode(&packet[..len]).unwrap()).unwrap();

    old_server
        .send_to(&failure.to_vec().unwrap(), peer)
        .await
        .unwrap();
    assert!(timeout(Duration::from_secs(2), old).await.unwrap().is_err());
    let follower = lookup_v4(&resolver, "retry-race.test");
    tokio::pin!(follower);
    assert!(futures_util::poll!(&mut follower).is_pending());
    new_server
        .send_to(&answer.to_vec().unwrap(), fresh_peer)
        .await
        .unwrap();

    let (first, joined) = timeout(Duration::from_secs(2), async {
        tokio::select! {
            _ = new_server.recv_from(&mut packet) => panic!("old failure caused a third upstream query"),
            answers = async { tokio::join!(new, follower) } => answers,
        }
    })
    .await
    .expect("the follower must share the new flight");
    assert_eq!(first.unwrap(), vec![ip("10.0.57.9")]);
    assert_eq!(joined.unwrap(), vec![ip("10.0.57.9")]);
}

#[tokio::test]
async fn an_encrypted_upstream_s_certificate_is_checked_unless_the_profile_skips_it() {
    let address = Ipv4Addr::new(10, 0, 0, 11);
    let dot = serve_tls(answer_with(address)).await;
    let doq = serve_quic(answer_with(address)).await;
    let h3 = serve_h3(answer_with(address)).await;
    for url in [
        format!("tls://{}", dot.addr),
        format!("quic://127.0.0.1:{}", doq.addr.port()),
        format!("https://127.0.0.1:{}/dns-query#h3=true", h3.addr.port()),
    ] {
        let (resolver, _) = build(&config(std::slice::from_ref(&url)));
        assert!(lookup_v4(&resolver, "cert.test").await.is_err(), "{url}");
    }
    assert_eq!(dot.hits() + doq.hits() + h3.hits(), 0);
}

#[tokio::test]
async fn a_flight_that_died_does_not_hold_its_name() {
    use crate::resolver::{Group, GroupParts};

    struct PanicsOnce(AtomicUsize);

    #[async_trait]
    impl Client for PanicsOnce {
        async fn exchange(&self, req: &Message, _: Cx) -> io::Result<Message> {
            assert_ne!(self.0.fetch_add(1, Ordering::SeqCst), 0, "the flight dies");
            Ok(answer_with(Ipv4Addr::new(10, 0, 57, 3))(req).unwrap())
        }

        fn address(&self) -> String {
            "udp://panics.test:53".into()
        }
    }

    let group = Group::new(
        GroupParts {
            main: vec![Arc::new(PanicsOnce(AtomicUsize::new(0))) as ClientRef],
            fallback: Vec::new(),
            fallback_domain: Vec::new(),
            fallback_ip: Vec::new(),
            fallback_lazy: false,
            policy: Arc::new(Vec::new()),
            cache_algorithm: Default::default(),
            cache_size: 16,
            ipv6_timeout: Duration::ZERO,
            tasks: concord_common::Tasks::current(Default::default(), Default::default()),
        },
        Arc::new(Sink::default()),
    );
    let req = msg::build_query("died.test", RecordType::A).unwrap();
    assert!(group.exchange(&req, Initiator::App).await.is_err());
    let answer = group.exchange(&req, Initiator::App).await.unwrap();
    assert_eq!(msg::answer_ips(&answer), vec![ip("10.0.57.3")]);
}

#[tokio::test]
async fn a_doh_path_reaches_the_server_and_nothing_else() {
    use concord_config::hosts::HostsConfig;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let address = Ipv4Addr::new(10, 0, 0, 12);
    let answering = serve_doh(answer_with(address)).await;
    let (resolver, sink) = build(&config(&[format!(
        "http://{}/secret-token",
        answering.addr
    )]));
    lookup_v4(&resolver, "named.test").await.unwrap();
    assert_eq!(
        sink.records()[0].upstream,
        format!("http://{}/secret-token", answering.addr)
    );

    let h3 = serve_h3(answer_with(address)).await;
    let port = h3.addr.port();
    let (resolver, sink_h3) = build(&config(&[format!(
        "https://127.0.0.1:{port}/secret-token#h3=true&skip-cert-verify=true"
    )]));
    lookup_v4(&resolver, "h3.named.test").await.unwrap();
    assert_eq!(
        sink_h3.records()[0].upstream,
        format!("https://127.0.0.1:{port}/secret-token")
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut asked = String::new();
        stream.read_line(&mut asked).await.unwrap();
        let mut header = String::new();
        while stream.read_line(&mut header).await.unwrap() > 2 {
            header.clear();
        }
        let refusal = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(refusal).await.unwrap();
        asked
    });
    let (resolver, _) = build(&config(&[format!("http://{addr}/secret-token")]));
    let err = lookup_v4(&resolver, "refused.test").await.unwrap_err();
    assert!(asked.await.unwrap().starts_with("GET /secret-token?dns="));
    let err = format!("{err:?}");
    assert!(
        err.contains(&format!("got 500 from http://{addr}/secret-token")),
        "{err}"
    );

    for (entry, named) in [
        ("HTTPS://[::1]/secret-token", "HTTPS://[::1]/secret-token"),
        ("TLS://[::1]", "TLS://[::1]"),
        ("QUIC://[::1]", "QUIC://[::1]"),
    ] {
        let refused = config(&[format!("{entry}#name-cert-verify=a b")]);
        let err = crate::Resolver::new(&refused, &HostsConfig::default(), deps(&sink))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains(named), "{err}");
        assert!(err.contains("invalid name-cert-verify \"a b\""), "{err}");
    }
}

#[derive(Clone, Default)]
struct Warned(Arc<std::sync::Mutex<String>>);

impl tracing::Subscriber for Warned {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Text<'a>(&'a mut String);
        impl tracing::field::Visit for Text<'_> {
            fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{value:?}\n"));
            }
        }
        event.record(&mut Text(&mut self.0.lock().unwrap()));
    }

    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn an_invalid_ecs_option_is_warned() {
    let warned = Warned::default();
    tracing::subscriber::with_default(warned.clone(), || {
        build(&config(&["udp://127.0.0.1#ecs=hunter2".to_string()]))
    });
    let warned = warned.0.lock().unwrap();
    assert!(warned.contains("invalid ecs: hunter2"), "{warned}");
}

#[tokio::test]
async fn an_ipv6_upstream_is_named_with_its_address_bracketed() {
    let named = [
        "udp://[::1]:53",
        "tcp://[::1]:53",
        "tls://[::1]:853",
        "quic://[::1]:853",
        "https://[::1]:443/",
    ];
    let (resolver, _) = build(&config(&named.map(String::from)));
    let names: Vec<String> = resolver
        .clients
        .iter()
        .map(|client| client.address())
        .collect();
    for name in named {
        assert!(names.iter().any(|other| other == name), "{name}: {names:?}");
    }
}

#[tokio::test]
async fn questions_that_differ_only_in_who_asks_get_their_own_flights() {
    use crate::resolver::{Group, GroupParts};

    struct Held {
        open: tokio::sync::Semaphore,
        asked: AtomicUsize,
    }

    #[async_trait]
    impl Client for Held {
        async fn exchange(&self, req: &Message, _: Cx) -> io::Result<Message> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let _ = self.open.acquire().await.unwrap();
            let name = msg::query_domain(&req.queries[0]);
            let last = if name.starts_with('p') { 1 } else { 2 };
            Ok(answer_with(Ipv4Addr::new(10, 0, 58, last))(req).unwrap())
        }

        fn address(&self) -> String {
            "udp://held.test:53".into()
        }
    }

    let held = Arc::new(Held {
        open: tokio::sync::Semaphore::new(0),
        asked: AtomicUsize::new(0),
    });
    let group = Group::new(
        GroupParts {
            main: vec![Arc::clone(&held) as ClientRef],
            fallback: Vec::new(),
            fallback_domain: Vec::new(),
            fallback_ip: Vec::new(),
            fallback_lazy: false,
            policy: Arc::new(Vec::new()),
            cache_algorithm: Default::default(),
            cache_size: 16,
            ipv6_timeout: Duration::ZERO,
            tasks: concord_common::Tasks::current(Default::default(), Default::default()),
        },
        Arc::new(Sink::default()),
    );
    let by_app = msg::build_query("pnode.test", RecordType::A).unwrap();
    let by_node = msg::build_query("node.test", RecordType::A).unwrap();
    let mut first = std::pin::pin!(group.exchange(&by_app, Initiator::App));
    let mut node = std::pin::pin!(group.exchange(&by_node, Initiator::Proxy));
    let mut again = std::pin::pin!(group.exchange(&by_app, Initiator::App));
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut node).is_pending());
    assert!(futures_util::poll!(&mut again).is_pending());
    held.open.add_permits(8);
    let (first, node, again) = tokio::join!(first, node, again);
    assert_eq!(msg::answer_ips(&first.unwrap()), vec![ip("10.0.58.1")]);
    assert_eq!(msg::answer_ips(&node.unwrap()), vec![ip("10.0.58.2")]);
    assert_eq!(msg::answer_ips(&again.unwrap()), vec![ip("10.0.58.1")]);
    assert_eq!(held.asked.load(Ordering::SeqCst), 2);
}

struct DynamicSystemPlatform {
    servers: Arc<std::sync::Mutex<Vec<SocketAddr>>>,
}

#[async_trait]
impl concord_platform::Platform for DynamicSystemPlatform {
    fn protect(&self, _socket: concord_common::RawSocket) -> concord_platform::Protection {
        concord_platform::Protection::Protected
    }

    async fn find_owner(
        &self,
        _flow: &concord_common::FlowKey,
    ) -> Option<concord_common::ProcessInfo> {
        None
    }

    fn default_interface(&self) -> Option<concord_platform::InterfaceInfo> {
        None
    }

    fn system_dns(&self) -> Option<Vec<SocketAddr>> {
        Some(self.servers.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn cache_clear_refreshes_discovered_system_dns() {
    use concord_config::hosts::HostsConfig;
    use concord_net::Sockets;

    let sink = Arc::new(Sink::default());
    let auto_old = serve_udp(answer_with(Ipv4Addr::new(10, 0, 57, 10)), Duration::ZERO).await;
    let auto_new = serve_udp(answer_with(Ipv4Addr::new(10, 0, 57, 20)), Duration::ZERO).await;
    let dyn_servers = Arc::new(std::sync::Mutex::new(vec![auto_old.addr]));
    let platform: Arc<dyn concord_platform::Platform> = Arc::new(DynamicSystemPlatform {
        servers: Arc::clone(&dyn_servers),
    });
    let mut resolver_deps = deps(&sink);
    resolver_deps.sockets = Arc::new(Sockets::new(platform.clone()));
    resolver_deps.platform = platform;
    let auto_resolver = crate::Resolver::new(
        &config(&["system".into()]),
        &HostsConfig::default(),
        resolver_deps,
    )
    .unwrap();

    assert_eq!(
        lookup_v4(&auto_resolver, "auto-sys.test").await.unwrap(),
        vec![ip("10.0.57.10")]
    );
    assert_eq!(auto_old.hits(), 1);

    *dyn_servers.lock().unwrap() = vec![auto_new.addr];
    auto_resolver.clear_cache();
    assert_eq!(
        lookup_v4(&auto_resolver, "auto-sys.test").await.unwrap(),
        vec![ip("10.0.57.20")]
    );
    assert_eq!(auto_new.hits(), 1);
    assert_eq!(auto_old.hits(), 1);

    *dyn_servers.lock().unwrap() = vec![auto_old.addr];
    auto_resolver.reset_connections_and_clear_cache();
    assert_eq!(
        lookup_v4(&auto_resolver, "auto-sys.test").await.unwrap(),
        vec![ip("10.0.57.10")]
    );
    assert_eq!(auto_old.hits(), 2);
}

fn system_resolver(
    config: &concord_config::dns::DnsConfig,
    servers: Vec<SocketAddr>,
) -> Arc<crate::Resolver> {
    resolver_on(
        config,
        Arc::new(DynamicSystemPlatform {
            servers: Arc::new(std::sync::Mutex::new(servers)),
        }),
    )
}

fn resolver_on(
    config: &concord_config::dns::DnsConfig,
    platform: Arc<dyn concord_platform::Platform>,
) -> Arc<crate::Resolver> {
    let sink = Arc::new(Sink::default());
    let mut resolver_deps = deps(&sink);
    resolver_deps.sockets = Arc::new(concord_net::Sockets::new(platform.clone()));
    resolver_deps.platform = platform;
    crate::Resolver::new(
        config,
        &concord_config::hosts::HostsConfig::default(),
        resolver_deps,
    )
    .unwrap()
}

/// A system whose only DNS servers are the core's own TUN.
struct OnlyTheTun;

#[async_trait]
impl concord_platform::Platform for OnlyTheTun {
    fn protect(&self, _socket: concord_common::RawSocket) -> concord_platform::Protection {
        concord_platform::Protection::Protected
    }

    async fn find_owner(
        &self,
        _flow: &concord_common::FlowKey,
    ) -> Option<concord_common::ProcessInfo> {
        None
    }

    fn default_interface(&self) -> Option<concord_platform::InterfaceInfo> {
        None
    }

    fn system_dns(&self) -> Option<Vec<SocketAddr>> {
        None
    }
}

#[tokio::test]
async fn direct_and_proxy_lookups_use_default_nameservers_when_system_names_only_the_tun() {
    for (system, initiator) in [
        ("system", Initiator::Direct),
        ("system", Initiator::Proxy),
        ("dhcp://en0", Initiator::Proxy),
    ] {
        let main = serve_udp(answer_with(Ipv4Addr::new(10, 0, 60, 1)), Duration::ZERO).await;
        let bootstrap = serve_udp(answer_with(Ipv4Addr::new(10, 0, 60, 2)), Duration::ZERO).await;
        let mut cfg = config(&[main.udp_url()]);
        if matches!(initiator, Initiator::Direct) {
            cfg.direct_nameserver = vec![up(system)];
            cfg.direct_nameserver_follow_policy = true;
        } else {
            cfg.proxy_server_nameserver = vec![up(system)];
        }
        cfg.default_nameserver = vec![up("system"), up(&bootstrap.udp_url())];
        let resolver = resolver_on(&cfg, Arc::new(OnlyTheTun));

        let answer = resolver
            .lookup("node.test", IpVersion::Ipv4, initiator)
            .await
            .unwrap();
        assert_eq!(answer.v4, [Ipv4Addr::new(10, 0, 60, 2)]);
        assert!(bootstrap.hits() > 0);
        assert_eq!(main.hits(), 0);
    }
}

#[tokio::test]
async fn a_system_that_names_no_server_asks_no_default_nameserver() {
    for handed_over in [false, true] {
        let bootstrap = serve_udp(answer_with(Ipv4Addr::new(10, 0, 60, 2)), Duration::ZERO).await;
        let mut cfg = config(&["system".into()]);
        cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
        let resolver = match handed_over {
            false => system_resolver(&cfg, Vec::new()),
            true => resolver_on(&cfg, Arc::new(OnlyTheTun)),
        };
        if handed_over {
            resolver.set_system_servers(Vec::new());
        }

        assert!(lookup_v4(&resolver, "node.test").await.is_err());
        assert_eq!(bootstrap.hits(), 0);
    }
}

#[tokio::test]
async fn a_system_server_is_asked_before_the_default_nameserver() {
    let system = serve_udp(answer_with(Ipv4Addr::new(10, 0, 60, 3)), Duration::ZERO).await;
    let bootstrap = serve_udp(answer_with(Ipv4Addr::new(10, 0, 60, 2)), Duration::ZERO).await;
    let mut cfg = config(&["system".into()]);
    cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
    let resolver = system_resolver(&cfg, vec![system.addr]);

    assert_eq!(
        lookup_v4(&resolver, "node.test").await.unwrap(),
        vec![ip("10.0.60.3")]
    );
    assert_eq!(bootstrap.hits(), 0);
}

#[tokio::test]
async fn a_system_that_names_only_the_tun_fails_without_a_default_nameserver() {
    let mut cfg = config(&["system".into()]);
    cfg.default_nameserver = Vec::new();
    let resolver = resolver_on(&cfg, Arc::new(OnlyTheTun));

    assert!(lookup_v4(&resolver, "node.test").await.is_err());
}

/// An address only its scope id makes reachable.
#[cfg(target_os = "macos")]
fn link_local() -> Option<std::net::SocketAddrV6> {
    "[fe80::1%1]:0".parse().ok()
}

#[cfg(target_os = "linux")]
fn link_local() -> Option<std::net::SocketAddrV6> {
    let table = std::fs::read_to_string("/proc/net/if_inet6").ok()?;
    table.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [addr, index, _, "20", flags, _] = fields.as_slice() else {
            return None;
        };
        // IFA_F_TENTATIVE: not bindable yet.
        if u8::from_str_radix(flags, 16).ok()? & 0x40 != 0 {
            return None;
        }
        let ip = std::net::Ipv6Addr::from(u128::from_str_radix(addr, 16).ok()?);
        let scope = u32::from_str_radix(index, 16).ok()?;
        Some(std::net::SocketAddrV6::new(ip, 0, 0, scope))
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = "a DNS server on a link-local address for the test"
)]
async fn a_scoped_system_server_is_asked_over_udp_and_again_over_tcp() {
    let Some(local) = link_local() else {
        eprintln!("skipped: no link-local address to listen on");
        return;
    };
    let tcp = tokio::net::TcpListener::bind(SocketAddr::V6(local))
        .await
        .unwrap();
    let server = tcp.local_addr().unwrap();
    let udp = tokio::net::UdpSocket::bind(server).await.unwrap();
    let serving = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let (n, from) = udp.recv_from(&mut buf).await.unwrap();
        let req = parse(&buf[..n]);
        let mut truncated = crate::msg::empty_answer(&req);
        truncated.metadata.truncation = true;
        udp.send_to(&truncated.to_vec().unwrap(), from)
            .await
            .unwrap();
        let (stream, _) = tcp.accept().await.unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        serve_framed(stream, answer_with(Ipv4Addr::new(10, 0, 60, 4)), hits).await;
    });
    let resolver = system_resolver(&config(&["system".into()]), vec![server]);

    assert_eq!(
        lookup_v4(&resolver, "scoped.test").await.unwrap(),
        vec![ip("10.0.60.4")]
    );
    serving.abort();
}
