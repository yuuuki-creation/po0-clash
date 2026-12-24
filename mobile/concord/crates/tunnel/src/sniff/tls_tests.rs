use super::*;
use crate::sniff::testdata::{TLS_CLICKTALE, TLS_IP_NAME, TLS_MICROSOFT, TLS_SHORT_NAME};
use crate::sniff::testkit::{make_client_hello, make_tls_records};

#[test]
fn captured_client_hellos() {
    assert_eq!(sniff_tls(TLS_MICROSOFT).unwrap(), "c.s-microsoft.com");
    assert_eq!(sniff_tls(TLS_CLICKTALE).unwrap(), "www07.clicktale.net");
    assert_eq!(sniff_tls(TLS_SHORT_NAME).unwrap(), "dogfish");
    assert_eq!(sniff_tls(TLS_IP_NAME).unwrap(), "10.42.0.243");
}

#[test]
fn generated_client_hellos() {
    let hello = make_client_hello("example.com", 0);
    let with_trailing = [hello.clone(), vec![0x02, 0, 0, 0]].concat();
    let padded = make_client_hello("example.com", 4 * 1024);
    let padded_prefix_len = padded.len() - (4 + 4 * 1024);

    let across_records = make_tls_records(&hello, &[1, 2, 3, hello.len() / 2, hello.len() - 3]);
    assert_eq!(sniff_tls(&across_records).unwrap(), "example.com");

    let trailing = make_tls_records(&with_trailing, &[2]);
    assert_eq!(sniff_tls(&trailing).unwrap(), "example.com");

    let record = make_tls_records(&padded, &[]);
    let record = &record[..RECORD_HEADER_LEN + padded_prefix_len];
    assert_eq!(sniff_tls(record).unwrap(), "example.com");

    let fragmented = make_tls_records(&padded, &[2]);
    let fragmented = &fragmented[..2 * RECORD_HEADER_LEN + padded_prefix_len];
    assert_eq!(sniff_tls(fragmented).unwrap(), "example.com");

    let incomplete_tail = make_tls_records(&with_trailing, &[]);
    let incomplete_tail = &incomplete_tail[..RECORD_HEADER_LEN + hello.len()];
    assert_eq!(sniff_tls(incomplete_tail).unwrap(), "example.com");
}

#[test]
fn asks_for_the_exact_missing_prefix() {
    let hello = make_client_hello("example.com", 0);
    let fragmented = make_tls_records(&hello, &[2, hello.len() / 2]);
    let cases = [
        ("empty input", 0, RECORD_HEADER_LEN),
        ("one byte record header", 1, RECORD_HEADER_LEN),
        ("two byte record header", 2, RECORD_HEADER_LEN),
        ("three byte record header", 3, RECORD_HEADER_LEN),
        ("four byte record header", 4, RECORD_HEADER_LEN),
        (
            "record payload missing",
            RECORD_HEADER_LEN,
            RECORD_HEADER_LEN + 1,
        ),
        (
            "handshake type only",
            RECORD_HEADER_LEN + 1,
            RECORD_HEADER_LEN + 2,
        ),
        (
            "next record header missing",
            RECORD_HEADER_LEN + 2,
            2 * RECORD_HEADER_LEN + 2,
        ),
        (
            "final record payload incomplete",
            fragmented.len() - 1,
            fragmented.len(),
        ),
    ];
    for (name, have, need) in cases {
        assert_eq!(
            sniff_tls(&fragmented[..have]),
            Err(SniffError::NeedAtLeast(need)),
            "{name}"
        );
    }
}

#[test]
fn rejects_oversized_record_before_its_payload() {
    let input = [RECORD_TYPE_HANDSHAKE, 0x03, 0x01, 0x40, 0x01];
    assert_eq!(sniff_tls(&input), Err(SniffError::NotTls));
}

#[test]
fn rejects_another_handshake_type_before_record_completion() {
    let input = [RECORD_TYPE_HANDSHAKE, 0x03, 0x01, 0x40, 0x00, 0x02];
    assert_eq!(sniff_tls(&input), Err(SniffError::NotClientHello));
}

#[test]
fn rejects_invalid_client_hello_prefix_before_record_completion() {
    let mut hello = vec![0u8; 39];
    hello[0] = HANDSHAKE_TYPE_CLIENT_HELLO;
    hello[2] = 0x03;
    hello[3] = 0xe8;
    hello[38] = 33;
    let mut input = vec![RECORD_TYPE_HANDSHAKE, 0x03, 0x01, 0x03, 0xec];
    input.extend_from_slice(&hello);
    assert_eq!(sniff_tls(&input), Err(SniffError::NotClientHello));
}

#[test]
fn rejects_absent_server_name_before_final_extension_payload() {
    let padding_len = 4 * 1024;
    let hello = make_client_hello("", padding_len);
    let mut input = make_tls_records(&hello, &[]);
    input.truncate(RECORD_HEADER_LEN + hello.len() - padding_len);
    assert_eq!(sniff_tls(&input), Err(SniffError::NotTls));
}

