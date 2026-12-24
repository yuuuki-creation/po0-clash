#![allow(dead_code, reason = "shared across unit and integration test targets")]

use bytes::{Bytes, BytesMut};
use shadowsocks::context::SharedContext;
use shadowsocks::crypto::CipherKind;
use shadowsocks::relay::socks5::Address as SsAddress;
use shadowsocks::relay::udprelay::crypto_io::{encrypt_client_payload, encrypt_server_payload};
use shadowsocks::relay::udprelay::options::UdpSocketControlData;

fn initialized_buf(fill: u8, payload_len: usize, identities_len: usize) -> BytesMut {
    let cap = 2048 + payload_len + identities_len * 16;
    let mut buf = BytesMut::zeroed(cap);
    if fill != 0 {
        buf.fill(fill);
    }
    buf.clear();
    buf
}

/// The crate keeps a session's cipher per thread under the address of its key, so a key that
/// lands where a freed one lay would seal with that one's cipher. A new thread holds none.
fn on_a_new_thread(seal: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        scope.spawn(seal);
    });
}

pub(crate) fn encrypt_client(
    context: &SharedContext,
    kind: CipherKind,
    key: &[u8],
    addr: &SsAddress,
    control: &UdpSocketControlData,
    identities: &[Bytes],
    payload: &[u8],
) -> Vec<u8> {
    encrypt_client_with_fill(0, context, kind, key, addr, control, identities, payload)
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors vendor encrypt_client_payload"
)]
pub(crate) fn encrypt_client_with_fill(
    fill: u8,
    context: &SharedContext,
    kind: CipherKind,
    key: &[u8],
    addr: &SsAddress,
    control: &UdpSocketControlData,
    identities: &[Bytes],
    payload: &[u8],
) -> Vec<u8> {
    let mut out = initialized_buf(fill, payload.len(), identities.len());
    on_a_new_thread(|| {
        encrypt_client_payload(
            context, kind, key, addr, control, identities, payload, &mut out,
        );
    });
    out.to_vec()
}

pub(crate) fn encrypt_server(
    context: &SharedContext,
    kind: CipherKind,
    key: &[u8],
    addr: &SsAddress,
    control: &UdpSocketControlData,
    payload: &[u8],
) -> Vec<u8> {
    encrypt_server_with_fill(0, context, kind, key, addr, control, payload)
}

pub(crate) fn encrypt_server_with_fill(
    fill: u8,
    context: &SharedContext,
    kind: CipherKind,
    key: &[u8],
    addr: &SsAddress,
    control: &UdpSocketControlData,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = initialized_buf(fill, payload.len(), 0);
    on_a_new_thread(|| {
        encrypt_server_payload(context, kind, key, addr, control, payload, &mut out);
    });
    out.to_vec()
}
