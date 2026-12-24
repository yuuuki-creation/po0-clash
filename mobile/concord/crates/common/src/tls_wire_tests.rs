use super::*;

fn ext(kind: u16, data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    out.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn sni_ext(entries: &[(u8, &[u8])]) -> Vec<u8> {
    let mut list = Vec::new();
    for (kind, name) in entries {
        list.push(*kind);
        list.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
        list.extend_from_slice(name);
    }
    let mut body = u16::try_from(list.len()).unwrap().to_be_bytes().to_vec();
    body.extend_from_slice(&list);
    ext(EXT_SERVER_NAME, &body)
}

fn build_hello_body(session_id: &[u8], exts: Option<&[u8]>, tail: &[u8]) -> Vec<u8> {
    let mut body = vec![3, 3];
    body.extend_from_slice(&[0x42; RANDOM_LEN]);
    body.push(u8::try_from(session_id.len()).unwrap());
    body.extend_from_slice(session_id);
    body.extend_from_slice(&[0, 2, 0x13, 0x01, 1, 0]);
    if let Some(exts) = exts {
        body.extend_from_slice(&u16::try_from(exts.len()).unwrap().to_be_bytes());
        body.extend_from_slice(exts);
    }
    body.extend_from_slice(tail);
    body
}

fn wrap_handshake(kind: u8, body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).unwrap().to_be_bytes();
    let mut msg = vec![kind, len[1], len[2], len[3]];
    msg.extend_from_slice(body);
    msg
}

#[test]
fn record_and_handshake_headers_parse_and_reject_truncation() {
    assert_eq!(RecordHeader::parse(&[0x16, 3, 1, 0]), Err(Truncated));
    let (rec, rest) = RecordHeader::parse(&[0x16, 3, 1, 0, 5, 9, 8]).unwrap();
    assert_eq!(rec.content_type, RECORD_TYPE_HANDSHAKE);
    assert_eq!(rec.version(), 0x0301);
    assert_eq!(rec.length, 5);
    assert_eq!(rest, &[9, 8]);

    assert_eq!(HandshakeHeader::parse(&[1, 0, 0]), Err(Truncated));
    let (hs, rest) = HandshakeHeader::parse(&[1, 0, 1, 2, 7]).unwrap();
    assert_eq!(hs.handshake_type, HANDSHAKE_TYPE_CLIENT_HELLO);
    assert_eq!(hs.body_len, 258);
    assert_eq!(hs.total_len(), 262);
    assert_eq!(rest, &[7]);
}

#[test]
fn client_hello_view_separates_exact_and_prefix_policies_and_bounds_size() {
    let exts = sni_ext(&[(SNI_HOST_NAME, b"example.test")]);
    let body = build_hello_body(&[1, 2, 3], Some(&exts), &[]);
    let exact_msg = wrap_handshake(HANDSHAKE_TYPE_CLIENT_HELLO, &body);

    let view = ClientHelloView::parse_handshake_exact(&exact_msg).unwrap();
    assert_eq!(view.random, &[0x42; RANDOM_LEN]);
    assert_eq!(view.session_id, &[1, 2, 3]);
    assert_eq!(view.cipher_suites, &[0x13, 0x01]);
    assert_eq!(view.compression_methods, &[0]);
    assert_eq!(view.extensions().count(), 1);

    // Short 1-3 byte wrong-type handshake headers report NotClientHello before Truncated.
    assert_eq!(
        ClientHelloView::parse_handshake_exact(&[]),
        Err(ClientHelloError::Truncated)
    );
    for bad in [&[2u8][..], &[2, 0][..], &[2, 0, 0][..]] {
        assert_eq!(
            ClientHelloView::parse_handshake_exact(bad),
            Err(ClientHelloError::NotClientHello)
        );
        assert_eq!(
            ClientHelloView::parse_handshake_prefix(bad),
            Err(ClientHelloError::NotClientHello)
        );
    }
    for short in [&[1u8][..], &[1, 0][..], &[1, 0, 0][..]] {
        assert_eq!(
            ClientHelloView::parse_handshake_exact(short),
            Err(ClientHelloError::Truncated)
        );
    }

    let mut trailing_hs = exact_msg.clone();
    trailing_hs.push(0xff);
    assert_eq!(
        ClientHelloView::parse_handshake_exact(&trailing_hs),
        Err(ClientHelloError::TrailingBytes)
    );
    assert!(ClientHelloView::parse_handshake_prefix(&trailing_hs).is_ok());

    let trailing_body = build_hello_body(&[], Some(&exts), &[0xee]);
    assert_eq!(
        ClientHelloView::parse_body_exact(&trailing_body),
        Err(ClientHelloError::TrailingBytes)
    );
    let trailing_body_msg = wrap_handshake(HANDSHAKE_TYPE_CLIENT_HELLO, &trailing_body);
    assert!(ClientHelloView::parse_handshake_prefix(&trailing_body_msg).is_ok());

    let bare = wrap_handshake(
        HANDSHAKE_TYPE_CLIENT_HELLO,
        &build_hello_body(&[], None, &[]),
    );
    let empty = wrap_handshake(
        HANDSHAKE_TYPE_CLIENT_HELLO,
        &build_hello_body(&[], Some(&[]), &[]),
    );
    assert_eq!(
        ClientHelloView::parse_handshake_exact(&bare)
            .unwrap()
            .extensions()
            .count(),
        0
    );
    assert_eq!(
        ClientHelloView::parse_handshake_exact(&empty)
            .unwrap()
            .extensions()
            .count(),
        0
    );

    // Complete slice parser imposes no synthetic 64 KiB cap (network entrypoints own read quotas):
    // a valid ClientHello body > 65,536 bytes with a 65,534-byte cipher_suites list parses cleanly.
    let mut large_body = vec![3, 3];
    large_body.extend_from_slice(&[0x42; RANDOM_LEN]);
    large_body.push(0);
    large_body.extend_from_slice(&65_534u16.to_be_bytes());
    large_body.extend(std::iter::repeat_n(0x13u8, 65_534));
    large_body.extend_from_slice(&[1, 0]);
    assert!(large_body.len() > MAX_HANDSHAKE_MESSAGE);
    assert_eq!(
        ClientHelloView::parse_body_exact(&large_body)
            .unwrap()
            .cipher_suites
            .len(),
        65_534
    );
    let large_msg = wrap_handshake(HANDSHAKE_TYPE_CLIENT_HELLO, &large_body);
    assert_eq!(
        ClientHelloView::parse_handshake_exact(&large_msg)
            .unwrap()
            .cipher_suites
            .len(),
        65_534
    );
    assert_eq!(
        ClientHelloView::parse_handshake_prefix(&large_msg)
            .unwrap()
            .cipher_suites
            .len(),
        65_534
    );
    assert_eq!(
        ClientHelloView::parse_handshake_prefix(&[1, 0x02, 0x00, 0x00, 3, 3]),
        Err(ClientHelloError::Truncated)
    );
}

