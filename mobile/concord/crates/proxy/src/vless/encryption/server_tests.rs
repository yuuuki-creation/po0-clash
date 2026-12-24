use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::vless::encryption::Client;

fn x25519_pair(seed: u8) -> (String, String) {
    let raw = [seed; X25519_KEY_LEN];
    let public = x25519_public(&x25519_from_raw(&raw).unwrap()).unwrap();
    (URL_SAFE_NO_PAD.encode(raw), URL_SAFE_NO_PAD.encode(public))
}

fn mlkem_pair(seed_byte: u8) -> (String, String) {
    let seed = Seed::try_from([seed_byte; 64].as_slice()).unwrap();
    let dk = DecapsulationKey::from_seed(seed);
    let ek = dk.encapsulation_key().to_bytes();
    (
        URL_SAFE_NO_PAD.encode([seed_byte; 64]),
        URL_SAFE_NO_PAD.encode(ek.as_slice()),
    )
}

#[test]
fn decryption_grammar_validates_modes_seconds_padding_and_keys() {
    assert!(Server::parse("").unwrap().is_none());
    assert!(Server::parse("none").unwrap().is_none());
    let (x_priv, _) = x25519_pair(7);
    let (m_seed, _) = mlkem_pair(9);
    for valid in [
        format!("mlkem768x25519plus.native.0s.{x_priv}"),
        format!("mlkem768x25519plus.xorpub.600s.100-35-35.{x_priv}.{m_seed}"),
        format!("mlkem768x25519plus.random.300-600s..{m_seed}.{x_priv}"),
        format!("mlkem768x25519plus.native.65535.{x_priv}"),
    ] {
        assert!(Server::parse(&valid).unwrap().is_some(), "{valid}");
    }
    for bad in [
        "aes".to_string(),
        format!("mlkem768x25519plus.bad.600s.{x_priv}"),
        format!("mlkem768x25519plus.native.-1s.{x_priv}"),
        format!("mlkem768x25519plus.native.600--1s.{x_priv}"),
        format!("mlkem768x25519plus.native.65536s.{x_priv}"),
        format!("mlkem768x25519plus.native.0-70000s.{x_priv}"),
        "mlkem768x25519plus.native.600s.100-35-35".to_string(),
        format!(
            "mlkem768x25519plus.native.600s.{}",
            URL_SAFE_NO_PAD.encode([1u8; 48])
        ),
        format!("mlkem768x25519plus.native.600s.99-35-35.{x_priv}"),
    ] {
        assert!(Server::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn session_store_enforces_expiry_replay_and_memory_caps() {
    let base = Instant::now();
    let ttl = Duration::from_secs(60);
    let mut store = SessionStore::default();
    let ticket = |n: usize| {
        let mut ticket = [0u8; 16];
        ticket[..8].copy_from_slice(&u64::try_from(n).unwrap().to_be_bytes());
        ticket
    };
    let nfs_key = |n: usize| {
        let mut key = [0u8; 32];
        key[..8].copy_from_slice(&u64::try_from(n).unwrap().to_be_bytes());
        key
    };
    for n in 0..MAX_SESSIONS {
        store.insert(ticket(n), [10; 64], base, ttl);
    }

    assert_eq!(
        store.resume(&ticket(0), nfs_key(1), base),
        ResumeOutcome::Accepted([10; 64])
    );
    assert_eq!(
        store.resume(&ticket(0), nfs_key(1), base),
        ResumeOutcome::Replay
    );

    // One insert past MAX_SESSIONS evicts the oldest ticket (and frees its replay key).
    let last = ticket(MAX_SESSIONS);
    store.insert(last, [30; 64], base, ttl);
    assert_eq!(
        store.resume(&ticket(0), nfs_key(2), base),
        ResumeOutcome::Expired
    );
    assert_eq!(store.total_replays, 0);

    // With MAX_REPLAY_KEYS held by one ticket, one more key retires that ticket rather than
    // forgetting old keys.
    let busy = ticket(1);
    for n in 0..MAX_REPLAY_KEYS {
        assert_eq!(
            store.resume(&busy, nfs_key(n), base),
            ResumeOutcome::Accepted([10; 64])
        );
    }
    assert_eq!(
        store.resume(&busy, nfs_key(MAX_REPLAY_KEYS), base),
        ResumeOutcome::Expired
    );
    assert_eq!(
        store.resume(&busy, nfs_key(0), base),
        ResumeOutcome::Expired
    );
    assert_eq!(store.total_replays, 0);

    // Exact expiry check without a background sweeper.
    assert_eq!(
        store.resume(&last, nfs_key(5), base + ttl),
        ResumeOutcome::Expired
    );
}

#[tokio::test]
async fn client_and_server_complete_1rtt_and_0rtt_across_modes_ciphers_and_relays() {
    let (x_priv, x_pub) = x25519_pair(11);
    let (m_seed, m_pub) = mlkem_pair(22);
    for mode in ["native", "xorpub", "random"] {
        for aes in [true, false] {
            let server = Server::parse(&format!(
                "mlkem768x25519plus.{mode}.600s.100-35-35.{x_priv}.{m_seed}"
            ))
            .unwrap()
            .unwrap();
            let client = Client::parse(&format!(
                "mlkem768x25519plus.{mode}.0rtt.100-35-35.{x_pub}.{m_pub}"
            ))
            .unwrap()
            .unwrap();

            for round in 0..2 {
                let (c_io, s_io) = tokio::io::duplex(64 * 1024);
                let s = server.clone();
                let srv = tokio::spawn(async move {
                    let mut conn = s.handshake(Box::new(s_io)).await.unwrap();
                    let mut buf = [0u8; 5];
                    conn.read_exact(&mut buf).await.unwrap();
                    assert_eq!(&buf, b"hello");
                    conn.write_all(b"world").await.unwrap();
                    conn.flush().await.unwrap();
                });
                let mut conn = client
                    .handshake_with_cipher(Box::new(c_io), aes)
                    .await
                    .unwrap();
                conn.write_all(b"hello").await.unwrap();
                conn.flush().await.unwrap();
                let mut reply = [0u8; 5];
                conn.read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"world", "mode={mode} aes={aes} round={round}");
                srv.await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn expired_ticket_sends_invalid_header_noise_and_client_recovers_with_1rtt() {
    let (x_priv, x_pub) = x25519_pair(33);
    for mode in ["native", "xorpub", "random"] {
        let server_a = Server::parse(&format!(
            "mlkem768x25519plus.{mode}.600s.100-35-35.{x_priv}"
        ))
        .unwrap()
        .unwrap();
        let server_b = Server::parse(&format!(
            "mlkem768x25519plus.{mode}.600s.100-35-35.{x_priv}"
        ))
        .unwrap()
        .unwrap();
        let client = Client::parse(&format!("mlkem768x25519plus.{mode}.0rtt.100-35-35.{x_pub}"))
            .unwrap()
            .unwrap();

        // First connection against server_a obtains a cached ticket.
        let (c_io, s_io) = tokio::io::duplex(16 * 1024);
        let srv = tokio::spawn(async move {
            let mut conn = server_a.handshake(Box::new(s_io)).await.unwrap();
            let mut b = [0u8; 2];
            conn.read_exact(&mut b).await.unwrap();
            conn.write_all(b"ok").await.unwrap();
            conn.flush().await.unwrap();
        });
        let mut conn = client.handshake(Box::new(c_io)).await.unwrap();
        conn.write_all(b"hi").await.unwrap();
        conn.flush().await.unwrap();
        let mut reply = [0u8; 2];
        conn.read_exact(&mut reply).await.unwrap();
        srv.await.unwrap();

        // Second connection against fresh server_b (unknown ticket) fails and drops cached ticket.
        let (c_io, s_io) = tokio::io::duplex(16 * 1024);
        let sb = server_b.clone();
        let srv = tokio::spawn(async move { sb.handshake(Box::new(s_io)).await.is_err() });
        let mut conn = client.handshake(Box::new(c_io)).await.unwrap();
        conn.write_all(b"hi").await.unwrap();
        conn.flush().await.unwrap();
        let mut reply = [0u8; 2];
        assert!(conn.read_exact(&mut reply).await.is_err());
        assert!(srv.await.unwrap());

        // Third connection automatically uses 1-RTT and succeeds.
        let (c_io, s_io) = tokio::io::duplex(16 * 1024);
        let srv = tokio::spawn(async move {
            let mut conn = server_b.handshake(Box::new(s_io)).await.unwrap();
            let mut b = [0u8; 2];
            conn.read_exact(&mut b).await.unwrap();
            conn.write_all(b"ok").await.unwrap();
            conn.flush().await.unwrap();
        });
        let mut conn = client.handshake(Box::new(c_io)).await.unwrap();
        conn.write_all(b"hi").await.unwrap();
        conn.flush().await.unwrap();
        conn.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ok");
        srv.await.unwrap();
    }
}

/// Takes a ticket from `server` by 1-RTT and returns the bytes of the 0-RTT connection using it.
async fn captured_0rtt(server: &Arc<Server>, client: &Arc<Client>) -> Vec<u8> {
    // Prime a ticket via 1-RTT.
    let (c_io, s_io) = tokio::io::duplex(16 * 1024);
    let s = server.clone();
    let srv = tokio::spawn(async move {
        let mut conn = s.handshake(Box::new(s_io)).await.unwrap();
        let mut b = [0u8; 1];
        conn.read_exact(&mut b).await.unwrap();
        conn.write_all(b"x").await.unwrap();
        conn.flush().await.unwrap();
    });
    let mut conn = client.handshake(Box::new(c_io)).await.unwrap();
    conn.write_all(b"a").await.unwrap();
    conn.flush().await.unwrap();
    let mut r = [0u8; 1];
    conn.read_exact(&mut r).await.unwrap();
    srv.await.unwrap();

    // Capture a full 0-RTT client payload.
    let (c_io, mut capture) = tokio::io::duplex(16 * 1024);
    let mut conn = client.handshake(Box::new(c_io)).await.unwrap();
    conn.write_all(b"0rtt-data").await.unwrap();
    conn.flush().await.unwrap();
    drop(conn);
    let mut wire = Vec::new();
    capture.read_to_end(&mut wire).await.unwrap();
    wire
}

#[tokio::test(start_paused = true)]
async fn an_expired_ticket_answer_leaves_the_client_able_to_send() {
    let (x_priv, x_pub) = x25519_pair(45);
    let decryption = format!("mlkem768x25519plus.native.600s.100-35-35.{x_priv}");
    let issuer = Server::parse(&decryption).unwrap().unwrap();
    let restarted = Server::parse(&decryption).unwrap().unwrap();
    let client = Client::parse(&format!("mlkem768x25519plus.native.0rtt.100-35-35.{x_pub}"))
        .unwrap()
        .unwrap();
    let wire = captured_0rtt(&issuer, &client).await;

    let (mut c, s) = tokio::io::duplex(16 * 1024);
    let srv = tokio::spawn(async move { restarted.handshake(Box::new(s)).await.is_err() });
    c.write_all(&wire).await.unwrap();
    let mut noise = Vec::new();
    c.read_to_end(&mut noise).await.unwrap();
    assert!(!noise.is_empty());
    c.write_all(b"more")
        .await
        .expect("the server must still read, or a socket would reset and lose the noise");
    c.shutdown().await.unwrap();
    assert!(srv.await.unwrap());
}

#[tokio::test]
async fn replay_0rtt_closes_with_zero_bytes() {
    let (x_priv, x_pub) = x25519_pair(44);
    let server = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-35-35.{x_priv}"
    ))
    .unwrap()
    .unwrap();
    let client = Client::parse(&format!("mlkem768x25519plus.native.0rtt.100-35-35.{x_pub}"))
        .unwrap()
        .unwrap();

    let wire = captured_0rtt(&server, &client).await;

    // First delivery succeeds.
    let (mut c1, s1) = tokio::io::duplex(16 * 1024);
    let s = server.clone();
    let srv = tokio::spawn(async move {
        let mut conn = s.handshake(Box::new(s1)).await.unwrap();
        let mut got = [0u8; 9];
        conn.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"0rtt-data");
    });
    c1.write_all(&wire).await.unwrap();
    c1.shutdown().await.unwrap();
    srv.await.unwrap();

    // Exact replay is rejected with zero bytes written.
    let (mut c2, s2) = tokio::io::duplex(16 * 1024);
    let srv = tokio::spawn(async move { server.handshake(Box::new(s2)).await.is_err() });
    c2.write_all(&wire).await.unwrap();
    c2.shutdown().await.unwrap();
    let mut echoed = Vec::new();
    c2.read_to_end(&mut echoed).await.unwrap();
    assert!(srv.await.unwrap());
    assert!(echoed.is_empty());
}

#[tokio::test]
async fn security_failures_close_with_zero_bytes() {
    let (x1_priv, x1_pub) = x25519_pair(55);
    let (x2_priv, x2_pub) = x25519_pair(66);
    let server_0rtt_off =
        Server::parse(&format!("mlkem768x25519plus.native.0s.100-35-35.{x1_priv}"))
            .unwrap()
            .unwrap();
    let server_chain = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-35-35.{x1_priv}.{x2_priv}"
    ))
    .unwrap()
    .unwrap();
    let client_chain = Client::parse(&format!(
        "mlkem768x25519plus.native.1rtt.100-35-35.{x1_pub}.{x2_pub}"
    ))
    .unwrap()
    .unwrap();

    // 1) Unauthenticated garbage (bad encryptedLength) -> zero bytes + error.
    let (mut c, s) = tokio::io::duplex(4096);
    c.write_all(&[0x11u8; 16 + 32 + 18]).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server_0rtt_off.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());

    // 2) X25519 peer public key with highest bit set -> zero bytes + error.
    let mut msb_bad = vec![0u8; 16 + 32 + 18];
    msb_bad[16 + 31] = 0x80;
    let (mut c, s) = tokio::io::duplex(4096);
    c.write_all(&msb_bad).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server_0rtt_off.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());

    // 3) Tampered relay chain hash32 -> zero bytes + error.
    let (mut hello, _) = client_chain.relay_hello([7u8; 16]).unwrap();
    hello[16 + 32] ^= 0x01;
    hello.extend_from_slice(&[0u8; 18]);
    let (mut c, s) = tokio::io::duplex(4096);
    c.write_all(&hello).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server_chain.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());

    // 4) 0-RTT length (32) sent when 0-RTT is disabled (0s) -> zero bytes + error.
    let client_1 = Client::parse(&format!(
        "mlkem768x25519plus.native.1rtt.100-35-35.{x1_pub}"
    ))
    .unwrap()
    .unwrap();
    let iv = [9u8; 16];
    let (mut wire, nfs) = client_1.relay_hello(iv).unwrap();
    let mut aead = Aead::new(&iv, &nfs, true).unwrap();
    let mut len_32 = 32u16.to_be_bytes().to_vec();
    aead.seal(&mut len_32, &[]).unwrap();
    wire.extend_from_slice(&len_32);
    let (mut c, s) = tokio::io::duplex(4096);
    c.write_all(&wire).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server_0rtt_off.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
}

