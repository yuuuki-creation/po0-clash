//! The fixtures are `HandshakeState.Hello.Raw` after `UClient(nil, &Config{ServerName: "example.com"}, id)`
//! and `BuildHandshakeState()` in metacubex/utls v1.9.0-alpha.1, with `HelloFirefox_148` and `HelloSafari_26_3`.

use tokio::io::{AsyncReadExt, duplex};

use super::hello::reality_hello;
use crate::fingerprints::{ClientFingerprint, GROUP_X25519, GROUP_X25519_MLKEM768};
use crate::{RealityOptions, TlsConnector, TlsOptions, TrustStore};

const FIREFOX_148: &str = include_str!("data/utls-firefox-148.hex");
const SAFARI_26_3: &str = include_str!("data/utls-safari-26.3.hex");

fn u16_at(bytes: &[u8], at: usize) -> usize {
    usize::from(bytes[at]) << 8 | usize::from(bytes[at + 1])
}

fn ungrease(bytes: &mut [u8], at: usize) {
    if bytes[at] == bytes[at + 1] && bytes[at] & 0x0f == 0x0a {
        bytes[at..at + 2].fill(0x0a);
    }
}

fn extensions(hello: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut at = 39 + usize::from(hello[38]);
    at += 2 + u16_at(hello, at);
    at += 1 + usize::from(hello[at]);
    at += 2;
    let mut out = Vec::new();
    while at < hello.len() {
        let len = u16_at(hello, at + 2);
        out.push((u16_at(hello, at), at + 4, len));
        at += 4 + len;
    }
    out
}

fn key_shares(hello: &[u8]) -> Vec<(u16, std::ops::Range<usize>)> {
    let (_, start, len) = extensions(hello)
        .into_iter()
        .find(|(kind, _, _)| *kind == 51)
        .unwrap();
    let mut at = start + 2;
    let mut out = Vec::new();
    while at < start + len {
        let size = u16_at(hello, at + 2);
        out.push((u16_at(hello, at) as u16, at + 4..at + 4 + size));
        at += 4 + size;
    }
    out
}

/// Zeroes what differs between two connections of one client: randoms, keys and ECH GREASE,
/// and gives every GREASE value the same codepoint.
fn normalised(mut hello: Vec<u8>) -> Vec<u8> {
    hello[6..38].fill(0);
    hello[39..71].fill(0);
    for at in (73..73 + u16_at(&hello, 71)).step_by(2) {
        ungrease(&mut hello, at);
    }
    for (group, data) in key_shares(&hello) {
        let [hi, lo] = group.to_be_bytes();
        if hi != lo || lo & 0x0f != 0x0a {
            hello[data].fill(0);
        }
    }
    for (kind, start, len) in extensions(&hello) {
        ungrease(&mut hello, start - 4);
        let (first, end) = match kind {
            10 => (start + 2, start + len),
            43 => (start + 1, start + len),
            _ => (0, 0),
        };
        for at in (first..end).step_by(2) {
            ungrease(&mut hello, at);
        }
        if kind == 51 {
            let mut at = start + 2;
            while at < start + len {
                ungrease(&mut hello, at);
                at += 4 + u16_at(&hello, at + 2);
            }
        }
        if kind == 0xfe0d {
            assert!(matches!(u16_at(&hello, start + 3), 1 | 3));
            hello[start + 3..start + 6].fill(0);
            let enc = u16_at(&hello, start + 6);
            hello[start + 8..start + 8 + enc].fill(0);
            hello[start + 10 + enc..start + len].fill(0);
        }
    }
    hello
}

fn fixture(text: &str) -> Vec<u8> {
    hex::decode(text.split_whitespace().collect::<String>()).unwrap()
}

#[test]
fn firefox_hello_matches_utls_firefox_148() {
    assert_eq!(
        hex::encode(normalised(reality_hello(ClientFingerprint::Firefox, true))),
        hex::encode(normalised(fixture(FIREFOX_148)))
    );
}

#[test]
fn safari_hello_matches_utls_safari_26_3() {
    assert_eq!(
        hex::encode(normalised(reality_hello(ClientFingerprint::Safari, true))),
        hex::encode(normalised(fixture(SAFARI_26_3)))
    );
}

async fn hello_on_the_wire(fingerprint: ClientFingerprint) -> Vec<u8> {
    let connector = TlsConnector::new(
        TlsOptions {
            server_name: Some("example.com".into()),
            client_fingerprint: Some(fingerprint),
            reality: Some(RealityOptions {
                public_key: [9; 32],
                short_id: [0; 8],
                support_x25519mlkem768: true,
            }),
            ..TlsOptions::default()
        },
        TrustStore::from_parts(Vec::new(), b"", Vec::new()),
    )
    .unwrap();
    let (client, mut server) = duplex(1 << 16);
    let attempt = tokio::spawn(async move {
        let _ = connector.connect(Box::new(client), "").await;
    });
    let mut header = [0u8; 5];
    server.read_exact(&mut header).await.unwrap();
    let mut hello = vec![0u8; u16_at(&header, 3)];
    server.read_exact(&mut hello).await.unwrap();
    drop(server);
    attempt.await.unwrap();
    hello
}

fn hybrid_and_standalone_x25519(hello: &[u8]) -> (&[u8], &[u8]) {
    let shares = key_shares(hello);
    let position = |group| shares.iter().position(|(got, _)| *got == group);
    let hybrid = position(GROUP_X25519_MLKEM768).expect("no X25519MLKEM768 key share");
    let standalone = position(GROUP_X25519).unwrap();
    assert!(hybrid < standalone, "X25519MLKEM768 must come first");
    let hybrid = &hello[shares[hybrid].1.clone()];
    (
        &hybrid[hybrid.len() - 32..],
        &hello[shares[standalone].1.clone()],
    )
}

#[tokio::test]
async fn reality_firefox_offers_x25519mlkem768_first_and_reuses_its_x25519_key() {
    let hello = hello_on_the_wire(ClientFingerprint::Firefox).await;
    let (hybrid, standalone) = hybrid_and_standalone_x25519(&hello);
    assert_eq!(hybrid, standalone);
}

#[tokio::test]
async fn reality_safari_offers_x25519mlkem768_first_with_a_key_of_its_own() {
    let hello = hello_on_the_wire(ClientFingerprint::Safari).await;
    let (hybrid, standalone) = hybrid_and_standalone_x25519(&hello);
    assert_ne!(hybrid, standalone);
}