#[test]
fn iterators_terminate_cleanly_on_truncation() {
    let mut exts = Extensions::new(&[0, 0, 0, 5, 1, 2]);
    assert_eq!(exts.next(), Some(Err(Truncated)));
    assert_eq!(exts.next(), None);

    let mut sni = ServerNameEntries::parse_prefix(&[0, 4, 0, 0, 5, 1, 99]).unwrap();
    assert_eq!(sni.next(), Some(Err(Truncated)));
    assert_eq!(sni.next(), None);
    assert_eq!(
        ServerNameEntries::parse_exact(&[0, 0, 99]).err(),
        Some(ClientHelloError::TrailingBytes)
    );

    let mut shares = parse_key_share_entries(&[0, 5, 0, 29, 0, 4, 1]).unwrap();
    assert_eq!(shares.next(), Some(Err(Truncated)));
    assert_eq!(shares.next(), None);
}

#[test]
fn sniff_client_hello_sni_returns_early_and_checks_bounds() {
    let mut exts = sni_ext(&[(1, b"ignored"), (SNI_HOST_NAME, b"early.example")]);
    let padding = ext(0x0015, &vec![0u8; 256]);
    exts.extend_from_slice(&padding);
    let msg = wrap_handshake(
        HANDSHAKE_TYPE_CLIENT_HELLO,
        &build_hello_body(&[], Some(&exts), &[]),
    );
    let prefix_len = msg.len() - padding.len();
    assert_eq!(
        sniff_client_hello_sni(&msg[..prefix_len]),
        Ok(&b"early.example"[..])
    );

    let no_sni = wrap_handshake(
        HANDSHAKE_TYPE_CLIENT_HELLO,
        &build_hello_body(&[], Some(&padding), &[]),
    );
    assert_eq!(
        sniff_client_hello_sni(&no_sni[..no_sni.len() - 256]),
        Err(SniffClientHelloError::NoServerName)
    );

    // Malformed 2-byte SNI list followed by another extension waits for the 3-byte
    // entry header (NeedAtLeast(h + 3)) while incomplete and rejects once byte h + 3 arrives.
    let malformed_sni = ext(EXT_SERVER_NAME, &[0, 2, 0, 0]);
    let mut malformed_exts = malformed_sni;
    malformed_exts.extend_from_slice(&ext(0x0015, &[0; 8]));
    let malformed_msg = wrap_handshake(
        HANDSHAKE_TYPE_CLIENT_HELLO,
        &build_hello_body(&[], Some(&malformed_exts), &[]),
    );
    let entry_start = HANDSHAKE_HEADER_LEN + 2 + RANDOM_LEN + 1 + 4 + 2 + 2 + 4 + 2;
    for len in entry_start..entry_start + 3 {
        assert_eq!(
            sniff_client_hello_sni(&malformed_msg[..len]),
            Err(SniffClientHelloError::NeedAtLeast(entry_start + 3)),
            "at len={len}"
        );
    }
    assert_eq!(
        sniff_client_hello_sni(&malformed_msg[..entry_start + 3]),
        Err(SniffClientHelloError::NotClientHello)
    );
    assert_eq!(
        sniff_client_hello_sni(&malformed_msg),
        Err(SniffClientHelloError::NotClientHello)
    );
}