#[test]
fn expired_ticket_noise_matches_size_range_and_fails_record_header_check() {
    for _ in 0..32 {
        let noise = expired_ticket_noise();
        assert!((EXPIRED_NOISE_MIN..EXPIRED_NOISE_MAX).contains(&noise.len()));
        assert!(!valid_record_header(&noise));
        assert!(!valid_record_header(&noise[IV_LEN..]));
    }
}

#[tokio::test]
async fn relay_x25519_low_order_point_closes_with_zero_bytes() {
    let (x_priv, _) = x25519_pair(41);
    let server = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-35-35.{x_priv}"
    ))
    .unwrap()
    .unwrap();
    let iv = [0x21u8; IV_LEN];
    let low_order_pub = [0u8; X25519_KEY_LEN];
    let zero_nfs = [0u8; 32];
    let mut nfs_aead = Aead::new(&iv, &zero_nfs, true).unwrap();
    let mut sealed_len = (MIN_PFS_LEN as u16).to_be_bytes().to_vec();
    nfs_aead.seal(&mut sealed_len, &[]).unwrap();

    let ek = DecapsulationKey::from_seed(Seed::try_from([0x22u8; 64].as_slice()).unwrap())
        .encapsulation_key()
        .to_bytes();
    let valid_pfs_x = x25519_public(&x25519_from_raw(&[0x33u8; X25519_KEY_LEN]).unwrap()).unwrap();
    let mut pfs_sealed = Vec::with_capacity(MIN_PFS_LEN);
    pfs_sealed.extend_from_slice(ek.as_slice());
    pfs_sealed.extend_from_slice(&valid_pfs_x);
    nfs_aead.seal(&mut pfs_sealed, &[]).unwrap();

    let mut wire = Vec::new();
    wire.extend_from_slice(&iv);
    wire.extend_from_slice(&low_order_pub);
    wire.extend_from_slice(&sealed_len);
    wire.extend_from_slice(&pfs_sealed);

    let (mut c, s) = tokio::io::duplex(8192);
    c.write_all(&wire).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
    assert!(
        concord_common::sync::lock(&server.sessions)
            .sessions
            .is_empty()
    );
}

