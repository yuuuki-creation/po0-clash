use super::*;

#[test]
fn one_chunked_frames_a_body_of_unknown_length_and_two_do_not() {
    let mut given = HeaderMap::new();
    let chunked = http::HeaderValue::from_static("chunked");
    given.append("transfer-encoding", chunked.clone());
    let seen = HeaderMap::new();
    assert!(!ambiguous_framing(&given, &seen, None));
    given.append("transfer-encoding", chunked);
    assert!(ambiguous_framing(&given, &seen, None));
}
