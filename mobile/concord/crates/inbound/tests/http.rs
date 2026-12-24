mod common;

use common::*;
use concord_common::sync::lock;
use concord_common::{Address, InboundKind};
use concord_inbound::{ListenSpec, ListenerKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn http_only() -> ListenSpec {
    ListenSpec {
        http_port: Some(0),
        ..Default::default()
    }
}

async fn read_response(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let head = String::from_utf8(read_until(stream, b"\r\n\r\n").await).unwrap();
    let length = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: ").map(str::to_owned))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    let body = read_exact(stream, length).await;
    (head, body)
}

fn request(target: &str, host: &str, extra: &str) -> String {
    format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n")
}

const KEEP: &str = "Proxy-Connection: keep-alive\r\n";

#[tokio::test]
async fn connect_replies_200_and_hands_over_the_stream_with_early_bytes() {
    let run = start(http_only(), Fake::echo()).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\nearly")
        .await
        .unwrap();
    let head = read_until(&mut stream, b"\r\n\r\n").await;
    assert_eq!(head, b"HTTP/1.1 200 Connection established\r\n\r\n");
    assert_eq!(read_exact(&mut stream, 5).await, b"early");
    stream.write_all(b"later").await.unwrap();
    assert_eq!(read_exact(&mut stream, 5).await, b"later");

    let meta = run.fake.flow(0);
    assert_eq!(meta.inbound.kind, InboundKind::Https);
    assert_eq!(&*meta.inbound.name, "DEFAULT-HTTP");
    assert_eq!(meta.dst, Address::new("example.com", 443));
    assert_eq!(meta.src, stream.local_addr().unwrap());
    assert_eq!(meta.inbound.user_agent, None);
}

#[tokio::test]
async fn connect_follows_the_request_version_and_defaults_to_port_80() {
    let run = start(http_only(), Fake::echo()).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(b"CONNECT bare.test HTTP/1.0\r\n\r\n")
        .await
        .unwrap();
    let head = read_until(&mut stream, b"\r\n\r\n").await;
    assert_eq!(head, b"HTTP/1.0 200 Connection established\r\n\r\n");
    wait_for(|| run.fake.flow_count() == 1).await;
    assert_eq!(run.fake.flow(0).dst, Address::new("bare.test", 80));
}

#[tokio::test]
async fn connect_keeps_its_user_agent_for_the_rules() {
    let run = start(http_only(), Fake::echo()).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(b"CONNECT a.test:443 HTTP/1.1\r\nUser-Agent: Foo/1.0 (x)\r\n\r\n")
        .await
        .unwrap();
    read_until(&mut stream, b"\r\n\r\n").await;
    wait_for(|| run.fake.flow_count() == 1).await;
    assert_eq!(
        run.fake.flow(0).inbound.user_agent.as_deref(),
        Some("Foo/1.0 (x)")
    );
}

#[tokio::test]
async fn idle_upstream_is_actively_evicted_during_long_in_flight_exchange_without_pool_ops() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Notify;

    let b_closed = Arc::new(Notify::new());
    let a_entered = Arc::new(Notify::new());
    let a_release = Arc::new(Notify::new());
    let b_closed_c = b_closed.clone();
    let a_entered_c = a_entered.clone();
    let a_release_c = a_release.clone();

    let fake = Fake::new(move |meta, stream| {
        let is_b = meta.dst == Address::new("b.test", 80);
        let b_closed = b_closed_c.clone();
        let a_entered = a_entered_c.clone();
        let a_release = a_release_c.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                buf.clear();
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match rd.read(&mut chunk).await {
                        Ok(0) | Err(_) => {
                            if is_b {
                                b_closed.notify_one();
                            }
                            return;
                        }
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                if !is_b {
                    a_entered.notify_one();
                    a_release.notified().await;
                }
                if wr.write_all(&ok("ok")).await.is_err() {
                    return;
                }
            }
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;

    // Warm b.test so it sits idle in the per-connection upstream pool.
    stream
        .write_all(request("http://b.test/", "b.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"ok");

    // Start a single long in-flight exchange on a.test (ZERO further pool operations).
    stream
        .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    a_entered.notified().await;

    // Advance virtual time past 90 s while a.test is still blocked mid-exchange;
    // b.test must be actively closed without waiting for a.test to finish or another take/put.
    let closed_wait = b_closed.notified();
    tokio::pin!(closed_wait);
    closed_wait.as_mut().enable();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(91)).await;
    tokio::time::resume();

    tokio::time::timeout(Duration::from_secs(2), closed_wait)
        .await
        .expect("idle b.test upstream must be evicted at 90 s during long a.test exchange");

    a_release.notify_one();
    assert_eq!(read_response(&mut stream).await.1, b"ok");
}

#[tokio::test]
async fn repeated_407_respects_four_second_idle_and_total_handshake_deadline() {
    use std::time::Duration;

    let (fake, _) = origin(|_, _| ok("ok"));
    let run = start(with_auth(http_only()), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // Part 1: After first 407 on keep-alive, going idle for > 4 s closes the connection
    // (must NOT stay on the 15 s initial-head timeout).
    let mut s1 = connect(addr).await;
    s1.write_all(request("http://a.test/1", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut s1).await;
    assert!(head.starts_with("HTTP/1.1 407 "), "{head}");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::time::resume();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), s1.read_to_end(&mut rest))
        .await
        .expect("idle connection after 407 must close after 4 s")
        .unwrap();
    assert!(rest.is_empty());

    // Part 2: Repeated 407 retries every 3 s (< 4 s idle) must still hit total 15 s auth deadline.
    let mut s2 = connect(addr).await;
    let mut closed = false;
    for i in 0..8 {
        if s2
            .write_all(request(&format!("http://a.test/r{i}"), "a.test", KEEP).as_bytes())
            .await
            .is_err()
        {
            closed = true;
            break;
        }
        let mut peek = [0u8; 1];
        let mut line = Vec::new();
        match tokio::time::timeout(Duration::from_secs(2), s2.read(&mut peek)).await {
            Ok(Ok(0)) | Ok(Err(_)) => {
                closed = true;
                break;
            }
            Ok(Ok(1)) => {
                line.push(peek[0]);
                while !line.ends_with(b"\r\n\r\n") {
                    let n = s2.read(&mut peek).await.unwrap_or(0);
                    if n == 0 {
                        closed = true;
                        break;
                    }
                    line.push(peek[0]);
                }
                if closed {
                    break;
                }
            }
            _ => panic!("timed out waiting for 407 or close"),
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();
    }
    assert!(
        closed,
        "repeated 407 attempts must not extend unauthenticated handshake past 15 s"
    );
}

#[tokio::test]
async fn a_plain_request_is_rewritten_and_the_response_relayed() {
    let (fake, seen) = origin(|_, _| ok("hello"));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    let extra = format!(
        "{KEEP}Proxy-Authorization: Basic eDp5\r\nConnection: X-Secret\r\nX-Secret: 1\r\nAccept: */*\r\n"
    );
    stream
        .write_all(request("http://origin.test/a?b=1", "origin.test", &extra).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert_eq!(body, b"hello");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("Proxy-Connection: keep-alive\r\n"), "{head}");
    assert!(head.contains("Connection: keep-alive\r\n"));
    assert!(head.contains("Keep-Alive: timeout=4\r\n"));

    let upstream = lock(&seen)[0].clone();
    assert!(
        upstream.starts_with("GET /a?b=1 HTTP/1.1\r\nHost: origin.test\r\n"),
        "{upstream}"
    );
    assert!(upstream.contains("Accept: */*\r\n"));
    for gone in ["Proxy-", "X-Secret", "Connection"] {
        assert!(!upstream.contains(gone), "{gone} leaked: {upstream}");
    }
    let meta = run.fake.flow(0);
    assert_eq!(meta.inbound.kind, InboundKind::Http);
    assert_eq!(meta.dst, Address::new("origin.test", 80));
}

#[tokio::test]
async fn keep_alive_reuses_a_flow_per_host_and_dials_each_new_host() {
    let (fake, seen) = origin(|head, _| {
        ok(if head.contains("host: b.test") {
            "b"
        } else {
            "a"
        })
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    for (url, host, want) in [
        ("http://a.test/1", "a.test", "a"),
        ("http://a.test/2", "a.test", "a"),
        ("http://b.test/3", "b.test", "b"),
        ("http://a.test/4", "a.test", "a"),
    ] {
        stream
            .write_all(request(url, host, KEEP).as_bytes())
            .await
            .unwrap();
        let (_, body) = read_response(&mut stream).await;
        assert_eq!(body, want.as_bytes());
    }
    assert_eq!(lock(&seen).len(), 4);
    assert_eq!(run.fake.flow_count(), 2);
    assert_eq!(run.fake.flow(0).dst, Address::new("a.test", 80));
    assert_eq!(run.fake.flow(1).dst, Address::new("b.test", 80));
}

#[tokio::test]
async fn without_proxy_connection_keep_alive_the_client_connection_closes() {
    let (fake, _) = origin(|_, _| ok("x"));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("http://a.test/", "a.test", "").as_bytes())
        .await
        .unwrap();
    let mut all = String::from_utf8(read_to_close(&mut stream).await).unwrap();
    assert!(all.contains("Connection: close\r\n"), "{all}");
    assert!(all.ends_with("\r\n\r\nx"));
    all.clear();
}

#[tokio::test]
async fn port_80_is_dropped_from_the_host_header_and_other_ports_stay() {
    let (fake, seen) = origin(|_, _| ok("x"));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    for (url, host) in [
        ("http://p.test:80/", "p.test:80"),
        ("http://p.test:8080/", "p.test:8080"),
    ] {
        stream
            .write_all(request(url, host, KEEP).as_bytes())
            .await
            .unwrap();
        read_response(&mut stream).await;
    }
    let seen = lock(&seen).clone();
    assert!(seen[0].contains("Host: p.test\r\n"), "{}", seen[0]);
    assert!(seen[1].contains("Host: p.test:8080\r\n"), "{}", seen[1]);
    assert_eq!(run.fake.flow(0).dst, Address::new("p.test", 80));
    assert_eq!(run.fake.flow(1).dst, Address::new("p.test", 8080));
}

#[tokio::test]
async fn a_request_for_the_proxys_own_origin_form_path_is_a_400() {
    let run = start(http_only(), Fake::echo()).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("/", "127.0.0.1:7890", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{head}");
    assert!(body.is_empty());
    assert_eq!(run.fake.flow_count(), 0);
}

#[tokio::test]
async fn https_urls_are_not_proxied_in_clear() {
    let run = start(http_only(), Fake::echo()).await;
    let addr = run.addr(ListenerKind::Http).await;
    let mut stream = connect(addr).await;
    stream
        .write_all(request("https://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");

    let mut ws = connect(addr).await;
    ws.write_all(
        b"GET wss://a.test/ws HTTP/1.1\r\nHost: a.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(read_to_close(&mut ws).await.is_empty());
    assert_eq!(run.fake.flow_count(), 0);
}

#[tokio::test]
async fn a_failed_dial_is_a_502() {
    let fake = Fake::new(|_, stream| drop(stream));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("http://down.test/", "down.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
    stream
        .write_all(request("http://down.test/", "down.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
}

fn with_auth(mut spec: ListenSpec) -> ListenSpec {
    spec.authentication = vec![("alice".into(), "secret".into())];
    spec
}

#[tokio::test]
async fn missing_vs_wrong_credentials_return_407_and_403() {
    let (fake, _) = origin(|_, _| ok("fine"));
    let run = start(with_auth(http_only()), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;

    // Missing Proxy-Authorization -> 407 with bare Proxy-Authenticate: Basic.
    stream
        .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(
        head.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
        "{head}"
    );
    assert!(head.contains("Proxy-Authenticate: Basic\r\n"), "{head}");
    assert!(!head.contains("realm="), "{head}");
    assert!(head.contains("Content-Length: 0\r\n"));

    // Non-Basic scheme on untrusted connection -> 407.
    let bearer = format!("{KEEP}Proxy-Authorization: Bearer tok\r\n");
    stream
        .write_all(request("http://a.test/", "a.test", &bearer).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(
        head.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
        "{head}"
    );
    assert!(head.contains("Proxy-Authenticate: Basic\r\n"), "{head}");

    // Wrong password and malformed Basic credentials -> 403 Forbidden without Proxy-Authenticate.
    for bad_hdr in [
        "Proxy-Authorization: Basic YWxpY2U6bm9wZQ==\r\n",
        "Proxy-Authorization: Basic !!!\r\n",
    ] {
        let bad = format!("{KEEP}{bad_hdr}");
        stream
            .write_all(request("http://a.test/", "a.test", &bad).as_bytes())
            .await
            .unwrap();
        let (head, _) = read_response(&mut stream).await;
        assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
        assert!(
            !head.to_ascii_lowercase().contains("proxy-authenticate:"),
            "403 must not emit Proxy-Authenticate: {head}"
        );
    }
    assert_eq!(run.fake.flow_count(), 0);

    // Valid Basic (case-insensitive scheme) -> 200 OK.
    let good = format!("{KEEP}Proxy-Authorization: bAsIc YWxpY2U6c2VjcmV0\r\n");
    stream
        .write_all(request("http://a.test/", "a.test", &good).as_bytes())
        .await
        .unwrap();
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"fine");
    assert_eq!(run.fake.flow(0).inbound.user.as_deref(), Some("alice"));
}

#[tokio::test]
async fn connect_requires_credentials_and_records_the_user() {
    let run = start(with_auth(http_only()), Fake::echo()).await;
    let addr = run.addr(ListenerKind::Http).await;
    let mut denied = connect(addr).await;
    denied
        .write_all(b"CONNECT a.test:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    assert!(
        read_to_close(&mut denied)
            .await
            .starts_with(b"HTTP/1.1 407")
    );
    assert_eq!(run.fake.flow_count(), 0);

    let mut stream = connect(addr).await;
    stream
        .write_all(
            b"CONNECT a.test:443 HTTP/1.1\r\nProxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n\r\n",
        )
        .await
        .unwrap();
    read_until(&mut stream, b"\r\n\r\n").await;
    stream.write_all(b"z").await.unwrap();
    assert_eq!(read_exact(&mut stream, 1).await, b"z");
    assert_eq!(run.fake.flow(0).inbound.user.as_deref(), Some("alice"));
}

#[tokio::test]
async fn trusted_keep_alive_preserves_client_and_pool_when_auth_omitted() {
    let (fake, _) = origin(|_, _| ok("ok"));
    let run = start(with_host(with_auth(http_only())), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // 1. User credential: req 1 authenticates as alice; req 2 omits auth and reuses the idle
    //    upstream to a.test; req 3 omits auth to b.test and preserves alice on the new flow.
    let mut stream = connect(addr).await;
    let good = format!("{KEEP}Proxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n");
    stream
        .write_all(request("http://a.test/1", "a.test", &good).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"ok");
    assert_eq!(run.fake.flow_count(), 1);
    assert_eq!(run.fake.flow(0).inbound.user.as_deref(), Some("alice"));

    stream
        .write_all(request("http://a.test/2", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"ok");
    assert_eq!(
        run.fake.flow_count(),
        1,
        "omitting Proxy-Authorization on a trusted connection must keep the upstream pool"
    );

    stream
        .write_all(request("http://b.test/3", "b.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"ok");
    assert_eq!(run.fake.flow_count(), 2);
    assert_eq!(run.fake.flow(1).inbound.user.as_deref(), Some("alice"));
    assert!(!run.fake.flow(1).inbound.host);

    // 2. Host credential on BOTH auth-required and open/skip-auth listeners: req 1 authenticates
    //    as Host, req 2 omitting auth keeps Host & upstream pool, req 3 with explicit non-Basic -> 403.
    let mut skip_spec = with_host(with_auth(http_only()));
    skip_spec.skip_auth = vec!["127.0.0.0/8".parse().unwrap()];
    for spec in [
        with_host(with_auth(http_only())),
        with_host(http_only()),
        skip_spec,
    ] {
        let (fake, _) = origin(|_, _| ok("ok"));
        let run = start(spec, fake).await;
        let mut host_stream = connect(run.addr(ListenerKind::Http).await).await;
        host_stream
            .write_all(
                request("http://a.test/h1", "a.test", &format!("{KEEP}{HOST_AUTH}")).as_bytes(),
            )
            .await
            .unwrap();
        assert_eq!(read_response(&mut host_stream).await.1, b"ok");
        assert!(run.fake.flow(0).inbound.host);

        host_stream
            .write_all(request("http://a.test/h2", "a.test", KEEP).as_bytes())
            .await
            .unwrap();
        assert_eq!(read_response(&mut host_stream).await.1, b"ok");
        assert_eq!(
            run.fake.flow_count(),
            1,
            "omitting Proxy-Authorization after Host auth must keep upstream pool"
        );

        host_stream
            .write_all(request("http://b.test/h3", "b.test", KEEP).as_bytes())
            .await
            .unwrap();
        assert_eq!(read_response(&mut host_stream).await.1, b"ok");
        assert!(run.fake.flow(1).inbound.host);
        assert_eq!(run.fake.flow(1).inbound.user, None);

        for bad in [
            WRONG_HOST_AUTH,
            "Proxy-Authorization: Basic YWxpY2U6bm9wZQ==\r\n",
            "Proxy-Authorization: Basic !!!\r\n",
            "Proxy-Authorization: Bearer bogus\r\n",
        ] {
            let bad_hdr = format!("{KEEP}{bad}");
            host_stream
                .write_all(request("http://b.test/h4", "b.test", &bad_hdr).as_bytes())
                .await
                .unwrap();
            let (head, _) = read_response(&mut host_stream).await;
            assert!(
                head.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{bad}: {head}"
            );
            assert_eq!(run.fake.flow_count(), 2, "{bad} must not route");
        }

        // Rejected headers must neither clear the idle pool nor downgrade Trusted(Host).
        host_stream
            .write_all(request("http://a.test/h5", "a.test", KEEP).as_bytes())
            .await
            .unwrap();
        assert_eq!(read_response(&mut host_stream).await.1, b"ok");
        assert_eq!(run.fake.flow_count(), 2);

        host_stream
            .write_all(request("http://c.test/h6", "c.test", KEEP).as_bytes())
            .await
            .unwrap();
        assert_eq!(read_response(&mut host_stream).await.1, b"ok");
        assert_eq!(run.fake.flow_count(), 3);
        assert!(run.fake.flow(2).inbound.host);
        assert_eq!(run.fake.flow(2).inbound.user, None);
    }

    // 3. Reloading listener credentials applies to new connections without dropping an already
    //    established keep-alive HTTP session (accept-time credential snapshot matching mihomo).
    let (fake, _) = origin(|_, _| ok("ok"));
    let initial = with_auth(http_only());
    let run = start(initial.clone(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;
    let mut existing = connect(addr).await;
    let good = format!("{KEEP}Proxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n");
    existing
        .write_all(request("http://a.test/pre", "a.test", &good).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut existing).await.1, b"ok");
    assert_eq!(run.fake.flow_count(), 1);

    let reloaded = ListenSpec {
        authentication: vec![("bob".into(), "bobpw".into())],
        ..initial
    };
    assert!(reconcile(&run, &reloaded).await.is_empty());

    // Existing open session keeps its accept-time identity and idle pool without disconnecting.
    existing
        .write_all(request("http://a.test/post", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut existing).await.1, b"ok");
    assert_eq!(run.fake.flow_count(), 1);

    // New connection sees the reloaded policy immediately: old alice -> 403, new bob -> 200.
    let mut fresh = connect(addr).await;
    fresh
        .write_all(request("http://a.test/old", "a.test", &good).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut fresh).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 1);

    let bob_good = format!("{KEEP}{BOB_AUTH}");
    fresh
        .write_all(request("http://b.test/new", "b.test", &bob_good).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut fresh).await.1, b"ok");
    assert_eq!(run.fake.flow_count(), 2);
    assert_eq!(run.fake.flow(1).inbound.user.as_deref(), Some("bob"));
}

fn with_host(spec: ListenSpec) -> ListenSpec {
    ListenSpec {
        host_credential: Some(("flclash".into(), "s3cret".into())),
        ..spec
    }
}

const HOST_AUTH: &str = "Proxy-Authorization: Basic ZmxjbGFzaDpzM2NyZXQ=\r\n";
const WRONG_HOST_AUTH: &str = "Proxy-Authorization: Basic ZmxjbGFzaDpndWVzcw==\r\n";

#[tokio::test]
async fn the_host_credential_passes_authentication_and_never_reaches_the_origin() {
    for spec in [with_host(http_only()), with_host(with_auth(http_only()))] {
        let (fake, seen) = origin(|_, _| ok("fine"));
        let run = start(spec, fake).await;
        let addr = run.addr(ListenerKind::Http).await;
        let mut stream = connect(addr).await;
        let extra = format!("{KEEP}{HOST_AUTH}");
        stream
            .write_all(request("http://a.test/", "a.test", &extra).as_bytes())
            .await
            .unwrap();
        assert_eq!(read_response(&mut stream).await.1, b"fine");
        let upstream = lock(&seen)[0].clone();
        for gone in ["Proxy-", "ZmxjbGFzaDpzM2NyZXQ="] {
            assert!(!upstream.contains(gone), "{gone} leaked: {upstream}");
        }
        let meta = run.fake.flow(0);
        assert!(meta.inbound.host);
        assert_eq!(meta.inbound.user, None);

        let mut tunnel = connect(addr).await;
        tunnel
            .write_all(format!("CONNECT b.test:443 HTTP/1.1\r\n{HOST_AUTH}\r\n").as_bytes())
            .await
            .unwrap();
        let head = read_until(&mut tunnel, b"\r\n\r\n").await;
        assert!(head.starts_with(b"HTTP/1.1 200"));
        wait_for(|| run.fake.flow_count() == 2).await;
        let meta = run.fake.flow(1);
        assert!(meta.inbound.host);
        assert_eq!(meta.inbound.user, None);
    }
}

#[tokio::test]
async fn a_wrong_host_credential_is_an_ordinary_credential() {
    let (fake, _) = origin(|_, _| ok("fine"));
    let run = start(with_host(http_only()), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    let extra = format!("{KEEP}{WRONG_HOST_AUTH}");
    stream
        .write_all(request("http://a.test/", "a.test", &extra).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"fine");
    let meta = run.fake.flow(0);
    assert!(!meta.inbound.host);
    assert_eq!(meta.inbound.user.as_deref(), Some("flclash"));

    let (fake, _) = origin(|_, _| ok("fine"));
    let run = start(with_host(with_auth(http_only())), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("http://a.test/", "a.test", &extra).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 0);
}

#[tokio::test]
async fn request_bodies_pass_with_length_and_with_chunked_framing() {
    let (fake, seen) = origin(|_, body| ok(&String::from_utf8_lossy(body)));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(
            format!("POST http://a.test/up HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 5\r\n\r\nhello")
                .as_bytes(),
        )
        .await
        .unwrap();
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"hello");

    stream
        .write_all(
            format!(
                "POST http://a.test/up HTTP/1.1\r\nHost: a.test\r\n{KEEP}Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n");
    let second = lock(&seen)[1].clone();
    assert!(
        second.contains("Transfer-Encoding: chunked\r\n"),
        "{second}"
    );
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn chunked_responses_keep_their_framing_and_the_connection_is_reusable() {
    let (fake, _) = origin(|_, _| {
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"
            .to_vec()
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    for _ in 0..2 {
        stream
            .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
            .await
            .unwrap();
        let head = read_until(&mut stream, b"\r\n\r\n").await;
        let head = String::from_utf8(head).unwrap();
        assert!(head.contains("Transfer-Encoding: chunked\r\n"), "{head}");
        assert!(head.contains("Connection: keep-alive\r\n"));
        let body = read_until(&mut stream, b"0\r\n\r\n").await;
        assert_eq!(body, b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n");
    }
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn a_response_that_runs_to_eof_closes_the_client_connection() {
    let fake = Fake::new(|_, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = [0u8; 1024];
            let _ = rd.read(&mut buf).await;
            let _ = wr.write_all(b"HTTP/1.1 200 OK\r\n\r\nstreamed body").await;
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let all = String::from_utf8(read_to_close(&mut stream).await).unwrap();
    assert!(all.contains("Connection: close\r\n"), "{all}");
    assert!(all.ends_with("\r\n\r\nstreamed body"), "{all}");
}

#[tokio::test]
async fn head_responses_carry_a_length_but_no_body_and_keep_the_connection() {
    let (fake, _) = origin(|head, _| {
        if head.starts_with("head ") {
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n".to_vec()
        } else {
            ok("next")
        }
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(format!("HEAD http://a.test/ HTTP/1.1\r\nHost: a.test\r\n{KEEP}\r\n").as_bytes())
        .await
        .unwrap();
    let head = String::from_utf8(read_until(&mut stream, b"\r\n\r\n").await).unwrap();
    assert!(head.contains("Content-Length: 5\r\n"), "{head}");
    stream
        .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"next");
}

#[tokio::test]
async fn an_idle_flow_the_origin_closed_is_redialed() {
    let fake = Fake::new(|_, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = [0u8; 1024];
            let _ = rd.read(&mut buf).await;
            let _ = wr.write_all(&ok("once")).await;
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    for _ in 0..2 {
        stream
            .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
            .await
            .unwrap();
        let (head, body) = read_response(&mut stream).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(body, b"once");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(run.fake.flow_count(), 2);
}

#[tokio::test]
async fn interim_1xx_responses_are_consumed_without_forwarding() {
    let fake = Fake::new(|_, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = rd.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            wr.write_all(b"HTTP/1.1 103 Early Hints\r\nLink: </style.css>; rel=preload\r\n\r\n")
                .await
                .unwrap();
            wr.write_all(&ok("final")).await.unwrap();
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(request("http://a.test/", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(!head.contains("103"), "{head}");
    assert_eq!(body, b"final");
}

#[tokio::test]
async fn upgrade_requests_are_forwarded_and_the_connection_switches_protocols() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let record = seen.clone();
    let fake = Fake::new(move |_, stream| {
        let record = record.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = rd.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            *lock(&record) = String::from_utf8_lossy(&buf).into_owned();
            wr.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nProxy-Connection: x\r\n\r\nwelcome",
            )
            .await
            .unwrap();
            let _ = tokio::io::copy(&mut rd, &mut wr).await;
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(
            b"GET http://ws.test/chat HTTP/1.1\r\nHost: ws.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nProxy-Connection: keep-alive\r\n\r\nearly-frame",
        )
        .await
        .unwrap();
    let head = String::from_utf8(read_until(&mut stream, b"\r\n\r\n").await).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
        "{head}"
    );
    assert!(!head.contains("Proxy-Connection"), "{head}");
    assert_eq!(read_exact(&mut stream, 7).await, b"welcome");
    assert_eq!(read_exact(&mut stream, 11).await, b"early-frame");
    stream.write_all(b"more").await.unwrap();
    assert_eq!(read_exact(&mut stream, 4).await, b"more");

    let upstream = lock(&seen).clone();
    assert!(
        upstream.starts_with("GET /chat HTTP/1.1\r\nHost: ws.test\r\n"),
        "{upstream}"
    );
    assert!(upstream.contains("Upgrade: websocket\r\n"));
    assert!(upstream.contains("Connection: Upgrade\r\n"));
    assert!(!upstream.contains("Proxy-"));
    assert_eq!(run.fake.flow(0).dst, Address::new("ws.test", 80));
}

#[tokio::test]
async fn garbage_closes_the_connection_without_touching_the_handler() {
    let run = start(http_only(), Fake::echo()).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03\r\n\r\n")
        .await
        .unwrap();
    assert!(read_to_close(&mut stream).await.is_empty());
    assert_eq!(run.fake.flow_count(), 0);
}

fn with_two_users(mut spec: ListenSpec) -> ListenSpec {
    spec.authentication = vec![
        ("alice".into(), "secret".into()),
        ("bob".into(), "bobpw".into()),
    ];
    spec
}

const ALICE_AUTH: &str = "Proxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n";
const ALICE_BAD: &str = "Proxy-Authorization: Basic YWxpY2U6d3Jvbmc=\r\n";
const BOB_AUTH: &str = "Proxy-Authorization: Basic Ym9iOmJvYnB3\r\n";
const BOB_BAD: &str = "Proxy-Authorization: Basic Ym9iOndyb25n\r\n";

#[tokio::test]
async fn trusted_keep_alive_rejects_explicit_wrong_credentials_and_allows_omitted_connect() {
    let (fake, seen) = origin(|_, _| ok("ok"));
    let run = start(with_two_users(http_only()), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;

    let alice_req = format!("{KEEP}{ALICE_AUTH}");
    stream
        .write_all(request("http://a.test/1", "a.test", &alice_req).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");
    assert_eq!(run.fake.flow_count(), 1);
    assert_eq!(run.fake.flow(0).inbound.user.as_deref(), Some("alice"));

    // Explicit wrong credentials on a trusted connection must still return 403 and never route.
    let bad_bob = format!("{KEEP}{BOB_BAD}");
    stream
        .write_all(request("http://a.test/2", "a.test", &bad_bob).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert!(!head.to_ascii_lowercase().contains("proxy-authenticate:"));
    assert_eq!(run.fake.flow_count(), 1);
    assert_eq!(lock(&seen).len(), 1);

    // Explicit non-Basic scheme on a trusted connection must also return 403 and never route.
    let non_basic = format!("{KEEP}Proxy-Authorization: Bearer bogus\r\n");
    stream
        .write_all(request("http://a.test/2b", "a.test", &non_basic).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 1);
    assert_eq!(lock(&seen).len(), 1);

    // Omitting Proxy-Authorization on a trusted connection is allowed and reuses alice's pool.
    stream
        .write_all(request("http://a.test/3", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");
    assert_eq!(run.fake.flow_count(), 1);
    assert_eq!(lock(&seen).len(), 2);

    // Valid user switch clears the upstream pool and dials under bob.
    let bob_req = format!("{KEEP}{BOB_AUTH}");
    stream
        .write_all(request("http://a.test/4", "a.test", &bob_req).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");
    assert_eq!(run.fake.flow_count(), 2);
    assert_eq!(run.fake.flow(1).inbound.user.as_deref(), Some("bob"));

    // CONNECT and Upgrade with explicit bad credentials on trusted connection return 403.
    stream
        .write_all(format!("CONNECT c.test:443 HTTP/1.1\r\n{KEEP}{ALICE_BAD}\r\n").as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 2);

    stream
        .write_all(
            format!(
                "GET http://ws.test/chat HTTP/1.1\r\nHost: ws.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{KEEP}{ALICE_BAD}\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 2);

    // CONNECT omitting Proxy-Authorization on trusted connection succeeds under preserved bob.
    stream
        .write_all(b"CONNECT c.test:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let head = String::from_utf8(read_until(&mut stream, b"\r\n\r\n").await).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 200 Connection established"),
        "{head}"
    );
    wait_for(|| run.fake.flow_count() == 3).await;
    assert_eq!(run.fake.flow(2).inbound.user.as_deref(), Some("bob"));
}

#[tokio::test]
async fn trusted_keep_alive_upgrade_allows_omitted_auth_and_rejects_bad_auth() {
    let fake = Fake::new(|meta, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = rd.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            if meta.dst == Address::new("a.test", 80) {
                let _ = wr.write_all(&ok("one")).await;
                let _ = rd.read(&mut chunk).await;
            } else {
                let _ = wr
                    .write_all(
                        b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
                    )
                    .await;
                let _ = tokio::io::copy(&mut rd, &mut wr).await;
            }
        });
    });
    let run = start(with_two_users(http_only()), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;

    stream
        .write_all(request("http://a.test/1", "a.test", &format!("{KEEP}{ALICE_AUTH}")).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"one");
    assert_eq!(run.fake.flow(0).inbound.user.as_deref(), Some("alice"));

    // Explicit wrong credentials on Upgrade must be rejected with 403.
    stream
        .write_all(
            format!(
                "GET http://ws.test/chat HTTP/1.1\r\nHost: ws.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{KEEP}{BOB_BAD}\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 1);

    // Omitting Proxy-Authorization on Upgrade over a trusted connection succeeds as alice.
    stream
        .write_all(
            format!(
                "GET http://ws.test/chat HTTP/1.1\r\nHost: ws.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{KEEP}\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let head = String::from_utf8(read_until(&mut stream, b"\r\n\r\n").await).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
        "{head}"
    );
    assert_eq!(run.fake.flow_count(), 2);
    assert_eq!(run.fake.flow(1).inbound.user.as_deref(), Some("alice"));
}

#[tokio::test]
async fn rejected_request_with_body_closes_keep_alive_connection() {
    let (fake, _) = origin(|_, _| ok("ok"));
    let run = start(with_two_users(http_only()), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // 1. 403 with body on a trusted connection closes.
    let mut stream = connect(addr).await;
    stream
        .write_all(request("http://a.test/1", "a.test", &format!("{KEEP}{ALICE_AUTH}")).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"ok");

    stream
        .write_all(
            format!(
                "POST http://a.test/2 HTTP/1.1\r\nHost: a.test\r\n{KEEP}{BOB_BAD}Content-Length: 5\r\n\r\nhello"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let rest = String::from_utf8(read_to_close(&mut stream).await).unwrap();
    assert!(rest.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{rest}");
    assert!(rest.contains("Connection: close\r\n"), "{rest}");
    assert_eq!(run.fake.flow_count(), 1);

    // 2. 407 with body on an untrusted connection also closes.
    let mut s407 = connect(addr).await;
    s407.write_all(
        format!(
            "POST http://a.test/3 HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 5\r\n\r\nhello\
             GET http://a.test/smuggled HTTP/1.1\r\nHost: a.test\r\n{KEEP}{ALICE_AUTH}\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let rest = String::from_utf8(
        tokio::time::timeout(std::time::Duration::from_secs(1), read_to_close(&mut s407))
            .await
            .expect("407 with unread body must close immediately, not wait for 4s idle"),
    )
    .unwrap();
    assert!(
        rest.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
        "{rest}"
    );
    assert!(rest.contains("Connection: close\r\n"), "{rest}");
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn an_unservable_forward_request_that_asks_to_close_is_closed() {
    let (fake, _) = origin(|_, _| ok("ok"));
    let run = start(http_only(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    for (target, status) in [("ftp://a.test/", " 502 "), ("/relative", " 400 ")] {
        for (version, extra) in [("1.1", "Connection: close\r\n"), ("1.0", "")] {
            let mut stream = connect(addr).await;
            let requests = format!(
                "GET {target} HTTP/{version}\r\nHost: a.test\r\n{KEEP}{extra}\r\n\
                 GET http://a.test/ HTTP/1.1\r\nHost: a.test\r\n{KEEP}\r\n"
            );
            stream.write_all(requests.as_bytes()).await.unwrap();
            let mut replies = Vec::new();
            let _ = stream.read_to_end(&mut replies).await;
            let replies = String::from_utf8_lossy(&replies);
            assert!(replies.contains(status), "{replies}");
            assert!(replies.contains("Connection: close\r\n"), "{replies}");
            assert_eq!(replies.matches("HTTP/1.").count(), 1, "{replies}");
            assert_eq!(run.fake.flow_count(), 0);
        }
    }
}

#[tokio::test]
async fn rejected_zero_length_request_allows_keep_alive_retry_while_http10_and_chunked_close() {
    let (fake, _) = origin(|_, _| ok("ok"));
    let run = start(with_two_users(http_only()), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // HTTP/1.1 POST with explicit Content-Length: 0 has no body, so 407 (missing) and 403 (wrong)
    // both keep the connection open for retry.
    let mut stream = connect(addr).await;
    stream
        .write_all(
            format!("POST http://a.test/zero HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 0\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(
        head.starts_with("HTTP/1.1 407 Proxy Authentication Required\r\n"),
        "{head}"
    );
    assert!(head.contains("Proxy-Authenticate: Basic\r\n"), "{head}");
    assert!(head.contains("Connection: keep-alive\r\n"), "{head}");

    stream
        .write_all(
            format!(
                "POST http://a.test/zero HTTP/1.1\r\nHost: a.test\r\n{KEEP}{BOB_BAD}Content-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
    assert!(head.contains("Connection: keep-alive\r\n"), "{head}");
    assert_eq!(run.fake.flow_count(), 0);

    stream
        .write_all(
            format!(
                "POST http://a.test/zero HTTP/1.1\r\nHost: a.test\r\n{KEEP}{ALICE_AUTH}Content-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");
    assert_eq!(run.fake.flow_count(), 1);

    // Chunked, malformed framing, HTTP/1.0, standard Connection: close, and legacy Proxy-Connection: close
    // (even after an earlier Proxy-Connection: keep-alive with Content-Length: 0) close after 403.
    for req in [
        format!(
            "POST http://a.test/zero-close HTTP/1.1\r\nHost: a.test\r\n{KEEP}Connection: close\r\n{BOB_BAD}Content-Length: 0\r\n\r\n"
        ),
        format!(
            "POST http://a.test/zero-proxy-close HTTP/1.1\r\nHost: a.test\r\n{KEEP}Proxy-Connection: close\r\n{BOB_BAD}Content-Length: 0\r\n\r\n"
        ),
        format!(
            "POST http://a.test/ch HTTP/1.1\r\nHost: a.test\r\n{KEEP}{BOB_BAD}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ),
        format!(
            "POST http://a.test/bad HTTP/1.1\r\nHost: a.test\r\n{KEEP}{BOB_BAD}Content-Length: 1\r\nContent-Length: 2\r\n\r\n"
        ),
        format!("GET http://a.test/10 HTTP/1.0\r\nHost: a.test\r\n{KEEP}{BOB_BAD}\r\n"),
    ] {
        let mut s = connect(addr).await;
        let pipelined = format!(
            "{req}GET http://a.test/after HTTP/1.1\r\nHost: a.test\r\n{KEEP}{ALICE_AUTH}\r\n"
        );
        s.write_all(pipelined.as_bytes()).await.unwrap();
        let rest = String::from_utf8(
            tokio::time::timeout(std::time::Duration::from_secs(1), read_to_close(&mut s))
                .await
                .expect("rejected close response must reach EOF immediately, well before 4s idle"),
        )
        .unwrap();
        assert!(rest.contains("403 Forbidden\r\n"), "{rest}");
        assert!(rest.contains("Connection: close\r\n"), "{rest}");
    }
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn empty_reason_phrase_403_fills_forbidden_on_forward_and_upgrade() {
    let (fake, _) = origin(|_, _| b"HTTP/1.1 403 \r\nContent-Length: 4\r\n\r\ndeny".to_vec());
    let run = start(http_only(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    let mut s = connect(addr).await;
    s.write_all(b"GET http://a.test/denied HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let forward = String::from_utf8(read_to_close(&mut s).await).unwrap();
    assert!(
        forward.starts_with("HTTP/1.1 403 Forbidden\r\n"),
        "{forward}"
    );
    assert!(forward.ends_with("\r\n\r\ndeny"), "{forward}");

    let mut s = connect(addr).await;
    s.write_all(
        b"GET http://a.test/ws HTTP/1.1\r\nHost: a.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    )
    .await
    .unwrap();
    let upgrade = String::from_utf8(read_to_close(&mut s).await).unwrap();
    assert!(
        upgrade.starts_with("HTTP/1.1 403 Forbidden\r\n"),
        "{upgrade}"
    );
    assert!(upgrade.ends_with("\r\n\r\ndeny"), "{upgrade}");
}

#[tokio::test]
async fn authenticated_request_with_conflicting_close_headers_keeps_dev_keep_alive() {
    let (fake, _) = origin(|req, _| {
        let path = req
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        ok(path.trim_start_matches('/'))
    });
    let run = start(with_two_users(http_only()), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    for (first, second, extra_close) in [
        ("first", "second", "Connection: close\r\n"),
        ("third", "fourth", "Proxy-Connection: close\r\n"),
    ] {
        let mut s = connect(addr).await;
        s.write_all(
            format!(
                "GET http://a.test/{first} HTTP/1.1\r\nHost: a.test\r\n{KEEP}{extra_close}{ALICE_AUTH}\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let (head, body) = read_response(&mut s).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Connection: keep-alive\r\n"), "{head}");
        assert!(!head.contains("Connection: close\r\n"), "{head}");
        assert_eq!(body, first.as_bytes());

        s.write_all(
            format!(
                "GET http://a.test/{second} HTTP/1.1\r\nHost: a.test\r\n{KEEP}{ALICE_AUTH}\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let (head, body) = read_response(&mut s).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(body, second.as_bytes());
    }
}

#[tokio::test]
async fn connection_listing_content_length_still_emits_canonical_framing() {
    let (fake, seen) = origin(|_, body| {
        format!(
            "HTTP/1.1 200 OK\r\nConnection: Content-Length\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body)
        )
        .into_bytes()
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(
            format!(
                "POST http://a.test/up HTTP/1.1\r\nHost: a.test\r\n{KEEP}Connection: Content-Length\r\nContent-Length: 5\r\n\r\nhello"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.contains("Content-Length: 5\r\n"), "{head}");
    assert_eq!(body, b"hello");

    let upstream = lock(&seen)[0].clone();
    assert!(upstream.contains("Content-Length: 5\r\n"), "{upstream}");
}

#[tokio::test]
async fn chunked_with_content_length_strips_content_length_and_compound_te_is_rejected() {
    let (fake, seen) = origin(|_, body| ok(&String::from_utf8_lossy(body)));
    let run = start(http_only(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // Valid CL + single TE: chunked -> strips CL, forwards only TE: chunked (matching Go).
    let mut stream = connect(addr).await;
    stream
        .write_all(
            format!(
                "POST http://a.test/c HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 99\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"3\r\nabc\r\n0\r\n\r\n");
    let upstream = lock(&seen)[0].clone();
    assert!(
        upstream.contains("Transfer-Encoding: chunked\r\n"),
        "{upstream}"
    );
    assert!(
        !upstream.to_ascii_lowercase().contains("content-length:"),
        "{upstream}"
    );

    // Compound Transfer-Encoding must be rejected without forwarding.
    let mut bad = connect(addr).await;
    bad.write_all(
        b"POST http://a.test/bad HTTP/1.1\r\nHost: a.test\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(read_to_close(&mut bad).await.is_empty());
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn non_idempotent_bodyless_request_is_not_replayed_while_idempotent_key_retries() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let posts = Arc::new(AtomicUsize::new(0));
    let idems = Arc::new(AtomicUsize::new(0));
    let stripped = Arc::new(AtomicUsize::new(0));
    let after_1xx = Arc::new(AtomicUsize::new(0));
    let posts_c = posts.clone();
    let idems_c = idems.clone();
    let stripped_c = stripped.clone();
    let after_1xx_c = after_1xx.clone();

    let fake = Fake::new(move |_, stream| {
        let posts = posts_c.clone();
        let idems = idems_c.clone();
        let stripped = stripped_c.clone();
        let after_1xx = after_1xx_c.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                buf.clear();
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match rd.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                if head.starts_with("GET /warm ") {
                    let _ = wr.write_all(&ok("warm")).await;
                } else if head.starts_with("POST /charge ") {
                    posts.fetch_add(1, Ordering::SeqCst);
                    return; // received request, then dropped without responding
                } else if head.starts_with("POST /stripped-idem ") {
                    stripped.fetch_add(1, Ordering::SeqCst);
                    return; // Idempotency-Key was stripped by Connection, must NOT replay
                } else if head.starts_with("GET /after-1xx ") {
                    after_1xx.fetch_add(1, Ordering::SeqCst);
                    let _ = wr.write_all(b"HTTP/1.1 103 Early Hints\r\n\r\n").await;
                    return; // sent 1xx then closed, must NOT replay
                } else if head.starts_with("POST /idem ") {
                    let n = idems.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        return; // drop on reused conn; must retry on fresh conn
                    }
                    let _ = wr.write_all(&ok("retried")).await;
                }
            }
        });
    });

    let run = start(http_only(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;
    let mut stream = connect(addr).await;

    stream
        .write_all(request("http://a.test/warm", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"warm");

    // Non-idempotent bodyless POST on reused connection must NOT replay after origin read & dropped.
    stream
        .write_all(
            format!("POST http://a.test/charge HTTP/1.1\r\nHost: a.test\r\n{KEEP}\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    assert_eq!(run.fake.flow_count(), 1);

    // Warm again, then send POST whose Idempotency-Key is listed in Connection (stripped before send):
    // must NOT replay because origin received no Idempotency-Key.
    stream
        .write_all(request("http://a.test/warm", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"warm");
    stream
        .write_all(
            format!(
                "POST http://a.test/stripped-idem HTTP/1.1\r\nHost: a.test\r\n{KEEP}Connection: Idempotency-Key\r\nIdempotency-Key: k2\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
    assert_eq!(stripped.load(Ordering::SeqCst), 1);

    // Warm again, then send GET where origin sends 103 then EOF: must NOT replay after partial response.
    stream
        .write_all(request("http://a.test/warm", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"warm");
    stream
        .write_all(request("http://a.test/after-1xx", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
    assert_eq!(after_1xx.load(Ordering::SeqCst), 1);

    // Warm again, then send POST with real Idempotency-Key -> retries once on fresh flow.
    stream
        .write_all(request("http://a.test/warm", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"warm");

    stream
        .write_all(
            format!(
                "POST http://a.test/idem HTTP/1.1\r\nHost: a.test\r\n{KEEP}Idempotency-Key: k1\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert_eq!(body, b"retried");
    assert_eq!(idems.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn response_side_d1_strips_cl_on_chunked_and_rejects_mismatched_spelling_and_bad_101() {
    let fake = Fake::new(|_, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match rd.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let head = String::from_utf8_lossy(&buf);
            if head.starts_with("GET /chunked-cl ") {
                let _ = wr
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                    )
                    .await;
            } else if head.starts_with("GET /dup-cl ") {
                let _ = wr
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 05\r\nContent-Length: 5\r\n\r\nhello",
                    )
                    .await;
            } else if head.starts_with("GET /bad-upgrade ") {
                let _ = wr
                    .write_all(
                        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nTransfer-Encoding: gzip\r\n\r\n",
                    )
                    .await;
            }
        });
    });
    let run = start(http_only(), fake).await;
    let addr = run.addr(ListenerKind::Http).await;

    // 1. Response with TE: chunked + CL: 5 + Connection: close must strip CL and keep Connection: close.
    let mut s1 = connect(addr).await;
    s1.write_all(request("http://a.test/chunked-cl", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let wire = String::from_utf8(read_to_close(&mut s1).await).unwrap();
    assert!(wire.contains("Transfer-Encoding: chunked\r\n"), "{wire}");
    assert!(
        !wire.to_ascii_lowercase().contains("content-length:"),
        "{wire}"
    );
    assert!(wire.contains("Connection: close\r\n"), "{wire}");
    assert!(wire.ends_with("3\r\nabc\r\n0\r\n\r\n"), "{wire}");

    // 2. Duplicate CL with different raw spelling ("05" vs "5") must be rejected with 502.
    let mut s2 = connect(addr).await;
    s2.write_all(request("http://a.test/dup-cl", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_response(&mut s2).await;
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");

    // 3. Upgrade 101 with invalid Transfer-Encoding must be rejected without forwarding 101.
    let mut s3 = connect(addr).await;
    s3.write_all(
        b"GET http://a.test/bad-upgrade HTTP/1.1\r\nHost: a.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    )
    .await
    .unwrap();
    let wire = read_to_close(&mut s3).await;
    assert!(
        wire.is_empty(),
        "invalid 101 must close without forwarding: {wire:?}"
    );
}

#[tokio::test]
async fn early_final_response_during_pending_upload_writes_connection_close_and_closes() {
    let fake = Fake::new(|_, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match rd.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let _ = wr
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nearly")
                .await;
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(
            format!(
                "POST http://a.test/up HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 100\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let wire = String::from_utf8(read_to_close(&mut stream).await).unwrap();
    assert!(wire.starts_with("HTTP/1.1 200 OK\r\n"), "{wire}");
    assert!(wire.contains("Connection: close\r\n"), "{wire}");
    assert!(!wire.contains("Connection: keep-alive\r\n"), "{wire}");
    assert!(wire.ends_with("\r\n\r\nearly"), "{wire}");
}

#[tokio::test]
async fn a_malformed_upload_is_a_502_while_the_origin_stays_silent() {
    let fake = Fake::new(|_, mut stream| {
        tokio::spawn(async move {
            let mut sink = Vec::new();
            let _ = stream.read_to_end(&mut sink).await;
        });
    });
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    stream
        .write_all(
            format!(
                "POST http://a.test/up HTTP/1.1\r\nHost: a.test\r\n{KEEP}Transfer-Encoding: chunked\r\n\r\nnot-a-size\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let wire = String::from_utf8(read_to_close(&mut stream).await).unwrap();
    assert!(wire.starts_with("HTTP/1.1 502 "), "{wire}");
}

#[tokio::test]
async fn zero_content_length_request_reuses_keep_alive_and_upstream_without_upload_race() {
    let (fake, _) = origin(|_, _| ok("done"));
    let run = start(http_only(), fake).await;
    let mut stream = connect(run.addr(ListenerKind::Http).await).await;
    for path in ["/z1", "/z2"] {
        stream
            .write_all(
                format!(
                    "POST http://a.test{path} HTTP/1.1\r\nHost: a.test\r\n{KEEP}Content-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let (head, body) = read_response(&mut stream).await;
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(head.contains("Connection: keep-alive\r\n"), "{head}");
        assert_eq!(body, b"done");
    }
    assert_eq!(run.fake.flow_count(), 1);
}

#[tokio::test]
async fn absolute_https_forward_and_wss_upgrade_dial_port_443_through_tls_dialer() {
    use std::sync::{Arc, Mutex};

    struct RecordingTls(Arc<Mutex<Vec<String>>>);

    impl concord_inbound::TlsDialer for RecordingTls {
        fn connect(
            &self,
            mut stream: concord_common::BoxStream,
            server_name: String,
        ) -> concord_inbound::TlsFuture {
            let names = self.0.clone();
            Box::pin(async move {
                lock(&names).push(server_name);
                stream.write_all(b"TLS:").await?;
                Ok(stream)
            })
        }
    }

    let names = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_c = seen.clone();
    let fake = Fake::new(move |_, stream| {
        let seen = seen_c.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                buf.clear();
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match rd.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                lock(&seen).push(text.clone());
                if text.contains("Upgrade: websocket") {
                    let _ = wr
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
                        )
                        .await;
                    let _ = tokio::io::copy(&mut rd, &mut wr).await;
                    return;
                }
                let _ = wr.write_all(&ok("secure")).await;
            }
        });
    });

    let listeners = concord_inbound::Listeners::new();
    assert!(
        listeners
            .reconcile_with(
                &http_only(),
                Vec::new(),
                fake.clone(),
                Some(Arc::new(RecordingTls(names.clone()))),
                concord_common::Tasks::current(Default::default(), Default::default()),
            )
            .await
            .is_empty()
    );
    let addr = listeners.bound().await[0].addr;

    // 1. Plain http://a.test:443/ and https://a.test/ must NOT share an upstream pool entry.
    let mut stream = connect(addr).await;
    stream
        .write_all(request("http://a.test:443/plain", "a.test:443", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"secure");
    stream
        .write_all(request("https://a.test/sec", "a.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut stream).await.1, b"secure");

    assert_eq!(fake.flow_count(), 2);
    assert_eq!(fake.flow(0).dst, Address::new("a.test", 443));
    assert_eq!(fake.flow(1).dst, Address::new("a.test", 443));
    assert_eq!(lock(&names).as_slice(), ["a.test"]);
    let captured = lock(&seen).clone();
    assert!(
        captured[0].starts_with("GET /plain HTTP/1.1\r\n"),
        "{}",
        captured[0]
    );
    assert!(
        captured[1].starts_with("TLS:GET /sec HTTP/1.1\r\n"),
        "{}",
        captured[1]
    );

    // 2. Upgrade wss://ws.test/chat omitting port must dial 443 via TlsDialer.
    let mut ws = connect(addr).await;
    ws.write_all(
        b"GET wss://ws.test/chat HTTP/1.1\r\nHost: ws.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    )
    .await
    .unwrap();
    let head = String::from_utf8(read_until(&mut ws, b"\r\n\r\n").await).unwrap();
    assert!(
        head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
        "{head}"
    );
    assert_eq!(fake.flow_count(), 3);
    assert_eq!(fake.flow(2).dst, Address::new("ws.test", 443));
    assert_eq!(lock(&names).as_slice(), ["a.test", "ws.test"]);

    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn explicit_port_80_and_method_framing_match_mihomo_and_go() {
    use std::sync::{Arc, Mutex};
    struct NoopTls;
    impl concord_inbound::TlsDialer for NoopTls {
        fn connect(
            &self,
            stream: concord_common::BoxStream,
            _server_name: String,
        ) -> concord_inbound::TlsFuture {
            Box::pin(async move { Ok(stream) })
        }
    }

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = seen.clone();
    let fake = Fake::new(move |_meta, stream| {
        let seen = seen_bg.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = Vec::new();
            let mut chunk = [0u8; 512];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = rd.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            lock(&seen).push(text.clone());
            let resp = if text.starts_with("GET /304-chunk ")
                || text.starts_with("POST /304-chunk ")
            {
                b"HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    .as_slice()
            } else if text.starts_with("GET /304 ") || text.starts_with("POST /304 ") {
                b"HTTP/1.1 304 Not Modified\r\nContent-Length: 50\r\nConnection: close\r\n\r\n"
                    .as_slice()
            } else if text.starts_with("HEAD /meta ") {
                b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n".as_slice()
            } else if text.starts_with("GET /trailers ") {
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: Trailer\r\nTrailer: x-b, x-a, X-A\r\n\r\n0002;ext=1\r\nhi\r\n0\r\nx-secret: drop\r\nx-b: 2\r\nx-a: 1\r\n\r\n"
                    .as_slice()
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".as_slice()
            };
            let _ = wr.write_all(resp).await;
            let _ = wr.shutdown().await;
        });
    });

    let listeners = concord_inbound::Listeners::new();
    assert!(
        listeners
            .reconcile_with(
                &http_only(),
                Vec::new(),
                fake.clone(),
                Some(Arc::new(NoopTls)),
                concord_common::Tasks::current(Default::default(), Default::default()),
            )
            .await
            .is_empty()
    );
    let addr = listeners.bound().await[0].addr;

    // 1. https://a.test:80/ strips literal :80 for both Host and dial (443); :080 preserves raw
    //    `:080` on Host while dialing 80; non-empty Host header overrides URL authority.
    let mut s1 = connect(addr).await;
    s1.write_all(b"GET https://a.test:80/lit HTTP/1.1\r\nHost: a.test:80\r\n\r\n")
        .await
        .unwrap();
    let _ = read_response(&mut s1).await;
    let mut s2 = connect(addr).await;
    s2.write_all(b"GET https://a.test:080/nonlit HTTP/1.1\r\nHost: a.test:080\r\n\r\n")
        .await
        .unwrap();
    let _ = read_response(&mut s2).await;
    let mut s_override = connect(addr).await;
    s_override
        .write_all(b"GET http://url.test/override HTTP/1.1\r\nHost: host.test:8080\r\n\r\n")
        .await
        .unwrap();
    let _ = read_response(&mut s_override).await;

    assert_eq!(fake.flow(0).dst, Address::new("a.test", 443));
    assert_eq!(fake.flow(1).dst, Address::new("a.test", 80));
    assert_eq!(fake.flow(2).dst, Address::new("host.test", 8080));

    // 2. Empty DELETE with CL:0 must NOT send Content-Length to origin.
    let mut s3 = connect(addr).await;
    s3.write_all(b"DELETE http://a.test/del HTTP/1.1\r\nHost: a.test\r\nContent-Length: 0\r\n\r\n")
        .await
        .unwrap();
    let _ = read_response(&mut s3).await;

    // 3. GET 304 suppresses upstream CL/TE; POST 304 emits CL: 0 and never chunked; HEAD 200 keeps CL: 50.
    let mut s4 = connect(addr).await;
    s4.write_all(
        b"GET http://a.test/304 HTTP/1.1\r\nHost: a.test\r\nProxy-Connection: keep-alive\r\n\r\n",
    )
    .await
    .unwrap();
    let get_304_head = String::from_utf8(read_until(&mut s4, b"\r\n\r\n").await).unwrap();
    assert!(
        !get_304_head
            .to_ascii_lowercase()
            .contains("content-length:"),
        "GET 304 must not echo upstream positive CL: {get_304_head}"
    );
    assert!(
        get_304_head
            .to_ascii_lowercase()
            .contains("connection: close"),
        "GET 304 with upstream Connection: close must close: {get_304_head}"
    );

    let mut s4c = connect(addr).await;
    s4c.write_all(b"GET http://a.test/304-chunk HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .await
        .unwrap();
    let mut get_304_chunk = Vec::new();
    s4c.read_to_end(&mut get_304_chunk).await.unwrap();
    let get_304_chunk = String::from_utf8(get_304_chunk).unwrap();
    assert!(
        !get_304_chunk
            .to_ascii_lowercase()
            .contains("transfer-encoding:"),
        "GET 304 must never emit chunked TE: {get_304_chunk}"
    );
    assert!(
        get_304_chunk.ends_with("\r\n\r\n"),
        "GET 304 must carry no body bytes: {get_304_chunk}"
    );

    let mut s5 = connect(addr).await;
    s5.write_all(b"POST http://a.test/304 HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .await
        .unwrap();
    let post_304_head = String::from_utf8(read_until(&mut s5, b"\r\n\r\n").await).unwrap();
    assert!(
        post_304_head.contains("Content-Length: 0\r\n"),
        "POST 304 must emit Content-Length: 0 per Go: {post_304_head}"
    );

    let mut s5c = connect(addr).await;
    s5c.write_all(b"POST http://a.test/304-chunk HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .await
        .unwrap();
    let mut post_304_chunk = Vec::new();
    s5c.read_to_end(&mut post_304_chunk).await.unwrap();
    let post_304_chunk = String::from_utf8(post_304_chunk).unwrap();
    assert!(
        !post_304_chunk
            .to_ascii_lowercase()
            .contains("transfer-encoding:")
            && post_304_chunk.contains("Content-Length: 0\r\n")
            && post_304_chunk.ends_with("\r\n\r\n"),
        "POST 304 must emit CL: 0 and never chunked TE/body: {post_304_chunk}"
    );

    let mut s6 = connect(addr).await;
    s6.write_all(b"HEAD http://a.test/meta HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .await
        .unwrap();
    let head_200 = String::from_utf8(read_until(&mut s6, b"\r\n\r\n").await).unwrap();
    assert!(
        head_200.contains("Content-Length: 50\r\n"),
        "HEAD 200 must preserve representation CL: {head_200}"
    );

    // 4. Chunked trailers: canonical Trailer head survives Connection: Trailer; only declared
    //    trailers are forwarded in canonical sorted order; undeclared trailers are dropped.
    let mut s7 = connect(addr).await;
    s7.write_all(b"GET http://a.test/trailers HTTP/1.1\r\nHost: a.test\r\n\r\n")
        .await
        .unwrap();
    let mut trailer_resp = Vec::new();
    s7.read_to_end(&mut trailer_resp).await.unwrap();
    let trailer_resp = String::from_utf8(trailer_resp).unwrap();
    assert!(
        trailer_resp.contains("Trailer: X-A,X-B\r\n"),
        "canonical Trailer head must be re-emitted: {trailer_resp}"
    );
    assert!(
        trailer_resp.ends_with("\r\n2\r\nhi\r\n0\r\nX-A: 1\r\nX-B: 2\r\n\r\n"),
        "only declared canonical trailers must be forwarded: {trailer_resp}"
    );
    assert!(
        !trailer_resp.to_ascii_lowercase().contains("x-secret"),
        "undeclared trailer must be dropped: {trailer_resp}"
    );

    let captured = lock(&seen).clone();
    assert!(captured[0].contains("Host: a.test\r\n"), "{}", captured[0]);
    assert!(
        captured[1].contains("Host: a.test:080\r\n"),
        "{}",
        captured[1]
    );
    assert!(
        captured[2].contains("Host: host.test:8080\r\n"),
        "{}",
        captured[2]
    );
    assert!(
        !captured[3].to_ascii_lowercase().contains("content-length:"),
        "empty DELETE must not send CL: {}",
        captured[3]
    );

    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn idle_upstream_is_evicted_at_90s_during_long_upgrade_relay() {
    use std::sync::Arc;
    use std::time::Duration;
    let b_closed = Arc::new(tokio::sync::Notify::new());
    let b_closed_bg = b_closed.clone();
    let fake = Fake::new(move |meta, stream| {
        let b_closed = b_closed_bg.clone();
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = [0u8; 512];
            let n = rd.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            if meta.dst == Address::new("b.test", 80) {
                let _ = wr.write_all(&ok("from-b")).await;
                let _ = wr.flush().await;
                let mut eof = [0u8; 8];
                let _ = rd.read(&mut eof).await;
                b_closed.notify_one();
                return;
            }
            let _ = wr
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
                )
                .await;
            let _ = wr.flush().await;
            let _ = tokio::io::copy(&mut rd, &mut wr).await;
        });
    });

    let listeners = concord_inbound::Listeners::new();
    assert!(
        open(&listeners, &http_only(), fake.clone())
            .await
            .is_empty()
    );
    let addr = listeners.bound().await[0].addr;

    // 1. Leave upstream B idle in the client session's pool.
    let mut client = connect(addr).await;
    client
        .write_all(request("http://b.test/warm", "b.test", KEEP).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_response(&mut client).await.1, b"from-b");

    // 2. Transition the same client connection into an Upgrade relay to A.
    client
        .write_all(
            b"GET http://a.test/ws HTTP/1.1\r\nHost: a.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        )
        .await
        .unwrap();
    let head = String::from_utf8(read_until(&mut client, b"\r\n\r\n").await).unwrap();
    assert!(head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));

    // 3. While Upgrade copy_bidirectional is active, advance past 90 s: B must be evicted!
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(91)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(2), b_closed.notified())
        .await
        .expect("idle upstream B must be evicted at 90s even during Upgrade relay");

    // 4. The Upgrade relay on A remains open and functional.
    client.write_all(b"still-alive").await.unwrap();
    assert_eq!(read_exact(&mut client, 11).await, b"still-alive");

    drop(client);
    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn duplicate_host_bad_connect_framing_and_early_413_on_closed_upstream_upload() {
    let fake = Fake::new(|_meta, stream| {
        tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut buf = [0u8; 512];
            let _ = rd.read(&mut buf).await;
            // Send final 413 and immediately drop read half so upload writes fail with BrokenPipe.
            drop(rd);
            let _ = wr
                .write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 4\r\n\r\nfull")
                .await;
            let _ = wr.flush().await;
            let _ = wr.shutdown().await;
        });
    });

    let listeners = concord_inbound::Listeners::new();
    assert!(
        open(&listeners, &http_only(), fake.clone())
            .await
            .is_empty()
    );
    let addr = listeners.bound().await[0].addr;

    // 1. Duplicate Host headers must be rejected with 400 without dialing upstream.
    let mut s1 = connect(addr).await;
    s1.write_all(b"GET http://a.test/ HTTP/1.1\r\nHost: a.test\r\nHost: b.test\r\n\r\n")
        .await
        .unwrap();
    let (head, _) = read_response(&mut s1).await;
    assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{head}");
    assert_eq!(fake.flow_count(), 0);

    // 2. CONNECT with conflicting Content-Length must be rejected before 200 / handoff.
    let mut s2 = connect(addr).await;
    s2.write_all(
        b"CONNECT a.test:443 HTTP/1.1\r\nHost: a.test:443\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(read_to_close(&mut s2).await.is_empty());
    assert_eq!(fake.flow_count(), 0);

    // 3. Early 413 must still reach client even if upstream drops its read half during upload.
    let mut s3 = connect(addr).await;
    let payload = vec![b'x'; 256 * 1024];
    s3.write_all(
        format!(
            "POST http://a.test/upload HTTP/1.1\r\nHost: a.test\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let (mut crd, mut cwr) = tokio::io::split(s3);
    let writer = tokio::spawn(async move {
        let _ = cwr.write_all(&payload).await;
    });
    let mut resp = Vec::new();
    let mut chunk = [0u8; 256];
    while !resp.ends_with(b"\r\n\r\nfull") {
        let n = crd.read(&mut chunk).await.unwrap();
        assert!(
            n > 0,
            "eof before full 413 response: {:?}",
            String::from_utf8_lossy(&resp)
        );
        resp.extend_from_slice(&chunk[..n]);
    }
    let _ = writer.await;
    let text = String::from_utf8(resp).unwrap();
    assert!(
        text.starts_with("HTTP/1.1 413 Payload Too Large\r\n")
            && text.contains("Connection: close\r\n")
            && text.ends_with("\r\n\r\nfull"),
        "expected early 413 with Connection: close: {text}"
    );

    stop_listeners(&listeners).await;
}
