use concord_common::exchange_query::{ExchangeQuery, StatusClass};

use super::*;

/// A bare hostname covers 443 and 80 only, and the origins here are on free ports.
fn mitm_section(port: u16, lines: &str) -> String {
    format!("mitm:\n  enable: true\n  hostname: ['mitm.test:{port}']\n{lines}")
}

/// An HTTP/1.1 exchange through the core over SOCKS, as a client that names the host.
async fn http_through(mixed: u16, target: SocketAddr, host: &str, path: &str) -> String {
    let SocketAddr::V4(v4) = target else {
        panic!("IPv4 expected")
    };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed))
        .await
        .unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&v4.port().to_be_bytes());
    stream.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: {host}:{}\r\nConnection: close\r\n\r\n",
                v4.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    // Linux resets a socket closed with the request unread, as when the host does not resolve.
    let _ = timeout(PATIENCE, stream.read_to_end(&mut response))
        .await
        .expect("no HTTP answer");
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_rewrites_plain_http_on_the_way_through() {
    let (server, _) = http_server(HashMap::from([
        ("/kept", "from the server".to_string()),
        ("/after", "rewritten target".to_string()),
    ]))
    .await;
    let rig = Rig::new();
    let config = format!(
        "hosts:\n  mitm.test: 127.0.0.1\n{}rules:\n  - MATCH,DIRECT\n",
        mitm_section(
            server.port(),
            "  url-rewrite:\n    - ^http://mitm\\.test:\\d+/blocked$ - reject\n    - ^(http://mitm\\.test:\\d+)/before$ $1/after 302\n"
        )
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;

    let body = http_through(rig.mixed, server, "mitm.test", "/kept").await;
    assert!(body.ends_with("from the server"), "{body}");

    let body = http_through(rig.mixed, server, "mitm.test", "/before").await;
    assert!(body.starts_with("HTTP/1.1 302"), "{body}");
    assert!(body.contains("/after"), "{body}");

    let body = http_through(rig.mixed, server, "mitm.test", "/blocked").await;
    assert!(!body.contains("from the server"), "{body}");

    let other = http_through(rig.mixed, server, "not-matched.test", "/kept").await;
    assert!(other.is_empty() || other.starts_with("HTTP"), "{other}");
    rig.engine.shutdown().await;
}

/// A request through the mixed port's HTTP proxy, with `auth` as its extra header lines.
async fn http_proxy(mixed: u16, target: SocketAddr, path: &str, auth: &str) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed))
        .await
        .unwrap();
    let port = target.port();
    stream
        .write_all(
            format!(
                "GET http://mitm.test:{port}{path} HTTP/1.1\r\nHost: mitm.test:{port}\r\n{auth}Connection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = timeout(PATIENCE, stream.read_to_end(&mut response))
        .await
        .expect("no HTTP answer");
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_leaves_the_hosts_own_requests_alone() {
    let (server, _) = http_server(HashMap::from([("/kept", "from the server".to_string())])).await;
    let rig = Rig::new();
    let config = format!(
        "hosts:\n  mitm.test: 127.0.0.1\n{}rules:\n  - MATCH,DIRECT\n",
        mitm_section(
            server.port(),
            "  url-rewrite:\n    - ^http://mitm\\.test:\\d+/kept$ - reject\n"
        )
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    rig.engine
        .update(UpdateRequest {
            host_credential: Some("flclash:s3cret".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let own = "Proxy-Authorization: Basic ZmxjbGFzaDpzM2NyZXQ=\r\n";
    let other = "Proxy-Authorization: Basic ZmxjbGFzaDpndWVzcw==\r\n";

    let body = http_proxy(rig.mixed, server, "/kept", own).await;
    assert!(body.ends_with("from the server"), "{body}");
    for auth in ["", other] {
        let body = http_proxy(rig.mixed, server, "/kept", auth).await;
        assert!(!body.contains("from the server"), "{auth:?}: {body}");
    }

    rig.apply(&config).await.unwrap();
    let body = http_proxy(rig.mixed, server, "/kept", own).await;
    assert!(
        body.ends_with("from the server"),
        "an apply keeps it: {body}"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_intercepted_request_still_dialing_when_every_connection_closes_gets_no_answer() {
    let (server, _) = http_server(HashMap::from([("/kept", "from the server".to_string())])).await;
    let (upstream, _) = upstream_socks().await;
    let gate = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gated = gate.local_addr().unwrap().port();
    let (entered, dialing) = tokio::sync::oneshot::channel();
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut client, _) = gate.accept().await.unwrap();
        let _ = entered.send(());
        let _ = released.await;
        let mut server = TcpStream::connect((Ipv4Addr::LOCALHOST, upstream))
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    });
    let rig = Rig::new();
    let config = format!(
        "proxies:\n  - {{name: up, type: socks5, server: 127.0.0.1, port: {gated}}}\n\
         mitm:\n  enable: true\n  hostname: ['localhost:{}']\n\
         rules:\n  - MATCH,up\n",
        server.port()
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;

    let mixed = rig.mixed;
    let answer = tokio::spawn(async move {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed))
            .await
            .unwrap();
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut method = [0u8; 2];
        stream.read_exact(&mut method).await.unwrap();
        let mut request = vec![5, 1, 0, 3, 9];
        request.extend_from_slice(b"localhost");
        request.extend_from_slice(&server.port().to_be_bytes());
        stream.write_all(&request).await.unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).await.unwrap();
        let get = format!(
            "GET /kept HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
            server.port()
        );
        stream.write_all(get.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let _ = timeout(PATIENCE, stream.read_to_end(&mut response)).await;
        String::from_utf8_lossy(&response).into_owned()
    });
    timeout(PATIENCE, dialing)
        .await
        .expect("the intercepted request never dialed upstream")
        .unwrap();
    rig.engine.close_all_connections();
    release.send(()).unwrap();
    let body = answer.await.unwrap();
    assert!(
        !body.contains("from the server"),
        "the upstream dialled across close_all still answered: {body}"
    );
    assert_eq!(rig.engine.connection_count(), 0);
    rig.engine.shutdown().await;
}

/// An HTTPS server with a certificate no one trusts, which answers every request alike.
async fn tls_server(body: &'static str) -> SocketAddr {
    let certified = rcgen::generate_simple_self_signed(vec!["origin.test".to_string()]).unwrap();
    let key =
        rustls_pki_types::PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_decrypts_a_listed_host_under_its_own_certificate() {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, ServerName};
    use tokio_rustls::rustls::RootCertStore;

    let server = tls_server("over tls").await;
    let rig = Rig::new();
    let info = rig.engine.mitm().generate_certificate().unwrap();
    let fingerprint = info.fingerprint;
    let certificate_pem = info.pem;
    let config = format!(
        "hosts:\n  mitm.test: 127.0.0.1\n{}rules:\n  - MATCH,DIRECT\n",
        mitm_section(
            server.port(),
            &format!(
                "  decrypt-tls: true\n  ca-fingerprint: {fingerprint}\n  skip-server-cert-verify: true\n"
            )
        )
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;

    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(certificate_pem.as_bytes()) {
        roots.add(certificate.unwrap()).unwrap();
    }
    let tls = tokio_rustls::TlsConnector::from(Arc::new(
        tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let SocketAddr::V4(v4) = server else {
        panic!("IPv4 expected")
    };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, rig.mixed))
        .await
        .unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    let host = "mitm.test";
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&v4.port().to_be_bytes());
    stream.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();

    let mut secured = timeout(
        PATIENCE,
        tls.connect(ServerName::try_from(host).unwrap(), stream),
    )
    .await
    .expect("the handshake with the core stalled")
    .expect("the leaf must chain to the CA the core reported");
    secured
        .write_all(
            format!(
                "GET / HTTP/1.1\r\nHost: mitm.test:{}\r\nConnection: close\r\n\r\n",
                v4.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = timeout(PATIENCE, secured.read_to_end(&mut response))
        .await
        .expect("no answer through the decrypted connection");
    let response = String::from_utf8_lossy(&response);
    assert!(response.ends_with("over tls"), "{response}");

    assert!(
        eventually(|| rig.engine.connection_count() == 0).await,
        "the upstream connection stayed listed"
    );
    rig.engine.shutdown().await;
}

/// An HTTPS origin that keeps its connections open and answers the path and
/// the `X-Mitm` header of each request.
pub(super) async fn tls_echo_server() -> SocketAddr {
    let certified = rcgen::generate_simple_self_signed(vec!["origin.test".to_string()]).unwrap();
    let key =
        rustls_pki_types::PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                loop {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read_exact(&mut byte).await.is_err() {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mitm = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("x-mitm")
                                .then(|| value.trim().to_string())
                        })
                        .unwrap_or_default();
                    let body = format!("{path}|{mitm}");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if stream.write_all(response.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    addr
}

type Secured = tokio_rustls::client::TlsStream<TcpStream>;

/// A TLS client through the core over SOCKS that trusts only the CA in `ca_pem`.
async fn tls_through(mixed: u16, host: &str, port: u16, ca_pem: &str) -> std::io::Result<Secured> {
    let stream = socks_connect(mixed, host, port).await?;
    timeout(PATIENCE, tls_to(host, ca_pem, stream))
        .await
        .map_err(|_| std::io::Error::other("the handshake stalled"))?
}

/// A connection through the core over SOCKS to `host`, once the core accepted the request.
async fn socks_connect(mixed: u16, host: &str, port: u16) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed)).await?;
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await?;
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await?;
    Ok(stream)
}

/// A TLS handshake with `host` over `stream`, trusting only the CA in `ca_pem`.
async fn tls_to(host: &str, ca_pem: &str, stream: TcpStream) -> std::io::Result<Secured> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, ServerName};

    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        roots.add(certificate.unwrap()).unwrap();
    }
    let tls = tokio_rustls::TlsConnector::from(Arc::new(
        tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    tls.connect(ServerName::try_from(host.to_string()).unwrap(), stream)
        .await
}

/// One request on a kept connection: its status and its body.
async fn exchange(stream: &mut Secured, host: &str, port: u16, path: &str) -> (u16, String) {
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        timeout(PATIENCE, stream.read_exact(&mut byte))
            .await
            .expect("no answer")
            .unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).to_string();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await.unwrap();
    (status, String::from_utf8(body).unwrap())
}

fn verify_leaf(ca_pem: &str, leaf_pem: &str, host: &str) -> Result<(), String> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        roots.add(certificate.unwrap()).unwrap();
    }
    let leaf = CertificateDer::from_pem_slice(leaf_pem.as_bytes()).map_err(|e| e.to_string())?;
    let verifier = tokio_rustls::rustls::client::WebPkiServerVerifier::builder(Arc::new(roots))
        .build()
        .unwrap();
    tokio_rustls::rustls::client::danger::ServerCertVerifier::verify_server_cert(
        verifier.as_ref(),
        &leaf,
        &[],
        &ServerName::try_from(host.to_string()).unwrap(),
        &[],
        UnixTime::now(),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_makes_its_certificate_on_request_and_its_leaves_verify() {
    let rig = Rig::new();
    assert!(rig.engine.mitm().certificate().unwrap().is_none());
    assert!(
        rig.engine.mitm().issue_certificate("check.test").is_err(),
        "a leaf was issued without a CA"
    );
    let generated = rig.engine.mitm().generate_certificate().unwrap();
    let info = rig.engine.mitm().certificate().unwrap().unwrap();
    assert_eq!(info.fingerprint, generated.fingerprint);
    assert!(rig.home.path().join("mitm/ca.crt").exists());
    let leaf = rig.engine.mitm().issue_certificate("check.test").unwrap();
    verify_leaf(&info.pem, &leaf, "check.test").unwrap();

    let validation = rig
        .engine
        .mitm()
        .validate(serde_json::json!({
            "hostname": ["a.test"],
            "url-rewrite": ["^ok _ reject", "(broken _ reject", "# note"],
        }))
        .unwrap();
    let issues = &validation.issues;
    assert_eq!(issues.len(), 1, "{issues:?}");
    let listed = &issues["url-rewrite"];
    assert_eq!((listed.len(), listed[0].index), (1, 1));
    let read: Vec<u32> = validation.views["url-rewrite"]
        .iter()
        .map(|entry| entry.index)
        .collect();
    assert_eq!(read, [0]);
}

async fn decrypting_rig(rules: &str, lines: &str, capture: bool) -> (Rig, SocketAddr, String) {
    let server = tls_echo_server().await;
    let rig = Rig::new();
    let info = rig.engine.mitm().generate_certificate().unwrap();
    let config = format!(
        "hosts:\n  mitm.test: 127.0.0.1\n{}rules:\n{rules}",
        mitm_section(
            server.port(),
            &format!(
                "  ca-fingerprint: {}\n  skip-server-cert-verify: true\n{lines}",
                info.fingerprint
            )
        )
    );
    rig.setup(
        &config,
        BTreeMap::new(),
        CoreOptions {
            mitm_capture: capture,
            ..CoreOptions::default()
        },
    )
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    (rig, server, info.pem)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_decrypts_under_its_pinned_ca_only_while_the_host_finds_it_trusted() {
    let (rig, server, ca) = decrypting_rig("  - MATCH,DIRECT\n", "", false).await;
    let fingerprint = rig
        .engine
        .mitm()
        .certificate()
        .unwrap()
        .unwrap()
        .fingerprint;
    for (trusted, decrypts) in [
        (Some(String::new()), false),
        (Some(fingerprint), true),
        (None, true),
    ] {
        rig.engine
            .update(UpdateRequest {
                options: Some(CoreOptions {
                    mitm_trusted_ca: trusted.clone(),
                    ..CoreOptions::default()
                }),
                ..Default::default()
            })
            .await
            .unwrap();
        let through = tls_through(rig.mixed, "mitm.test", server.port(), &ca).await;
        assert_eq!(through.is_ok(), decrypts, "{trusted:?}");
    }
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_captures_the_exchanges_of_a_decrypted_connection() {
    let (rig, server, ca) = decrypting_rig(
        "  - MATCH,DIRECT\n",
        "  url-rewrite: ['/ad$ _ reject']\n  header-rewrite: ['http-request ^https://mitm\\.test header-add X-Mitm yes']\n",
        true,
    )
    .await;
    let port = server.port();
    let mut stream = tls_through(rig.mixed, "mitm.test", port, &ca)
        .await
        .unwrap();
    assert_eq!(exchange(&mut stream, "mitm.test", port, "/ad").await.0, 404);
    assert_eq!(
        exchange(&mut stream, "mitm.test", port, "/page").await,
        (200, "/page|yes".to_string())
    );

    let decrypted = rig
        .engine
        .connections()
        .into_iter()
        .find(|record| record.mitm.load(Ordering::SeqCst))
        .expect("no connection is marked as decrypted");
    let id = decrypted.id.clone();
    let mut list = None;
    assert!(
        eventually(|| {
            let read = rig.engine.mitm().exchanges(&id).unwrap();
            let done = read.list.exchanges.len() == 1 && !read.list.exchanges[0].pending;
            list = Some(read);
            done
        })
        .await,
        "exchanges of {id}: {:?}",
        list.map(|read| read.list)
    );
    let list = list.unwrap();
    assert_eq!((list.list.capturing, list.closed), (true, false));
    let exchange_id = list.list.exchanges[0].id;
    let answer = rig
        .engine
        .mitm()
        .query(&ExchangeQuery {
            facets: true,
            rate_from_ms: Some(0),
            ..ExchangeQuery::default()
        })
        .unwrap();
    let page = answer
        .exchanges
        .iter()
        .find(|summary| summary.id == exchange_id)
        .expect("the decrypted request is in the capture");
    assert_eq!(
        (page.host.as_str(), page.path.as_str(), page.status_class),
        ("mitm.test", "/page", StatusClass::Success)
    );
    assert_eq!(page.connection_id, Some(decrypted.seq));
    assert_eq!(answer.facets.unwrap().method.get("GET"), Some(&2));
    let found = rig.engine.mitm().exchange(exchange_id).unwrap().unwrap();
    assert_eq!(found.connection, id);
    assert_eq!(found.summary.status, 200);
    assert_eq!(found.request_header["X-Mitm"], ["yes"]);
    let body = rig.engine.mitm().body(exchange_id, true).unwrap().unwrap();
    assert_eq!(body.data, b"/page|yes");

    drop(stream);
    assert!(
        eventually(|| rig.engine.mitm().exchanges(&id).unwrap().closed).await,
        "{id} is still listed open"
    );
    assert_eq!(
        rig.engine
            .mitm()
            .exchanges(&id)
            .unwrap()
            .list
            .exchanges
            .len(),
        1
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_lists_the_requests_it_answers_or_the_rules_reject() {
    let (rig, server, ca) = decrypting_rig(
        "  - DST-PORT,1,REJECT\n  - MATCH,DIRECT\n",
        "  url-rewrite: ['/ad$ _ reject', '^https://.*/elsewhere$ https://127.0.0.1:1/']\n",
        true,
    )
    .await;
    let port = server.port();
    let mut stream = tls_through(rig.mixed, "mitm.test", port, &ca)
        .await
        .unwrap();
    exchange(&mut stream, "mitm.test", port, "/ad").await;
    exchange(&mut stream, "mitm.test", port, "/elsewhere").await;

    let rejected: Vec<_> = lock(&rig.events.seen)
        .iter()
        .filter_map(|event| match event {
            CoreEvent::Request(record)
                if record.mitm.load(Ordering::SeqCst)
                    && record.chains.iter().map(|c| c.as_ref()).eq(["REJECT"]) =>
            {
                Some(record.clone())
            }
            _ => None,
        })
        .collect();
    let mut listed: Vec<(String, String)> = rejected
        .iter()
        .filter_map(|record| {
            let exchanges = rig
                .engine
                .mitm()
                .exchanges(&record.id)
                .unwrap()
                .list
                .exchanges;
            (exchanges.len() == 1).then(|| {
                (
                    format!("{}({})", record.rule, record.rule_payload),
                    exchanges[0].url.clone(),
                )
            })
        })
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        vec![
            ("DstPort(1)".to_string(), "https://127.0.0.1:1/".to_string()),
            (
                "URL-REWRITE(/ad$)".to_string(),
                format!("https://mitm.test:{port}/ad")
            ),
        ]
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_leaves_a_listed_connection_the_rules_reject() {
    let (rig, server, ca) = decrypting_rig("  - MATCH,REJECT\n", "", false).await;
    assert!(
        tls_through(rig.mixed, "mitm.test", server.port(), &ca)
            .await
            .is_err(),
        "a connection the rules reject was answered"
    );
    rig.engine.shutdown().await;
}

impl Association {
    /// Whether a datagram to `host:port`, named as a SOCKS5 domain address or
    /// given as an address, comes back from the echo server behind it.
    async fn echoes_to(&self, host: &str, port: u16) -> bool {
        let mut packet = match host.parse::<Ipv4Addr>() {
            Ok(ip) => {
                let mut packet = vec![0, 0, 0, 1];
                packet.extend_from_slice(&ip.octets());
                packet
            }
            Err(_) => {
                let mut packet = vec![0, 0, 0, 3, u8::try_from(host.len()).unwrap()];
                packet.extend_from_slice(host.as_bytes());
                packet
            }
        };
        packet.extend_from_slice(&port.to_be_bytes());
        packet.extend_from_slice(b"datagram");
        let mut buf = [0u8; 256];
        for _ in 0..3 {
            self.socket.send_to(&packet, self.relay).await.unwrap();
            if let Ok(Ok((len, _))) =
                timeout(Duration::from_millis(500), self.socket.recv_from(&mut buf)).await
            {
                return buf[..len].ends_with(b"datagram");
            }
        }
        false
    }
}

/// A nameserver that answers every A query with the loopback address.
pub(super) async fn nameserver_answering(ip: [u8; 4]) -> SocketAddr {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf).await {
            let Some(end) = buf[12..len]
                .iter()
                .position(|&b| b == 0)
                .map(|at| 12 + at + 5)
            else {
                continue;
            };
            let is_a = buf.get(end - 4..end - 2) == Some(&[0, 1]);
            let mut answer = buf[..end].to_vec();
            answer[2..4].copy_from_slice(&[0x81, 0x80]);
            answer[6..12].copy_from_slice(&[0, u8::from(is_a), 0, 0, 0, 0]);
            if is_a {
                answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                answer.extend_from_slice(&ip);
            }
            let _ = socket.send_to(&answer, from).await;
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_drops_quic_to_a_listed_host_by_name_or_fake_ip() {
    let echo = udp_echo().await;
    let port = echo.port();
    let nameserver = nameserver_answering([127, 0, 0, 1]).await;
    let dns = port_to_bind_later();
    let rig = Rig::new();
    let info = rig.engine.mitm().generate_certificate().unwrap();
    let config = format!(
        "dns:\n  enable: true\n  listen: 127.0.0.1:{dns}\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n  nameserver:\n    - {nameserver}\n\
         mitm:\n  enable: true\n  hostname: ['quic.test:{port}', 'faked.test:{port}']\n  ca-fingerprint: {}\n\
         rules:\n  - MATCH,DIRECT\n",
        info.fingerprint
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let listed_fake = fake_ip_of(dns, "faked.test").await;
    let unlisted_fake = fake_ip_of(dns, "plain.test").await;
    assert_eq!(listed_fake.octets()[..2], [198, 18], "{listed_fake}");

    assert!(
        associate(rig.mixed)
            .await
            .echoes_to(&unlisted_fake.to_string(), port)
            .await,
        "UDP to an unlisted host was dropped"
    );
    assert!(
        !associate(rig.mixed)
            .await
            .echoes_to("quic.test", port)
            .await,
        "QUIC to a listed host went out"
    );
    assert!(
        !associate(rig.mixed)
            .await
            .echoes_to(&listed_fake.to_string(), port)
            .await,
        "QUIC to the fake IP of a listed host went out"
    );
    rig.engine.shutdown().await;
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_tasks_follow_the_core_and_reach_the_network() {
    let (server, hits) = http_server(HashMap::from([
        ("/tool", "pong".to_string()),
        ("/engine-started", "ok".to_string()),
        ("/network-changed", "ok".to_string()),
    ]))
    .await;
    let rig = Rig::new();
    let resources = rig.home.path().join("mitm/resources");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(
        resources.join("event.js"),
        format!("$httpClient.get('http://{server}/' + $event.name, () => $done())"),
    )
    .unwrap();
    std::fs::write(
        resources.join("tool.js"),
        format!(
            "$httpClient.get('http://{server}/tool', (error, response, body) => {{ console.log(body); $done({{ title: $trigger }}) }})"
        ),
    )
    .unwrap();
    rig.apply("rules:\n  - MATCH,DIRECT\n").await.unwrap();
    assert!(
        rig.engine.mitm().run_script("Tool").await.is_err(),
        "a script ran with decryption off"
    );

    rig.apply(
        "mitm:\n  enable: true\n  script:\n    - Started = type=event,event-name=engine-started,script-path=event.js\n    - Network = type=event,event-name=network-changed,script-path=event.js\n    - Tool = type=generic,script-path=tool.js\nrules:\n  - MATCH,DIRECT\n",
    )
    .await
    .unwrap();
    let output = rig.engine.mitm().run_script("Tool").await.unwrap();
    assert_eq!(output.result, r#"{"title":"button"}"#, "{output:?}");
    assert_eq!(output.logs, ["pong"]);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    rig.engine.network_changed();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "an event script ran while stopped"
    );
    rig.engine.start_listeners().await;
    assert!(
        eventually(|| hits.load(Ordering::SeqCst) == 2).await,
        "engine-started"
    );
    rig.engine.network_changed();
    assert!(
        eventually(|| hits.load(Ordering::SeqCst) == 3).await,
        "network-changed"
    );
    rig.engine.stop_listeners().await;
    rig.engine.network_changed();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        3,
        "an event script ran after the stop"
    );
    rig.engine.shutdown().await;
}

/// Resident memory of the whole test process, client and origin included, in MiB.
fn resident_mib() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .unwrap()
        / 1024.0
}

/// What `leaks` counts as allocated and not freed, which RSS on macOS does not show: its
/// allocator keeps freed pages resident.
fn live_heap() -> Option<String> {
    let out = std::process::Command::new("leaks")
        .args([std::process::id().to_string(), "-quiet".to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|line| line.contains("nodes malloced"))?;
    Some(
        line.split_once(": ")
            .map_or(line, |(_, rest)| rest)
            .to_string(),
    )
}

/// Whether held decrypted sessions grow as they carry requests, and whether memory comes
/// back to a level when they close: `MM_ROUNDS` rounds of opening `MM_SESSIONS` sessions, one
/// request on each `MM_REQUESTS` times over, then closing them all. Run by hand:
/// `cargo test -p concord-engine --release --test e2e held_sessions -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement, run by hand"]
async fn held_sessions_neither_grow_nor_stay_once_closed() {
    let env = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let (sessions, requests, rounds) = (
        env("MM_SESSIONS", 300),
        env("MM_REQUESTS", 20),
        env("MM_ROUNDS", 4),
    );
    let (rig, server, ca) = decrypting_rig("  - MATCH,DIRECT\n", "", false).await;
    let port = server.port();
    let mut warm = tls_through(rig.mixed, "mitm.test", port, &ca)
        .await
        .unwrap();
    assert_eq!(exchange(&mut warm, "mitm.test", port, "/").await.0, 200);
    drop(warm);
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The rig keeps every event it is sent, records of closed connections included.
    lock(&rig.events.seen).clear();
    let start = resident_mib();
    let mut closed = Vec::new();
    for round in 0..rounds {
        let mut held = Vec::with_capacity(sessions);
        for _ in 0..sessions {
            held.push(
                tls_through(rig.mixed, "mitm.test", port, &ca)
                    .await
                    .unwrap(),
            );
        }
        let opened = resident_mib();
        let mut after = Vec::new();
        for _ in 0..requests {
            for stream in &mut held {
                assert_eq!(exchange(stream, "mitm.test", port, "/x").await.0, 200);
            }
            after.push(resident_mib());
        }
        drop(held);
        tokio::time::sleep(Duration::from_secs(2)).await;
        lock(&rig.events.seen).clear();
        let now = resident_mib();
        closed.push(now);
        if let Some(live) = live_heap() {
            println!("MM-SESSIONS round {round} live heap after closing: {live}");
        }
        println!(
            "MM-SESSIONS round {round}: {sessions} open +{:.1} MiB over the start, after 1 and {requests} requests each +{:.1} / +{:.1}, closed +{:.1}",
            opened - start,
            after[0] - start,
            after[after.len() - 1] - start,
            now - start,
        );
    }
    println!(
        "MM-SESSIONS start {start:.1} MiB, closed after each round {:?}",
        closed
            .iter()
            .map(|mib| format!("{:.1}", mib - start))
            .collect::<Vec<_>>()
    );
    rig.engine.shutdown().await;
}

/// Holds `mitm.test` through a handover that withdraws it: the first wait for the network to
/// settle ends with the name gone.
#[derive(Default)]
struct Handover {
    withdrawn: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl concord_common::mesh::MeshClaims for Handover {
    fn name(&self, host: &str) -> concord_common::mesh::NameClaim {
        use concord_common::mesh::NameClaim;
        match host == "mitm.test" && !self.withdrawn.load(Ordering::SeqCst) {
            true => NameClaim::Guarded,
            false => NameClaim::No,
        }
    }

    fn addr(&self, _ip: std::net::IpAddr) -> Option<Arc<str>> {
        None
    }

    fn subnet(&self, _ip: std::net::IpAddr) -> Option<Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.withdrawn.store(true, Ordering::SeqCst);
    }
}

/// A nameserver that never answers, and how many queries it was sent.
async fn counting_nameserver() -> (SocketAddr, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let counting = asked.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while socket.recv_from(&mut buf).await.is_ok() {
            counting.fetch_add(1, Ordering::SeqCst);
        }
    });
    (addr, asked)
}

/// A listed connection the network refused once MITM routed it there, for a name the network
/// withdrew, is closed rather than handed back to the tunnel: routed again, the name would go to
/// the profile's nameserver.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_closes_a_connection_the_network_refused_instead_of_routing_it_again() {
    let (nameserver, asked) = counting_nameserver().await;
    let build = |config| Engine::with_mesh(config, Arc::new(Handover::default()));
    let platform = Arc::new(NativePlatform::new());
    let rig = Rig::built(tempfile::tempdir().unwrap(), build, platform);
    let info = rig.engine.mitm().generate_certificate().unwrap();
    let config = format!(
        "dns:\n  enable: true\n  nameserver:\n    - {nameserver}\n\
         proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: 9}}\n\
         {}rules:\n  - MATCH,DIRECT\n",
        mitm_section(
            443,
            &format!(
                "  decrypt-tls: true\n  ca-fingerprint: {}\n",
                info.fingerprint
            )
        )
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;

    let stream = socks_connect(rig.mixed, "mitm.test", 443).await.unwrap();
    let handshake = timeout(PATIENCE, tls_to("mitm.test", &info.pem, stream))
        .await
        .expect("the core held the refused connection open");
    let Err(closed) = handshake else {
        panic!("a refused connection was answered");
    };
    assert!(
        matches!(
            closed.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        ),
        "the core did not close the connection: {closed}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    rig.engine.shutdown().await;
}