#[tokio::test]
async fn pfs_x25519_low_order_point_closes_with_zero_bytes() {
    let (x_priv, x_pub) = x25519_pair(42);
    let server = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-35-35.{x_priv}"
    ))
    .unwrap()
    .unwrap();
    let client = Client::parse(&format!("mlkem768x25519plus.native.1rtt.100-35-35.{x_pub}"))
        .unwrap()
        .unwrap();
    let iv = [0x24u8; IV_LEN];
    let (mut wire, nfs) = client.relay_hello(iv).unwrap();
    let mut nfs_aead = Aead::new(&iv, &nfs, true).unwrap();
    let mut sealed_len = (MIN_PFS_LEN as u16).to_be_bytes().to_vec();
    nfs_aead.seal(&mut sealed_len, &[]).unwrap();
    wire.extend_from_slice(&sealed_len);

    let ek = DecapsulationKey::from_seed(Seed::try_from([0x25u8; 64].as_slice()).unwrap())
        .encapsulation_key()
        .to_bytes();
    let mut pfs_sealed = Vec::with_capacity(MIN_PFS_LEN);
    pfs_sealed.extend_from_slice(ek.as_slice());
    pfs_sealed.extend_from_slice(&[0u8; X25519_KEY_LEN]);
    nfs_aead.seal(&mut pfs_sealed, &[]).unwrap();
    wire.extend_from_slice(&pfs_sealed);

    let (mut c, s) = tokio::io::duplex(8192);
    c.write_all(&wire).await.unwrap();
    c.shutdown().await.unwrap();
    assert!(server.handshake(Box::new(s)).await.is_err());
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
    assert!(
        concord_common::sync::lock(&server.sessions)
            .sessions
            .is_empty()
    );
}

