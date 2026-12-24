#![allow(
    clippy::disallowed_methods,
    reason = "the tests talk to a loopback listener directly"
)]
//! What a listener's name keeps across the servers built for it, seen through `build`.

use std::time::Duration;

use concord_common::serve::{Peer, Protocol};
use concord_config::listener::{
    SnellServer, SsServer, TcpSecurity, TrojanServer, TrojanSsServer, TrojanUser,
};
use shadowsocks::config::{ServerConfig, ServerType};
use shadowsocks::context::Context;
use shadowsocks::crypto::CipherKind;
use shadowsocks::relay::socks5::Address as SsAddress;
use shadowsocks::relay::tcprelay::proxy_stream::ProxyClientStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::quic_testing::{Flows, inbound_cx};
use super::*;
use crate::snell::{Encode, PING, PROTOCOL, Scheme, Sealer};
use crate::trojan::build_ss_layer;

fn built(def: &ListenerKind, carried: &mut Carried) -> Protocol {
    let mut env = ServerEnv {
        home: &Arc::new(HomeDir::new(std::env::temp_dir())),
        tasks: &crate::testing::test_tasks(),
        keep: &Keep::Named("listener".into()),
        installed: &Carried::default(),
        carried,
        clock: &Arc::default(),
        resolver: None,
        trust: None,
    };
    build(def, &mut env).unwrap().unwrap()
}

/// Runs the handshake of one connection carrying `wire`; the flows it opened.
async fn serve(protocol: &Protocol, wire: &[u8]) -> usize {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(local).await.unwrap();
    let (accepted, src) = listener.accept().await.unwrap();
    client.write_all(wire).await.unwrap();
    let flows = Arc::new(Flows::default());
    let cx = inbound_cx(flows.clone());
    let stream = protocol.stream.clone().unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        stream.serve(accepted, Peer { src, local }, cx),
    )
    .await
    .unwrap();
    flows.opened().len()
}

#[tokio::test]
async fn a_rebuilt_ss2022_listener_refuses_a_replayed_tcp_request() {
    const CIPHER: CipherKind = CipherKind::AEAD2022_BLAKE3_AES_128_GCM;
    const PASSWORD: &str = "AQEBAQEBAQEBAQEBAQEBAQ==";
    let config = ServerConfig::new(("127.0.0.1", 1), PASSWORD, CIPHER).unwrap();
    let (near, mut far) = tokio::io::duplex(64 * 1024);
    let context = Context::new_shared(ServerType::Local);
    let target = SsAddress::DomainNameAddress("example.com".into(), 443);
    let mut client = ProxyClientStream::from_stream(context, near, &config, target);
    client.write_all(b"hello").await.unwrap();
    client.flush().await.unwrap();
    drop(client);
    let mut wire = Vec::new();
    far.read_to_end(&mut wire).await.unwrap();

    let def = ListenerKind::Shadowsocks(SsServer {
        cipher: CIPHER.to_string(),
        password: PASSWORD.into(),
        users: Default::default(),
        udp: false,
        simple_obfs: None,
        security: None,
        mux: Default::default(),
    });
    let mut carried = Carried::default();
    assert_eq!(serve(&built(&def, &mut carried), &wire).await, 1);
    assert_eq!(serve(&built(&def, &mut carried), &wire).await, 0);
}

/// Each protocol's accepted salt lands in its own filter, so one protocol under a name
/// cannot push the other's out.
#[tokio::test]
async fn snell_and_trojan_salts_are_recorded_apart() {
    let psk = "0123456789abcdef";
    let snell = ListenerKind::Snell(SnellServer {
        psk: psk.into(),
        version: 4,
        mode: String::new(),
        udp: false,
        simple_obfs: None,
        security: None,
    });
    let trojan = ListenerKind::Trojan(TrojanServer {
        users: vec![TrojanUser {
            username: "alice".into(),
            password: "p1".into(),
        }],
        security: TcpSecurity::Plain,
        ss: Some(TrojanSsServer {
            method: "AES-128-GCM".into(),
            password: "ss-pw".into(),
        }),
        carriers: Default::default(),
        mux: Default::default(),
    });
    let mut carried = Carried::default();
    let kept = carried.of(&Keep::Named("listener".into()));

    let mut wire = Vec::new();
    Sealer::new(Scheme::V4, psk.as_bytes())
        .seal_stream(&mut wire, &[PROTOCOL, PING])
        .unwrap();
    serve(&built(&snell, &mut carried), &wire).await;
    let salt = wire.get(..16).unwrap();
    assert!(!kept.snell_salts.record(salt));
    assert!(kept.trojan_salts.record(salt));

    let layer = build_ss_layer("AES-128-GCM", "ss-pw", crate::ss::crypto::new_context()).unwrap();
    let (near, mut far) = tokio::io::duplex(4096);
    let mut client = layer.wrap_client(Box::new(near)).unwrap();
    let mut request = crate::trojan::password_key("p1").to_vec();
    request.extend_from_slice(b"\r\n\x01\x01\x7f\x00\x00\x01\x00\x50\r\n");
    client.write_all(&request).await.unwrap();
    client.shutdown().await.unwrap();
    let mut wire = Vec::new();
    far.read_to_end(&mut wire).await.unwrap();
    assert_eq!(serve(&built(&trojan, &mut carried), &wire).await, 1);
    let salt = wire.get(..16).unwrap();
    assert!(!kept.trojan_salts.record(salt));
    assert!(kept.snell_salts.record(salt));
}
