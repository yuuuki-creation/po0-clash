use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::agreement::{self, X25519};
use aws_lc_rs::rand::fill;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, duplex};

use super::support::{Ca, ServerSpec, echo_server, server_config};
use crate::fingerprints::ClientFingerprint;
use crate::reality::server::testing::reality_cert;
use crate::reality::server::{
    ClientHello, DestRead, DestReader, RealityAuth, answer, client_finished, mirror_client_hello,
};
use crate::reality::{CT_APPLICATION_DATA, RecordKey};
use concord_common::BoxStream;

use crate::{RealityOptions, TlsConnector, TlsOptions, TrustStore};

const SHORT_ID: [u8; 8] = [0xab, 0xcd, 0, 0, 0, 0, 0, 0];

/// The server's steps in order, as the listener will run them, with `dest` a real TLS 1.3
/// server; returns `dest`'s record lengths beside the server's. A flight `dest` sends in one
/// record of 512 bytes or fewer is not taken as whole (`reality.go:504-507`), so `dest`'s
/// certificate names enough hosts to be over it.
async fn serve<C>(
    mut client: C,
    mut dest: BoxStream,
    private_key: [u8; 32],
) -> io::Result<([usize; 7], Vec<usize>)>
where
    C: AsyncRead + AsyncWrite + Unpin,
{
    let mirrored = stage("mirror", mirror_client_hello(&mut client, &mut dest))
        .await?
        .ok_or_else(|| io::Error::other("not a ClientHello"))?;
    let hello = ClientHello::parse(&mirrored.message)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unparsable ClientHello"))?;
    let names = HashSet::from(["reality.test".to_owned()]);
    let auth = RealityAuth::new(
        &private_key,
        names,
        HashSet::from([SHORT_ID]),
        Duration::ZERO,
        Arc::default(),
    )?;
    let unix_now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
    };
    let auth_key = auth
        .authenticate(&hello, unix_now)
        .ok_or_else(|| io::Error::other("not let in"))?;
    let mut reader = DestReader::default();
    let mut buf = vec![0; 16384];
    let mut from_dest = Vec::new();
    loop {
        let read = tokio::time::timeout(Duration::from_secs(5), dest.read(&mut buf))
            .await
            .map_err(|_| {
                let shown: Vec<_> = record_lengths(&from_dest)
                    .iter()
                    .scan(0, |at, len| {
                        let head = from_dest[*at..*at + 5].to_vec();
                        *at += len;
                        Some((head, *len))
                    })
                    .collect();
                io::Error::other(format!("dest hung after {shown:?}"))
            })??;
        from_dest.extend_from_slice(&buf[..read]);
        match reader.push(&buf[..read]) {
            DestRead::More if read > 0 => {}
            DestRead::Ready => break,
            _ => return Err(io::Error::other("dest's answer refused")),
        }
    }
    let cert = reality_cert();
    let answer = answer(&hello, &reader, &auth_key, &cert)?;
    client.write_all(&answer.wire).await?;
    let sent = record_lengths(&answer.wire);
    let owed = reader.owed();
    let finished = stage(
        "finished",
        client_finished(&mut client, mirrored.rest, &mut dest, owed, answer.due),
    )
    .await?;
    let mut read_key = RecordKey::new(answer.suite, &finished.secrets.client)?;
    let mut write_key = finished.server_key;
    let mut raw = finished.leftover;
    loop {
        while raw.len() < 5 || raw.len() < 5 + usize::from(u16::from_be_bytes([raw[3], raw[4]])) {
            let read = client.read(&mut buf).await?;
            if read == 0 {
                return Ok((reader.lengths(), sent));
            }
            raw.extend_from_slice(&buf[..read]);
        }
        let len = usize::from(u16::from_be_bytes([raw[3], raw[4]]));
        let header: [u8; 5] = raw[..5].try_into().unwrap();
        let mut body: Vec<u8> = raw.drain(..5 + len).skip(5).collect();
        let (kind, len) = read_key.open_in_place(&header, &mut body)?;
        if kind == CT_APPLICATION_DATA && len > 0 {
            client
                .write_all(&write_key.seal(CT_APPLICATION_DATA, &body[..len])?)
                .await?;
        }
    }
}

async fn stage<T>(name: &str, step: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::time::timeout(Duration::from_secs(5), step)
        .await
        .map_err(|_| io::Error::other(format!("{name} hung")))?
}

fn record_lengths(wire: &[u8]) -> Vec<usize> {
    let mut lengths = Vec::new();
    let mut rest = wire;
    while let [_, _, _, hi, lo, ..] = *rest {
        let len = 5 + usize::from(u16::from_be_bytes([hi, lo]));
        if len > rest.len() {
            break;
        }
        lengths.push(len);
        rest = &rest[len..];
    }
    lengths
}

#[tokio::test]
async fn a_reality_client_gets_the_servers_handshake_in_dests_record_lengths() {
    let mut private_key = [0; 32];
    fill(&mut private_key).unwrap();
    let public_key = agreement::PrivateKey::from_private_key(&X25519, &private_key)
        .unwrap()
        .compute_public_key()
        .unwrap()
        .as_ref()
        .try_into()
        .unwrap();
    let ca = Ca::new();
    let spec = ServerSpec {
        alpn: Vec::new(),
        tls13_only: true,
        request_client_cert: false,
    };
    let names: Vec<String> = (0..30).map(|n| format!("name-{n}.dest.test")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (dest, _) = echo_server(server_config(&ca.leaf(&names), &spec));
    let (near, far) = duplex(1 << 20);
    let served = tokio::spawn(serve(far, dest, private_key));
    let connector = TlsConnector::new(
        TlsOptions {
            server_name: Some("reality.test".into()),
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
    let connected = tokio::time::timeout(
        Duration::from_secs(8),
        connector.connect(Box::new(near), ""),
    )
    .await;
    let Ok(connected) = connected else {
        panic!("client hung; server: {:?}", served.await.unwrap());
    };
    let mut conn = match connected {
        Ok(conn) => conn,
        Err(err) => panic!("client: {err}; server: {:?}", served.await.unwrap()),
    };
    conn.write_all(b"through the server").await.unwrap();
    let mut echoed = [0; 18];
    conn.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"through the server");
    drop(conn);
    let (dest_lengths, sent) = served.await.unwrap().unwrap();
    let encrypted: Vec<usize> = dest_lengths[2..]
        .iter()
        .copied()
        .filter(|len| *len != 0)
        .collect();
    assert_eq!(sent[1], 6);
    assert_eq!(sent[2..], encrypted[..]);
}
