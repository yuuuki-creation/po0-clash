//! sing-box's clients against Concord's REALITY and ECH servers, the TLS layers whose other
//! implementation is sing-box's own (uTLS with its REALITY client, Go's ECH client). Run with
//! `CONCORD_SINGBOX=<path to the sing-box binary> cargo test -p concord-engine
//! --test singbox_interop -- --ignored`. It is its own test binary so that the failures its
//! negative cases provoke never reach the log `server_interop` reads for listeners that did not
//! start.

#![allow(
    clippy::disallowed_methods,
    reason = "the harness talks to loopback listeners and sockets directly"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use concord_common::{CoreEvent, CoreOptions, EventSink};
use concord_engine::{Engine, EngineConfig, SetupRequest};
use concord_platform::NativePlatform;
use concord_test_support::{port_to_bind_later, tcp_echo, udp_echo};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(10);
const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
/// RFC 7748 §6.1, Alice's: the REALITY listener's key and the public key its clients take.
const REALITY_PRIVATE: &str = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo";
const REALITY_PUBLIC: &str = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo";
const ECHO_BYTES: usize = 256 * 1024;

struct Quiet;

impl EventSink for Quiet {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _: CoreEvent) {}
}

/// A Concord listener, given without its name and port.
struct Server {
    name: &'static str,
    yaml: String,
    user: Option<&'static str>,
}

/// A sing-box outbound to one of the servers, given without its tag, server and port.
struct Client {
    name: &'static str,
    server: &'static str,
    outbound: Value,
    udp: bool,
    /// The client must not get through: the server does not list its REALITY short ID, or its
    /// ECH config is not the server's.
    refused: bool,
}

fn servers(dest: SocketAddr) -> Vec<Server> {
    let reality = format!(
        "reality-config: {{dest: '{dest}', private-key: {REALITY_PRIVATE}, short-id: ['', 0123abcd], \
         server-names: [inner.test], max-time-difference: 60000000, proxy: DIRECT}}"
    );
    let ech = "certificate: server.crt, private-key: server.key, ech-key: ech.pem";
    let server = |name, yaml: String, user| Server { name, yaml, user };
    vec![
        server(
            "vless-reality",
            format!("type: vless, users: [{{username: rita, uuid: {UUID}}}], {reality}"),
            Some("rita"),
        ),
        server(
            "vless-vision-reality",
            format!(
                "type: vless, users: [{{username: rita, uuid: {UUID}, flow: xtls-rprx-vision}}], {reality}"
            ),
            Some("rita"),
        ),
        server(
            "trojan-reality",
            format!("type: trojan, users: [{{username: tom, password: pw}}], {reality}"),
            Some("tom"),
        ),
        server(
            "vless-ech",
            format!("type: vless, {ech}, users: [{{username: erin, uuid: {UUID}}}]"),
            Some("erin"),
        ),
        server(
            "trojan-ech",
            format!("type: trojan, {ech}, users: [{{username: frank, password: pw}}]"),
            Some("frank"),
        ),
        server(
            "anytls-ech",
            format!("type: anytls, {ech}, users: {{alice: pw}}"),
            Some("alice"),
        ),
    ]
}

/// The ECH config list in the PEM block sing-box reads (`common/tls/ech.go:27-48`).
fn ech_pem(config: &str) -> Value {
    json!([
        "-----BEGIN ECH CONFIGS-----",
        config,
        "-----END ECH CONFIGS-----"
    ])
}

fn clients() -> Vec<Client> {
    let reality = |short_id: &str| {
        json!({
            "enabled": true,
            "server_name": "inner.test",
            "utls": {"enabled": true, "fingerprint": "chrome"},
            "reality": {"enabled": true, "public_key": REALITY_PUBLIC, "short_id": short_id},
        })
    };
    let ech = |config: &str| {
        json!({
            "enabled": true,
            "server_name": "localhost",
            "insecure": true,
            "ech": {"enabled": true, "config": ech_pem(config)},
        })
    };
    let first = concord_test_support::ech::FIRST.0;
    let other = concord_test_support::ech::SECOND.0;
    let vless = |tls: Value, flow: &str| json!({"type": "vless", "uuid": UUID, "flow": flow, "packet_encoding": "xudp", "tls": tls});
    let trojan = |tls: Value| json!({"type": "trojan", "password": "pw", "tls": tls});
    let client = |name, server, outbound, udp| Client {
        name,
        server,
        outbound,
        udp,
        refused: false,
    };
    vec![
        client(
            "vless-reality",
            "vless-reality",
            vless(reality("0123abcd"), ""),
            true,
        ),
        client(
            "vless-vision-reality",
            "vless-vision-reality",
            vless(reality("0123abcd"), "xtls-rprx-vision"),
            true,
        ),
        client(
            "trojan-reality",
            "trojan-reality",
            trojan(reality("0123abcd")),
            true,
        ),
        client("vless-ech", "vless-ech", vless(ech(first), ""), true),
        client("trojan-ech", "trojan-ech", trojan(ech(first)), true),
        client(
            "anytls-ech",
            "anytls-ech",
            json!({"type": "anytls", "password": "pw", "tls": ech(first)}),
            false,
        ),
        Client {
            refused: true,
            ..client(
                "vless-reality-unlisted-short-id",
                "vless-reality",
                vless(reality("ffffffff"), ""),
                false,
            )
        },
        Client {
            refused: true,
            ..client(
                "vless-ech-other-config",
                "vless-ech",
                vless(ech(other), ""),
                false,
            )
        },
    ]
}