#[tokio::test]
async fn relay_x25519_high_bit_set_closes_with_zero_bytes() {
    let (x_priv, x_pub) = x25519_pair(43);
    let server = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-35-35.{x_priv}"
    ))
    .unwrap()
    .unwrap();
    let client = Client::parse(&format!("mlkem768x25519plus.native.1rtt.100-35-35.{x_pub}"))
        .unwrap()
        .unwrap();

    // Build a complete, valid 1-RTT client hello so the unmodified positive control succeeds.
    let iv = [0x29u8; IV_LEN];
    let (mut valid_wire, nfs) = client.relay_hello(iv).unwrap();
    let mut nfs_aead = Aead::new(&iv, &nfs, true).unwrap();
    let mut sealed_len = (MIN_PFS_LEN as u16).to_be_bytes().to_vec();
    nfs_aead.seal(&mut sealed_len, &[]).unwrap();
    valid_wire.extend_from_slice(&sealed_len);

    let ek = DecapsulationKey::from_seed(Seed::try_from([0x27u8; 64].as_slice()).unwrap())
        .encapsulation_key()
        .to_bytes();
    let pfs_x = x25519_public(&x25519_from_raw(&[0x37u8; X25519_KEY_LEN]).unwrap()).unwrap();
    let mut pfs_sealed = PfsOffer::encode(ek.as_slice(), &pfs_x);
    nfs_aead.seal(&mut pfs_sealed, &[]).unwrap();
    valid_wire.extend_from_slice(&pfs_sealed);
    append_sealed_padding(&mut valid_wire, &mut nfs_aead, 35).unwrap();

    // Positive control: the complete valid 1-RTT hello completes handshake cleanly.
    let (mut ok_c, ok_s) = tokio::io::duplex(8192);
    let ok_wire = valid_wire.clone();
    let writer = tokio::spawn(async move {
        ok_c.write_all(&ok_wire).await.unwrap();
        let mut reply = [0u8; PFS_EXCHANGE_LEN + SEALED_TICKET_SIZE + 35];
        ok_c.read_exact(&mut reply).await.unwrap();
    });
    assert!(server.handshake(Box::new(ok_s)).await.is_ok());
    writer.await.unwrap();

    // Negative test: flip only bit 255 of the client's X25519 relay public key.
    let mut bad_wire = valid_wire;
    bad_wire[IV_LEN + 31] |= 0x80;
    let sessions_before = concord_common::sync::lock(&server.sessions).sessions.len();
    let (mut c, s) = tokio::io::duplex(8192);
    c.write_all(&bad_wire).await.unwrap();
    c.shutdown().await.unwrap();
    let err = match server.handshake(Box::new(s)).await {
        Ok(_) => panic!("high-bit X25519 public key must be rejected"),
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains("highest bit of the last byte of the peer-sent X25519 public key is not 0"),
        "unexpected error: {err}"
    );
    let mut out = Vec::new();
    c.read_to_end(&mut out).await.unwrap();
    assert!(out.is_empty());
    assert_eq!(
        concord_common::sync::lock(&server.sessions).sessions.len(),
        sessions_before
    );
}

