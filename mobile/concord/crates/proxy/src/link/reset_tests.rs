use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::sync::lock;
use concord_common::{
    Address, BoxStream, CoreError, DialCx, DialEnv, Initiator, NodeDialer, Outbound, PacketSession,
};
use concord_config::{Capabilities, ProxyParse, parse_proxy};
use concord_tls::TrustStore;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::testing::{quic_server, test_env_with};
use crate::{BuildCtx, build_outbound};

async fn serve_h2(io: impl AsyncRead + AsyncWrite + Unpin) {
    let Ok(mut conn) = h2::server::handshake(io).await else {
        return;
    };
    let mut held = Vec::new();
    while let Some(Ok((request, mut respond))) = conn.accept().await {
        let response = respond.send_response(http::Response::new(()), false);
        held.push((request, response));
    }
}

/// The `dialer-proxy` `hop`: every dial is a fresh HTTP/2 server, counted by port.
struct Hop {
    tls: Option<tokio_rustls::TlsAcceptor>,
    dials: Mutex<HashMap<u16, usize>>,
}

impl Hop {
    fn new(tls: bool) -> Arc<Hop> {
        let tls = tls.then(|| {
            let (mut config, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
            config.alpn_protocols = vec![b"h2".to_vec()];
            tokio_rustls::TlsAcceptor::from(Arc::new(config))
        });
        Arc::new(Hop {
            tls,
            dials: Mutex::default(),
        })
    }
}

#[async_trait]
impl NodeDialer for Hop {
    async fn dial_via(&self, _: &str, _: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        *lock(&self.dials).entry(dst.port()).or_default() += 1;
        let (near, far) = tokio::io::duplex(1 << 16);
        match self.tls.clone() {
            Some(tls) => {
                tokio::spawn(async move {
                    if let Ok(io) = tls.accept(far).await {
                        serve_h2(io).await;
                    }
                });
            }
            None => {
                tokio::spawn(serve_h2(far));
            }
        }
        Ok(Box::new(near))
    }

    async fn associate_via(
        &self,
        name: &str,
        _: &DialCx<'_>,
        _: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        Err(CoreError::UnknownNode(name.to_owned()).into())
    }
}

fn node(value: Value) -> Arc<dyn Outbound> {
    let ProxyParse::Ok(def) =
        parse_proxy(value.as_object().unwrap(), &Capabilities::full()).unwrap()
    else {
        panic!("quarantined: {value}");
    };
    let ctx = BuildCtx::new(
        TrustStore::new(b"", Vec::new()),
        crate::testing::test_tasks(),
    );
    build_outbound(&def, &ctx).unwrap()
}

fn merged(mut base: Value, extra: &Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

async fn connect(outbound: &dyn Outbound, env: &DialEnv) -> BoxStream {
    let cx = DialCx::new(env, Initiator::Direct, None);
    tokio::time::timeout(
        Duration::from_secs(5),
        outbound.connect(&cx, &Address::new("10.0.0.1", 80)),
    )
    .await
    .expect("the dial hangs")
    .unwrap()
}

/// Connections opened per port after each of: a dial, a second dial, a dial after
/// `reset_sessions`, and one more. Every stream stays held, so none ends on its own.
async fn dials_around_a_reset(value: Value, tls: bool, ports: &[u16]) -> Vec<Vec<usize>> {
    let hop = Hop::new(tls);
    let env = test_env_with(hop.clone());
    let outbound = node(value);
    let mut held = Vec::new();
    let mut seen = Vec::new();
    for step in 0..4 {
        if step == 2 {
            outbound.reset_sessions();
        }
        held.push(connect(&*outbound, &env).await);
        let dials = lock(&hop.dials);
        seen.push(
            ports
                .iter()
                .map(|port| dials.get(port).copied().unwrap_or(0))
                .collect(),
        );
    }
    seen
}

#[tokio::test]
async fn a_reset_leaves_no_pooled_transport_connection_to_reuse() {
    let server = json!({
        "name": "n", "server": "127.0.0.1", "port": 443, "dialer-proxy": "hop",
    });
    let vless = json!({"type": "vless", "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"});
    let vmess = json!({
        "type": "vmess", "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811", "cipher": "auto",
    });
    let trojan = json!({
        "type": "trojan", "password": "p", "sni": "localhost", "skip-cert-verify": true,
    });
    let grpc = json!({"network": "grpc", "grpc-opts": {"grpc-service-name": "x"}});
    let reuse = json!({"max-concurrency": "8"});
    let xhttp = json!({
        "network": "xhttp",
        "xhttp-opts": {"path": "/x", "mode": "stream-one", "reuse-settings": reuse},
    });
    let split = json!({
        "network": "xhttp",
        "xhttp-opts": {
            "path": "/x", "mode": "stream-up", "reuse-settings": reuse,
            "download-settings": {"server": "127.0.0.1", "port": 8443},
        },
    });
    let one: &[u16] = &[443];
    let both: &[u16] = &[443, 8443];
    let cases = [
        ("vless grpc", &vless, &grpc, false, one),
        ("vmess grpc", &vmess, &grpc, false, one),
        ("trojan grpc", &trojan, &grpc, true, one),
        ("vless xhttp", &vless, &xhttp, false, one),
        ("vless xhttp download-settings", &vless, &split, false, both),
    ];
    let mut wrong = Vec::new();
    for (name, protocol, transport, tls, ports) in cases {
        let value = merged(merged(server.clone(), protocol), transport);
        let seen = dials_around_a_reset(value, tls, ports).await;
        let want: Vec<Vec<usize>> = [1, 1, 2, 2]
            .into_iter()
            .map(|count| vec![count; ports.len()])
            .collect();
        if seen != want {
            wrong.push(format!("{name}: {seen:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn a_reset_closes_the_reused_http3_connection_and_dials_another() {
    let (endpoint, port) = quic_server(b"h3", |socket| socket);
    let (accepted, mut connections) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            if let Ok(conn) = incoming.await {
                let _ = accepted.send(conn);
            }
        }
    });
    let env = crate::testing::test_env();
    let outbound = node(json!({
        "name": "h3", "type": "vless", "server": "127.0.0.1", "port": port,
        "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811",
        "tls": true, "servername": "localhost", "skip-cert-verify": true,
        "alpn": ["h3"], "network": "xhttp",
        "xhttp-opts": {"path": "/x", "mode": "stream-one", "reuse-settings": {"max-concurrency": "8"}},
    }));
    let next = async |connections: &mut mpsc::UnboundedReceiver<quinn::Connection>| {
        tokio::time::timeout(Duration::from_secs(5), connections.recv()).await
    };

    let _first = connect(&*outbound, &env).await;
    let old = next(&mut connections).await.unwrap().unwrap();
    let _shared = connect(&*outbound, &env).await;
    assert!(connections.try_recv().is_err());

    outbound.reset_sessions();
    let _after = connect(&*outbound, &env).await;
    next(&mut connections)
        .await
        .expect("the dial after the reset reused the old connection")
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), old.closed())
        .await
        .expect("the reset left the old connection open");
    assert!(
        matches!(
            &ended,
            quinn::ConnectionError::ApplicationClosed(close)
                if close.error_code == quinn::VarInt::from_u32(0x100)
        ),
        "{ended:?}"
    );
    server.abort();
}