fn write_certificates(home: &Path) {
    let made = rcgen::generate_simple_self_signed(vec![
        "localhost".to_owned(),
        "public.ech.test".to_owned(),
    ])
    .unwrap();
    std::fs::write(home.join("server.crt"), made.cert.pem()).unwrap();
    std::fs::write(home.join("server.key"), made.signing_key.serialize_pem()).unwrap();
    std::fs::write(home.join("ech.pem"), concord_test_support::ech::FIRST.1).unwrap();
}

/// A TLS 1.3 server for `inner.test` that echoes: the site REALITY borrows its handshake from.
async fn tls13_echo() -> SocketAddr {
    let made = rcgen::generate_simple_self_signed(vec!["inner.test".to_owned()]).unwrap();
    let key = rustls_pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![made.cert.der().clone()], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(stream) = acceptor.accept(stream).await else {
                    return;
                };
                let (mut read, mut write) = tokio::io::split(stream);
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    addr
}

async fn start_concord(
    home: &Path,
    servers: &[Server],
    ports: &BTreeMap<&str, u16>,
) -> Arc<Engine> {
    let mut config = format!("mixed-port: {}\nlisteners:\n", port_to_bind_later());
    for server in servers {
        let _ = writeln!(
            config,
            "  - {{name: {}, listen: 127.0.0.1, port: {}, {}}}",
            server.name, ports[server.name], server.yaml
        );
    }
    config.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(home.join("config.yaml"), config).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine.init_async(home.to_str().unwrap(), 0).await.unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    engine
}

struct SingBox {
    child: Child,
    log: std::path::PathBuf,
}

