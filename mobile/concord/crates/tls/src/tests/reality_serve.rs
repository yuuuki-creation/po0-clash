use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::agreement::{self, X25519};
use aws_lc_rs::rand::fill;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::sync::oneshot;

use super::support::{Ca, ServerSpec, echo_server, server_config};
use crate::fingerprints::ClientFingerprint;
use crate::reality::server::testing::reality_cert_der;
use crate::reality::server::{RealityServer, RealityServerOptions};
use crate::server::ServeOutcome;
use crate::{RealityOptions, TlsConnector, TlsOptions, TrustStore};

const SHORT_ID: [u8; 8] = [0x5e, 0x77, 0, 0, 0, 0, 0, 0];
const NAME: &str = "reality.test";

struct Setup {
    server: Arc<RealityServer>,
    public_key: [u8; 32],
    ca: Ca,
}

fn setup() -> Setup {
    let mut private_key = [0; 32];
    fill(&mut private_key).unwrap();
    let public_key = agreement::PrivateKey::from_private_key(&X25519, &private_key)
        .unwrap()
        .compute_public_key()
        .unwrap()
        .as_ref()
        .try_into()
        .unwrap();
    let (cert_der, cert_key) = reality_cert_der();
    let server = Arc::new(
        RealityServer::new(
            RealityServerOptions {
                private_key,
                server_names: HashSet::from([NAME.to_owned()]),
                short_ids: HashSet::from([SHORT_ID]),
                max_time_diff: Duration::ZERO,
                upload: Default::default(),
                download: Default::default(),
                cert_der,
                cert_key,
            },
            Arc::default(),
            Arc::default(),
        )
        .unwrap(),
    );
    Setup {
        server,
        public_key,
        ca: Ca::new(),
    }
}

/// A TLS 1.3 echo `dest` whose flight is too long for one record to be taken whole
/// (`reality.go:504-507`).
fn dest(ca: &Ca) -> concord_common::BoxStream {
    let names: Vec<String> = (0..30).map(|n| format!("name-{n}.dest.test")).collect();
    let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
    names.push(NAME);
    let spec = ServerSpec {
        alpn: Vec::new(),
        tls13_only: true,
        request_client_cert: false,
    };
    echo_server(server_config(&ca.leaf(&names), &spec)).0
}

async fn echoed(conn: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin), text: &[u8]) -> Vec<u8> {
    conn.write_all(text).await.unwrap();
    let mut got = vec![0; text.len()];
    conn.read_exact(&mut got).await.unwrap();
    got
}

#[tokio::test]
async fn a_reality_client_is_served_past_the_handshake() {
    let Setup {
        server,
        public_key,
        ca,
    } = setup();
    let (near, far) = duplex(1 << 20);
    let dest = dest(&ca);
    let served = tokio::spawn(async move {
        let ServeOutcome::Established(mut stream) = server
            .serve(Box::new(far), dest, oneshot::channel().0)
            .await?
        else {
            panic!("expected established REALITY connection");
        };
        let mut buf = [0; 64];
        let read = stream.read(&mut buf).await?;
        stream.write_all(&buf[..read]).await?;
        stream.flush().await?;
        std::io::Result::Ok(())
    });
    let connector = TlsConnector::new(
        TlsOptions {
            server_name: Some(NAME.into()),
            client_fingerprint: Some(ClientFingerprint::Chrome),
            reality: Some(RealityOptions {
                public_key,
                short_id: SHORT_ID,
                support_x25519mlkem768: false,
            }),
            ..TlsOptions::default()
        },
        TrustStore::from_parts(Vec::new(), b"", Vec::new()),
    )
    .unwrap();
    let connect = connector.connect(Box::new(near), "");
    let mut conn = tokio::time::timeout(Duration::from_secs(8), connect)
        .await
        .expect("client hung")
        .unwrap();
    assert_eq!(echoed(&mut conn, b"served").await, b"served");
    served.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_stranger_reaches_dest_through_the_fallback() {
    let Setup { server, ca, .. } = setup();
    let (near, far) = duplex(1 << 20);
    let dest = dest(&ca);
    let served = tokio::spawn(async move {
        server
            .serve(Box::new(far), dest, oneshot::channel().0)
            .await
    });
    let connector = TlsConnector::new(
        TlsOptions {
            server_name: Some(NAME.into()),
            ..TlsOptions::default()
        },
        ca.trust(),
    )
    .unwrap();
    let connect = connector.connect(Box::new(near), "");
    let mut conn = tokio::time::timeout(Duration::from_secs(8), connect)
        .await
        .expect("client hung")
        .unwrap();
    assert_eq!(echoed(&mut conn, b"to dest").await, b"to dest");
    served.abort();
}