#[test]
fn rejects_trailing_dot_and_zero_length_records() {
    let hello = make_client_hello("example.com.", 0);
    let records = make_tls_records(&hello, &[]);
    assert_eq!(sniff_tls(&records), Err(SniffError::NotClientHello));
    assert_eq!(
        sniff_tls(&[RECORD_TYPE_HANDSHAKE, 3, 1, 0, 0]),
        Err(SniffError::NotClientHello)
    );
    assert_eq!(sniff_tls(&[0x17, 3, 3, 0, 1, 0]), Err(SniffError::NotTls));
}

#[test]
fn every_prefix_of_a_captured_hello_is_decided_without_panic() {
    for hello in [TLS_MICROSOFT, TLS_CLICKTALE, TLS_SHORT_NAME, TLS_IP_NAME] {
        for end in 0..=hello.len() {
            let result = sniff_tls(&hello[..end]);
            if let Err(SniffError::NeedAtLeast(length)) = result {
                assert!(length > end, "a need must go beyond the {end} bytes held");
            }
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let hello = make_client_hello("example.com", 64);
    for round in 0..4000 {
        let len = (next() % 300) as usize;
        let mut data: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if round % 2 == 0 {
            let mut shaped = make_tls_records(&hello, &[round % 7, 40]);
            for _ in 0..(next() % 6) {
                let at = (next() as usize) % shaped.len();
                shaped[at] = next() as u8;
            }
            shaped.truncate((next() as usize) % (shaped.len() + 1));
            data = shaped;
        }
        let _ = sniff_tls(&data);
        let _ = read_client_hello(&data);
    }
}

#[test]
fn read_client_hello_locks_prefix_jumps_and_boundary_errors() {
    assert_eq!(read_client_hello(&[]), Err(SniffError::NeedAtLeast(1)));
    assert_eq!(read_client_hello(&[0x02]), Err(SniffError::NotClientHello));
    assert_eq!(
        read_client_hello(&[HANDSHAKE_TYPE_CLIENT_HELLO, 0]),
        Err(SniffError::NeedAtLeast(HANDSHAKE_HEADER_LEN))
    );

    // 4-byte header with body_len >= 35 jumps directly to NeedAtLeast(39).
    assert_eq!(
        read_client_hello(&[HANDSHAKE_TYPE_CLIENT_HELLO, 0, 0, 80]),
        Err(SniffError::NeedAtLeast(HANDSHAKE_HEADER_LEN + 2 + 32 + 1))
    );

    // Odd cipher_suite_len rejected immediately before cipher suite bytes arrive.
    let mut odd_suites = vec![0u8; 41];
    odd_suites[0] = HANDSHAKE_TYPE_CLIENT_HELLO;
    odd_suites[3] = 80;
    odd_suites[38] = 0; // session_id_len
    odd_suites[39] = 0;
    odd_suites[40] = 3; // odd cipher_suite_len
    assert_eq!(
        read_client_hello(&odd_suites),
        Err(SniffError::NotClientHello)
    );

    // ClientHello without extensions block -> NotClientHello.
    let mut no_exts = vec![HANDSHAKE_TYPE_CLIENT_HELLO, 0, 0, 41, 3, 3];
    no_exts.extend_from_slice(&[0u8; 32]);
    no_exts.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
    assert_eq!(no_exts.len(), 4 + 41);
    assert_eq!(read_client_hello(&no_exts), Err(SniffError::NotClientHello));

    // Empty HOST_NAME entry returns Ok("") (QUIC sniffer maps empty to Ok(None)).
    let mut empty_sni_body = vec![3, 3];
    empty_sni_body.extend_from_slice(&[0u8; 32]);
    empty_sni_body.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
    // extensions_len = 9; SNI ext (kind 0, len 5): names_len 3, type 0, name_len 0
    empty_sni_body.extend_from_slice(&[0, 9, 0, 0, 0, 5, 0, 3, 0, 0, 0]);
    let mut empty_sni = vec![
        HANDSHAKE_TYPE_CLIENT_HELLO,
        0,
        0,
        u8::try_from(empty_sni_body.len()).unwrap(),
    ];
    empty_sni.extend_from_slice(&empty_sni_body);
    assert_eq!(read_client_hello(&empty_sni), Ok(String::new()));
}

#[test]
fn byte_by_byte_feed_requests_exact_thresholds_and_resolves_at_sni_end() {
    let host = "stream.example.test";
    let padding_len = 256;
    let hello = make_client_hello(host, padding_len);
    // Exact field boundaries inside `make_client_hello("stream.example.test", 256)`:
    // 1 (type), 4 (handshake hdr), 39 (ver+rand+sid_len), 41 (suites_len), 43 (suites),
    // 44 (comp_len), 45 (comp), 47 (exts_len), 51 (SNI ext hdr), 53 (SNI list_len),
    // 56 (SNI entry hdr), 75 (SNI host bytes).
    let hello_thresholds: &[usize] = &[1, 4, 39, 41, 43, 44, 45, 47, 51, 53, 56, 56 + host.len()];
    let sni_done_in_hello = *hello_thresholds.last().unwrap();
    assert_eq!(sni_done_in_hello, hello.len() - (4 + padding_len));
    let expected_hello_need =
        |have: usize| -> Option<usize> { hello_thresholds.iter().copied().find(|&t| t > have) };

    // 1. Raw ClientHello prefix (QUIC CRYPTO stream path): exact per-byte NeedAtLeast / Ok.
    for len in 0..=hello.len() {
        let expected = match expected_hello_need(len) {
            Some(need) => Err(SniffError::NeedAtLeast(need)),
            None => Ok(host.to_owned()),
        };
        assert_eq!(
            read_client_hello(&hello[..len]),
            expected,
            "hello len={len}"
        );
    }

    // 2. Multi-record fragmented TLS wire stream: exact per-byte NeedAtLeast / first Ok offset.
    let cuts = [1, 3, 19, 45, sni_done_in_hello - 2];
    let wire = make_tls_records(&hello, &cuts);
    // Record spans: (wire_start, payload_start, wire_end, hello_start).
    let mut spans = Vec::new();
    let mut wire_pos = 0usize;
    let mut hello_pos = 0usize;
    for &hello_end in cuts.iter().chain(std::iter::once(&hello.len())) {
        let payload_len = hello_end - hello_pos;
        let payload_start = wire_pos + RECORD_HEADER_LEN;
        let wire_end = payload_start + payload_len;
        spans.push((wire_pos, payload_start, wire_end, hello_pos));
        wire_pos = wire_end;
        hello_pos = hello_end;
    }
    let exact_first_ok_wire = spans[5].1 + (sni_done_in_hello - spans[5].3);
    assert_eq!(exact_first_ok_wire, 105);

    for len in 0..=wire.len() {
        let expected = if len >= exact_first_ok_wire {
            Ok(host.to_owned())
        } else {
            let &(rec_start, payload_start, rec_end, rec_hello_start) =
                spans.iter().find(|&&(_, _, end, _)| len < end).unwrap();
            if len < payload_start {
                Err(SniffError::NeedAtLeast(rec_start + RECORD_HEADER_LEN))
            } else {
                let hello_have = rec_hello_start + (len - payload_start);
                let hello_need = expected_hello_need(hello_have).unwrap();
                let missing = (hello_need - hello_have).min(rec_end - len);
                Err(SniffError::NeedAtLeast(len + missing))
            }
        };
        assert_eq!(sniff_tls(&wire[..len]), expected, "wire len={len}");
    }

    // 3. Malformed 2-byte SNI list followed by another extension:
    // waits for 3-byte SNI entry header while incomplete, then rejects at byte h + 3.
    let mut bad_exts = vec![0, 0, 0, 4, 0, 2, 0, 0];
    bad_exts.extend_from_slice(&[0, 0x15, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mut bad_body = vec![3, 3];
    bad_body.extend_from_slice(&[0u8; 32]);
    bad_body.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
    bad_body.extend_from_slice(&u16::try_from(bad_exts.len()).unwrap().to_be_bytes());
    bad_body.extend_from_slice(&bad_exts);
    let mut bad_hello = vec![
        HANDSHAKE_TYPE_CLIENT_HELLO,
        0,
        0,
        u8::try_from(bad_body.len()).unwrap(),
    ];
    bad_hello.extend_from_slice(&bad_body);

    let bad_thresholds: &[usize] = &[1, 4, 39, 41, 43, 44, 45, 47, 51, 53, 56];
    for len in 0..=bad_hello.len() {
        let expected = match bad_thresholds.iter().copied().find(|&t| t > len) {
            Some(need) => Err(SniffError::NeedAtLeast(need)),
            None => Err(SniffError::NotClientHello),
        };
        assert_eq!(
            read_client_hello(&bad_hello[..len]),
            expected,
            "malformed sni hello len={len}"
        );
    }
    let bad_wire = make_tls_records(&bad_hello, &[]);
    for len in 0..=bad_wire.len() {
        let expected = if len < RECORD_HEADER_LEN {
            Err(SniffError::NeedAtLeast(RECORD_HEADER_LEN))
        } else {
            let have = len - RECORD_HEADER_LEN;
            match bad_thresholds.iter().copied().find(|&t| t > have) {
                Some(need) => Err(SniffError::NeedAtLeast(RECORD_HEADER_LEN + need)),
                None => Err(SniffError::NotClientHello),
            }
        };
        assert_eq!(
            sniff_tls(&bad_wire[..len]),
            expected,
            "malformed sni wire len={len}"
        );
    }
}