impl Drop for SingBox {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl SingBox {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

/// One mixed inbound per client, routed to that client's outbound.
fn start_singbox(
    binary: &str,
    dir: &Path,
    clients: &[Client],
    servers: &BTreeMap<&str, u16>,
    inbounds: &[u16],
) -> SingBox {
    let mut outbounds = Vec::new();
    let mut listeners = Vec::new();
    let mut rules = Vec::new();
    for (client, port) in clients.iter().zip(inbounds) {
        let mut outbound = client.outbound.clone();
        outbound["tag"] = json!(client.name);
        outbound["server"] = json!("127.0.0.1");
        outbound["server_port"] = json!(servers[client.server]);
        outbounds.push(outbound);
        let inbound = format!("in-{}", client.name);
        listeners.push(json!({
            "type": "mixed", "tag": inbound, "listen": "127.0.0.1", "listen_port": port,
        }));
        rules.push(json!({"inbound": [inbound], "outbound": client.name}));
    }
    outbounds.push(json!({"type": "direct", "tag": "direct"}));
    let config = json!({
        "log": {"level": "info"},
        "inbounds": listeners,
        "outbounds": outbounds,
        "route": {"rules": rules, "final": "direct"},
    });
    let path = dir.join("sing-box.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let log = dir.join("sing-box.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(binary)
        .arg("run")
        .arg("-c")
        .arg(&path)
        .arg("-D")
        .arg(dir)
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    SingBox { child, log }
}

async fn wait_listening(singbox: &mut SingBox, ports: &[u16]) {
    for port in ports {
        let mut listening = false;
        for _ in 0..300 {
            if let Ok(Some(status)) = singbox.child.try_wait() {
                panic!("sing-box exited early ({status}):\n{}", singbox.log());
            }
            if TcpStream::connect((Ipv4Addr::LOCALHOST, *port))
                .await
                .is_ok()
            {
                listening = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            listening,
            "sing-box never listened on {port}:\n{}",
            singbox.log()
        );
    }
}

async fn socks_connect(port: u16, target: SocketAddr) -> std::io::Result<TcpStream> {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 expected")
    };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await?;
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other(format!("SOCKS reply {}", reply[1])));
    }
    Ok(stream)
}

/// Keeps the connection open, so the engine still lists it when the caller looks.
async fn socks_tcp(port: u16, target: SocketAddr) -> std::io::Result<TcpStream> {
    let stream = socks_connect(port, target).await?;
    let data: Vec<u8> = (0..ECHO_BYTES)
        .map(|i| u8::try_from(i * 7 % 251).unwrap_or(0))
        .collect();
    let (mut read, mut write) = stream.into_split();
    let sent = data.clone();
    let writer = tokio::spawn(async move { write.write_all(&sent).await.map(|()| write) });
    let mut got = vec![0u8; data.len()];
    read.read_exact(&mut got).await?;
    let write = writer.await.map_err(std::io::Error::other)??;
    if got != data {
        return Err(std::io::Error::other("the echo differs"));
    }
    read.reunite(write).map_err(std::io::Error::other)
}

async fn socks_udp(port: u16, target: SocketAddr) -> std::io::Result<()> {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 expected")
    };
    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    control.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    control.read_exact(&mut method).await?;
    control.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await?;
    let relay = SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let mut packet = vec![0, 0, 0, 1];
    packet.extend_from_slice(&target.ip().octets());
    packet.extend_from_slice(&target.port().to_be_bytes());
    packet.extend_from_slice(b"datagram");
    let mut buf = [0u8; 512];
    for _ in 0..5 {
        socket.send_to(&packet, relay).await?;
        if let Ok(Ok((len, _))) = timeout(Duration::from_secs(1), socket.recv_from(&mut buf)).await
            && buf[..len].ends_with(b"datagram")
        {
            return Ok(());
        }
    }
    Err(std::io::Error::other("no UDP echo"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_SINGBOX"]
async fn singbox_clients_reach_concord_reality_and_ech_servers() {
    let binary = concord_test_support::peer("CONCORD_SINGBOX");
    let home = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    write_certificates(home.path());
    let servers = servers(tls13_echo().await);
    let ports: BTreeMap<&str, u16> = servers
        .iter()
        .map(|server| (server.name, port_to_bind_later()))
        .collect();
    let engine = start_concord(home.path(), &servers, &ports).await;
    assert_eq!(engine.faults(), []);
    let clients = clients();
    let inbounds: Vec<u16> = clients.iter().map(|_| port_to_bind_later()).collect();
    let mut singbox = start_singbox(&binary, client_dir.path(), &clients, &ports, &inbounds);
    wait_listening(&mut singbox, &inbounds).await;
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let users: BTreeMap<&str, Option<&str>> = servers
        .iter()
        .map(|server| (server.name, server.user))
        .collect();
    let mut failures = Vec::new();
    for (client, port) in clients.iter().zip(&inbounds) {
        let tcp_result = timeout(PATIENCE, socks_tcp(*port, tcp)).await;
        if client.refused {
            if let Ok(Ok(_)) = tcp_result {
                failures.push(format!("{}: got through", client.name));
            } else {
                println!("{:<28} refused", client.name);
            }
            continue;
        }
        let mut held = None;
        match tcp_result {
            Ok(Ok(stream)) => held = Some(stream),
            Ok(Err(err)) => failures.push(format!("{} tcp: {err}", client.name)),
            Err(_) => failures.push(format!("{} tcp: timed out", client.name)),
        }
        if client.udp {
            match timeout(PATIENCE, socks_udp(*port, udp)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => failures.push(format!("{} udp: {err}", client.name)),
                Err(_) => failures.push(format!("{} udp: timed out", client.name)),
            }
        }
        let records = engine.connections();
        let served: Vec<_> = records
            .iter()
            .filter(|record| &*record.meta.inbound.name == client.server)
            .collect();
        if served.is_empty() {
            failures.push(format!("{}: no connection came in", client.name));
        } else if served
            .iter()
            .any(|record| record.meta.inbound.user.as_deref() != users[client.server])
        {
            failures.push(format!(
                "{}: the user is not {:?}",
                client.name, users[client.server]
            ));
        } else {
            println!("{:<28} ok ({} conns)", client.name, served.len());
        }
        drop(held);
    }
    engine.shutdown().await;
    assert!(
        failures.is_empty(),
        "{failures:#?}\n--- sing-box ---\n{}",
        singbox.log()
    );
}