#[tokio::test(start_paused = true)]
async fn server_hello_paces_segments_and_flushes_before_each_gap() {
    use super::super::wire::test_support::{RecordingSink, WriteEvent};

    let (x_priv, _) = x25519_pair(45);
    // Includes a zero-length middle segment (100-0-0) with a 20 ms gap AND a trailing 10 ms gap.
    let server = Server::parse(&format!(
        "mlkem768x25519plus.native.600s.100-40-40.100-15-15.100-0-0.100-20-20.100-30-30.100-10-10.{x_priv}"
    ))
    .unwrap()
    .unwrap();
    let nfs_aead = Aead::new(&[1u8; IV_LEN], &[2u8; 32], true).unwrap();
    let mut send = Aead::new(&[3u8; 32], &[4u8; 96], true).unwrap();
    let server_pfs_pub = [5u8; MLKEM768_CT_LEN + X25519_KEY_LEN];
    let ticket = [6u8; TICKET_LEN];

    let (sink, events, written) = RecordingSink::new();
    let mut io: BoxStream = Box::new(sink);
    server
        .write_server_hello(&mut io, &nfs_aead, &mut send, &server_pfs_pub, &ticket)
        .await
        .unwrap();
    // prefix = PFS_EXCHANGE_LEN (1136) + SEALED_TICKET_SIZE (32) = 1168; server flushes before
    // every non-zero gap (including zero-length segment and trailing gap) plus once at the end.
    assert_eq!(
        *concord_common::sync::lock(&events),
        vec![
            WriteEvent::Write(PFS_EXCHANGE_LEN + SEALED_TICKET_SIZE + 40, 0),
            WriteEvent::Flush(0),
            WriteEvent::Flush(15),
            WriteEvent::Write(30, 35),
            WriteEvent::Flush(35),
            WriteEvent::Flush(45),
        ]
    );

    // Independently compute expected server 1-RTT hello bytes and assert exact match.
    let mut expected = Vec::new();
    let mut pfs = server_pfs_pub.to_vec();
    nfs_aead.seal_nonce(&mut pfs, &[], MAX_NONCE).unwrap();
    expected.extend_from_slice(&pfs);
    let mut ref_send = Aead::new(&[3u8; 32], &[4u8; 96], true).unwrap();
    for plain in [
        ticket.as_slice(),
        52u16.to_be_bytes().as_slice(),
        &[0u8; 36],
    ] {
        let mut block = plain.to_vec();
        ref_send.seal(&mut block, &[]).unwrap();
        expected.extend_from_slice(&block);
    }
    assert_eq!(*concord_common::sync::lock(&written), expected);
}
