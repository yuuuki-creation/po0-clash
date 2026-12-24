//! Wire-level RFC regression tests for vendored `quinn-proto` patches.
//!
//! Uses a plaintext mock `crypto::Session` so arbitrary valid or malformed QUIC frames can be
//! injected directly into a real `quinn_proto::Endpoint` + `Connection` state machine.

use std::any::Any;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use quinn_proto::coding::Codec;
use quinn_proto::crypto::{
    self, CryptoError, ExportKeyingMaterialError, HeaderKey, KeyPair, Keys, PacketKey,
    UnsupportedVersion,
};
use quinn_proto::transport_parameters::{Error as TransportParamError, TransportParameters};
use quinn_proto::{
    ClientConfig, ConnectError, Connection, ConnectionError, ConnectionHandle, ConnectionId,
    DatagramEvent, Dir, EcnCodepoint, Endpoint, EndpointConfig, Event,
    FixedLengthConnectionIdParser, PacketDecodeError, PartialDecode, SendDatagramError,
    ServerConfig, Side, StreamId, TransportConfig, TransportError, TransportErrorCode, VarInt,
};

fn put_var<B: BufMut>(buf: &mut B, v: u64) {
    VarInt::from_u64(v).unwrap().encode(buf);
}

fn take_var<B: Buf>(buf: &mut B) -> Result<u64, quinn_proto::coding::UnexpectedEnd> {
    VarInt::decode(buf).map(VarInt::into_inner)
}

const TAG_LEN: usize = 16;
const QUIC_V1: u32 = 1;
const CID_LEN: usize = 8;

struct NoopHeaderKey;

impl HeaderKey for NoopHeaderKey {
    fn decrypt(&self, _pn_offset: usize, _packet: &mut [u8]) {}
    fn encrypt(&self, _pn_offset: usize, _packet: &mut [u8]) {}
    fn sample_size(&self) -> usize {
        16
    }
}

struct NoopPacketKey;

impl PacketKey for NoopPacketKey {
    fn encrypt(&self, _packet: u64, buf: &mut [u8], header_len: usize) {
        let tag_start = buf.len() - TAG_LEN;
        assert!(tag_start >= header_len);
        buf[tag_start..].fill(0xAA);
    }

    fn decrypt(
        &self,
        _packet: u64,
        _header: &[u8],
        payload: &mut BytesMut,
    ) -> Result<(), CryptoError> {
        if payload.len() < TAG_LEN {
            return Err(CryptoError);
        }
        payload.truncate(payload.len() - TAG_LEN);
        Ok(())
    }

    fn tag_len(&self) -> usize {
        TAG_LEN
    }

    fn confidentiality_limit(&self) -> u64 {
        u64::MAX
    }

    fn integrity_limit(&self) -> u64 {
        u64::MAX
    }
}

fn noop_keys() -> Keys {
    Keys {
        header: KeyPair {
            local: Box::new(NoopHeaderKey),
            remote: Box::new(NoopHeaderKey),
        },
        packet: KeyPair {
            local: Box::new(NoopPacketKey),
            remote: Box::new(NoopPacketKey),
        },
    }
}

struct MockClientCrypto {
    enable_0rtt: bool,
    captured_peer_tp: Arc<Mutex<Option<Vec<u8>>>>,
}

impl crypto::ClientConfig for MockClientCrypto {
    fn start_session(
        self: Arc<Self>,
        _version: u32,
        _server_name: &str,
        params: &TransportParameters,
    ) -> Result<Box<dyn crypto::Session>, ConnectError> {
        Ok(Box::new(MockSession {
            side: Side::Client,
            local_params: *params,
            peer_params: if self.enable_0rtt {
                Some(
                    TransportParameters::read(Side::Client, &mut remembered_params().as_slice())
                        .unwrap(),
                )
            } else {
                None
            },
            captured_peer_tp: Some(Arc::clone(&self.captured_peer_tp)),
            enable_0rtt: self.enable_0rtt,
            stage: 0,
            got_sh: false,
            got_sf: false,
            handshaking: true,
            handshake_data_ready: false,
        }))
    }
}

struct MockServerCrypto {
    enable_0rtt: bool,
}

impl crypto::ServerConfig for MockServerCrypto {
    fn initial_keys(
        &self,
        _version: u32,
        _dst_cid: &ConnectionId,
    ) -> Result<Keys, UnsupportedVersion> {
        Ok(noop_keys())
    }

    fn retry_tag(&self, _version: u32, _orig_dst_cid: &ConnectionId, _packet: &[u8]) -> [u8; 16] {
        [0; 16]
    }

    fn start_session(
        self: Arc<Self>,
        _version: u32,
        params: &TransportParameters,
    ) -> Box<dyn crypto::Session> {
        Box::new(MockSession {
            side: Side::Server,
            local_params: *params,
            peer_params: None,
            captured_peer_tp: None,
            enable_0rtt: self.enable_0rtt,
            stage: 0,
            got_sh: false,
            got_sf: false,
            handshaking: true,
            handshake_data_ready: false,
        })
    }
}

/// The limits a mock 0-RTT client remembers: room for a unidirectional stream.
fn remembered_params() -> Vec<u8> {
    let mut params = Vec::new();
    // initial_max_data, initial_max_stream_data_uni, initial_max_streams_uni
    for (id, value) in [(0x04, 65536), (0x07, 65536), (0x09, 8)] {
        let mut encoded = Vec::new();
        put_var(&mut encoded, value);
        put_var(&mut params, id);
        put_var(&mut params, encoded.len() as u64);
        params.extend_from_slice(&encoded);
    }
    params
}

struct MockSession {
    side: Side,
    local_params: TransportParameters,
    peer_params: Option<TransportParameters>,
    captured_peer_tp: Option<Arc<Mutex<Option<Vec<u8>>>>>,
    enable_0rtt: bool,
    stage: u8,
    got_sh: bool,
    got_sf: bool,
    handshaking: bool,
    handshake_data_ready: bool,
}

impl crypto::Session for MockSession {
    fn initial_keys(&self, _dst_cid: &ConnectionId, _side: Side) -> Keys {
        noop_keys()
    }

    fn handshake_data(&self) -> Option<Box<dyn Any>> {
        self.handshake_data_ready
            .then(|| Box::new(()) as Box<dyn Any>)
    }

    fn peer_identity(&self) -> Option<Box<dyn Any>> {
        None
    }

    fn early_crypto(&self) -> Option<(Box<dyn HeaderKey>, Box<dyn PacketKey>)> {
        self.enable_0rtt.then(|| {
            (
                Box::new(NoopHeaderKey) as Box<dyn HeaderKey>,
                Box::new(NoopPacketKey) as Box<dyn PacketKey>,
            )
        })
    }

    fn early_data_accepted(&self) -> Option<bool> {
        Some(self.enable_0rtt)
    }

    fn is_handshaking(&self) -> bool {
        self.handshaking
    }

    fn read_handshake(&mut self, buf: &[u8]) -> Result<bool, TransportError> {
        let mut cur = buf;
        let mut newly_ready = false;
        while !cur.is_empty() {
            match self.side {
                Side::Server => match cur[0] {
                    1 => {
                        cur = &cur[1..];
                        let len = u16::from_be_bytes([cur[0], cur[1]]) as usize;
                        cur = &cur[2..];
                        let raw_tp = &cur[..len];
                        if let Some(slot) = &self.captured_peer_tp {
                            *concord_common::sync::lock(slot) = Some(raw_tp.to_vec());
                        }
                        let mut slice = raw_tp;
                        let params =
                            TransportParameters::read(Side::Server, &mut slice).map_err(|_| {
                                TransportError::from(TransportErrorCode::TRANSPORT_PARAMETER_ERROR)
                            })?;
                        cur = &cur[len..];
                        self.peer_params = Some(params);
                        if !self.handshake_data_ready {
                            self.handshake_data_ready = true;
                            newly_ready = true;
                        }
                    }
                    3 => {
                        cur = &cur[1..];
                        self.handshaking = false;
                    }
                    _ => return Err(TransportError::from(TransportErrorCode::PROTOCOL_VIOLATION)),
                },
                Side::Client => match cur[0] {
                    2 => {
                        cur = &cur[1..];
                        let len = u16::from_be_bytes([cur[0], cur[1]]) as usize;
                        cur = &cur[2..];
                        let raw_tp = &cur[..len];
                        if let Some(slot) = &self.captured_peer_tp {
                            *concord_common::sync::lock(slot) = Some(raw_tp.to_vec());
                        }
                        let mut slice = raw_tp;
                        let params =
                            TransportParameters::read(Side::Client, &mut slice).map_err(|_| {
                                TransportError::from(TransportErrorCode::TRANSPORT_PARAMETER_ERROR)
                            })?;
                        cur = &cur[len..];
                        self.peer_params = Some(params);
                        self.got_sh = true;
                        if !self.handshake_data_ready {
                            self.handshake_data_ready = true;
                            newly_ready = true;
                        }
                    }
                    4 => {
                        cur = &cur[1..];
                        self.got_sf = true;
                    }
                    _ => return Err(TransportError::from(TransportErrorCode::PROTOCOL_VIOLATION)),
                },
            }
        }
        Ok(newly_ready)
    }

    fn transport_parameters(&self) -> Result<Option<TransportParameters>, TransportError> {
        Ok(self.peer_params)
    }

    fn write_handshake(&mut self, buf: &mut Vec<u8>) -> Option<Keys> {
        match self.side {
            Side::Client => match self.stage {
                0 => {
                    self.stage = 1;
                    let mut tp = Vec::new();
                    self.local_params.write(&mut tp);
                    buf.push(1);
                    buf.extend_from_slice(&(tp.len() as u16).to_be_bytes());
                    buf.extend_from_slice(&tp);
                    None
                }
                1 if self.got_sh => {
                    self.stage = 2;
                    Some(noop_keys())
                }
                2 if self.got_sf => {
                    self.stage = 3;
                    buf.push(3);
                    self.handshaking = false;
                    Some(noop_keys())
                }
                _ => None,
            },
            Side::Server => match self.stage {
                0 if self.peer_params.is_some() => {
                    self.stage = 1;
                    let mut tp = Vec::new();
                    self.local_params.write(&mut tp);
                    buf.push(2);
                    buf.extend_from_slice(&(tp.len() as u16).to_be_bytes());
                    buf.extend_from_slice(&tp);
                    Some(noop_keys())
                }
                1 => {
                    self.stage = 2;
                    buf.push(4);
                    Some(noop_keys())
                }
                _ => None,
            },
        }
    }

    fn next_1rtt_keys(&mut self) -> Option<KeyPair<Box<dyn PacketKey>>> {
        Some(KeyPair {
            local: Box::new(NoopPacketKey),
            remote: Box::new(NoopPacketKey),
        })
    }

    fn is_valid_retry(
        &self,
        _orig_dst_cid: &ConnectionId,
        _header: &[u8],
        _payload: &[u8],
    ) -> bool {
        true
    }

    fn export_keying_material(
        &self,
        output: &mut [u8],
        _label: &[u8],
        _context: &[u8],
    ) -> Result<(), ExportKeyingMaterialError> {
        output.fill(0);
        Ok(())
    }
}

struct Peer {
    endpoint: Endpoint,
    conn: Option<Connection>,
    handle: Option<ConnectionHandle>,
    addr: SocketAddr,
    inbound: VecDeque<(Instant, SocketAddr, Bytes)>,
}

impl Peer {
    fn conn(&mut self) -> &mut Connection {
        self.conn.as_mut().unwrap()
    }

    fn deliver(&mut self, now: Instant, from: SocketAddr, data: Bytes) {
        let mut resp = Vec::new();
        match self.endpoint.handle(
            now,
            from,
            None,
            None::<EcnCodepoint>,
            BytesMut::from(data.as_ref()),
            &mut resp,
        ) {
            Some(DatagramEvent::NewConnection(incoming)) => {
                let (h, c) = self
                    .endpoint
                    .accept(incoming, now, &mut resp, None)
                    .unwrap();
                self.handle = Some(h);
                self.conn = Some(c);
            }
            Some(DatagramEvent::ConnectionEvent(_, ev)) => self.conn().handle_event(ev),
            Some(DatagramEvent::Response(_)) => panic!("unexpected stateless response"),
            None => {}
        }
        self.drain_endpoint_events();
    }

    fn drain_endpoint_events(&mut self) {
        let Some(conn) = &mut self.conn else {
            return;
        };
        let handle = self.handle.unwrap();
        while let Some(ev) = conn.poll_endpoint_events() {
            if let Some(cev) = self.endpoint.handle_event(handle, ev) {
                conn.handle_event(cev);
            }
        }
    }

    fn emit(&mut self, now: Instant) -> Vec<(SocketAddr, Bytes)> {
        let Some(conn) = &mut self.conn else {
            return Vec::new();
        };
        if conn.poll_timeout().is_some_and(|t| t <= now) {
            conn.handle_timeout(now);
        }
        self.drain_endpoint_events();
        let conn = self.conn.as_mut().unwrap();
        let mut out = Vec::new();
        let mut buf = Vec::new();
        for _ in 0..64 {
            let Some(tx) = conn.poll_transmit(now, 1, &mut buf) else {
                break;
            };
            out.push((tx.destination, Bytes::copy_from_slice(&buf[..tx.size])));
            buf.clear();
        }
        self.drain_endpoint_events();
        out
    }

    fn poll_close_error(&mut self) -> Option<ConnectionError> {
        let conn = self.conn.as_mut()?;
        while let Some(ev) = conn.poll() {
            if let Event::ConnectionLost { reason } = ev {
                return Some(reason);
            }
        }
        None
    }
}

struct WirePair {
    client: Peer,
    server: Peer,
    captured_server_tp: Arc<Mutex<Option<Vec<u8>>>>,
    now: Instant,
    latency: Duration,
    next_injected_pn: u64,
}

impl WirePair {
    fn new(enable_0rtt: bool, latency: Duration) -> Self {
        Self::with_server_max_datagram_frame(enable_0rtt, latency, None)
    }

    fn with_server_max_datagram_frame(
        enable_0rtt: bool,
        latency: Duration,
        max_datagram_frame: Option<u64>,
    ) -> Self {
        let mut server_transport = TransportConfig::default();
        server_transport
            .max_idle_timeout(None)
            .mtu_discovery_config(None)
            .initial_rtt(Duration::from_millis(100))
            .datagram_receive_buffer_size(Some(65536));
        if let Some(frame) = max_datagram_frame {
            server_transport.max_datagram_frame_size(VarInt::from_u64(frame).unwrap());
        }
        Self::with_server_transport(enable_0rtt, latency, Arc::new(server_transport))
    }

    fn with_server_transport(
        enable_0rtt: bool,
        latency: Duration,
        server_transport: Arc<TransportConfig>,
    ) -> Self {
        let mut client_transport = TransportConfig::default();
        client_transport
            .max_idle_timeout(None)
            .mtu_discovery_config(None)
            .initial_rtt(Duration::from_millis(100))
            .datagram_receive_buffer_size(Some(65536));

        let captured_server_tp = Arc::new(Mutex::new(None));
        let mut server_cfg = ServerConfig::with_crypto(Arc::new(MockServerCrypto { enable_0rtt }));
        server_cfg.transport_config(server_transport);
        let mut client_cfg = ClientConfig::new(Arc::new(MockClientCrypto {
            enable_0rtt,
            captured_peer_tp: Arc::clone(&captured_server_tp),
        }));
        client_cfg.transport_config(Arc::new(client_transport));

        let mut client_ep = Endpoint::new(Arc::new(EndpointConfig::default()), None, false, None);
        let server_ep = Endpoint::new(
            Arc::new(EndpointConfig::default()),
            Some(Arc::new(server_cfg)),
            false,
            None,
        );

        let now = Instant::now();
        let client_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 40001));
        let server_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 40002));
        let (handle, conn) = client_ep
            .connect(now, client_cfg, server_addr, "localhost")
            .unwrap();

        Self {
            client: Peer {
                endpoint: client_ep,
                conn: Some(conn),
                handle: Some(handle),
                addr: client_addr,
                inbound: VecDeque::new(),
            },
            server: Peer {
                endpoint: server_ep,
                conn: None,
                handle: None,
                addr: server_addr,
                inbound: VecDeque::new(),
            },
            captured_server_tp,
            now,
            latency,
            next_injected_pn: 100,
        }
    }

    /// Reads the `max_datagram_frame_size` (0x20) transport parameter decoded by the client.
    fn server_advertised_max_datagram_frame(&self) -> Option<u64> {
        let raw = concord_common::sync::lock(&self.captured_server_tp).clone()?;
        let mut cur = raw.as_slice();
        while !cur.is_empty() {
            let id = take_var(&mut cur).unwrap();
            let len = take_var(&mut cur).unwrap() as usize;
            let (mut val, rest) = cur.split_at(len);
            cur = rest;
            if id == 0x20 {
                let decoded = take_var(&mut val).unwrap();
                assert!(val.is_empty());
                return Some(decoded);
            }
        }
        None
    }

    /// Observe the server's active CID (seq 0) and any NEW_CONNECTION_ID CIDs issued to client.
    fn connect_and_capture_server_cids(&mut self) -> Vec<(u64, ConnectionId)> {
        let mut cids: Vec<(u64, ConnectionId)> = Vec::new();
        for _ in 0..64 {
            let mut progressed = false;
            for (_, pkt) in self.client.emit(self.now) {
                self.server
                    .inbound
                    .push_back((self.now + self.latency, self.client.addr, pkt));
                progressed = true;
            }
            for (_, pkt) in self.server.emit(self.now) {
                Self::extract_server_cids(&pkt, &mut cids);
                self.client
                    .inbound
                    .push_back((self.now + self.latency, self.server.addr, pkt));
                progressed = true;
            }
            let next_c = self.client.inbound.front().map(|x| x.0);
            let next_s = self.server.inbound.front().map(|x| x.0);
            let next = match (next_c, next_s) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let Some(t) = next else {
                if !progressed {
                    break;
                }
                continue;
            };
            self.now = self.now.max(t);
            while self.client.inbound.front().is_some_and(|x| x.0 <= self.now) {
                let (_, from, pkt) = self.client.inbound.pop_front().unwrap();
                self.client.deliver(self.now, from, pkt);
            }
            while self.server.inbound.front().is_some_and(|x| x.0 <= self.now) {
                let (_, from, pkt) = self.server.inbound.pop_front().unwrap();
                self.server.deliver(self.now, from, pkt);
            }
        }
        assert!(!self.client.conn().is_handshaking());
        assert!(!self.server.conn().is_handshaking());
        cids
    }

    fn extract_server_cids(datagram: &[u8], out: &mut Vec<(u64, ConnectionId)>) {
        let mut rest = Some(BytesMut::from(datagram));
        let parser = FixedLengthConnectionIdParser::new(CID_LEN);
        while let Some(buf) = rest {
            let Ok((pd, next)) = PartialDecode::new(buf.clone(), &parser, &[QUIC_V1], true) else {
                break;
            };
            rest = next;
            let raw = buf.as_ref();
            if raw[0] & 0x80 != 0 {
                // Long header: byte 0, 4-byte ver, 1-byte dcid len, dcid, 1-byte scid len, scid
                let dcid_len = raw[5] as usize;
                let scid_off = 6 + dcid_len;
                let scid_len = raw[scid_off] as usize;
                let scid = ConnectionId::new(&raw[scid_off + 1..scid_off + 1 + scid_len]);
                if !out.iter().any(|(s, _)| *s == 0) {
                    out.push((0, scid));
                }
            } else {
                // Short header: 1-byte flags, CID_LEN dst_cid, PN, frames, TAG_LEN tag
                let pn_len = (raw[0] & 0x03) as usize + 1;
                let frames_start = 1 + CID_LEN + pn_len;
                let frames_end = raw.len().saturating_sub(TAG_LEN);
                if frames_start < frames_end {
                    scan_new_cids(&raw[frames_start..frames_end], out);
                }
            }
            let _ = pd;
        }
    }

    fn build_1rtt(&mut self, dst_cid: &ConnectionId, frames: &[u8]) -> Bytes {
        let pn = self.next_injected_pn;
        self.next_injected_pn += 1;
        let pad = 4usize.saturating_sub(frames.len());
        let mut pkt = Vec::with_capacity(1 + dst_cid.len() + 2 + frames.len() + pad + TAG_LEN);
        // Short header, fixed bit, 2-byte PN (0x01)
        pkt.push(0x41);
        pkt.extend_from_slice(dst_cid);
        pkt.extend_from_slice(&(pn as u16).to_be_bytes());
        pkt.extend_from_slice(frames);
        pkt.resize(pkt.len() + pad, 0x00);
        pkt.resize(pkt.len() + TAG_LEN, 0xAA);
        Bytes::from(pkt)
    }

    fn build_0rtt(
        &mut self,
        dst_cid: &ConnectionId,
        src_cid: &ConnectionId,
        frames: &[u8],
    ) -> Bytes {
        let pn = self.next_injected_pn;
        self.next_injected_pn += 1;
        let pad = 4usize.saturating_sub(frames.len());
        let mut pkt = Vec::new();
        // Long header, fixed bit, 0-RTT (0x1 << 4), 2-byte PN (0x01) -> 0xD1
        pkt.push(0xD1);
        pkt.extend_from_slice(&QUIC_V1.to_be_bytes());
        pkt.push(dst_cid.len() as u8);
        pkt.extend_from_slice(dst_cid);
        pkt.push(src_cid.len() as u8);
        pkt.extend_from_slice(src_cid);
        let payload_len = 2 + frames.len() + pad + TAG_LEN;
        put_var(&mut pkt, payload_len as u64);
        pkt.extend_from_slice(&(pn as u16).to_be_bytes());
        pkt.extend_from_slice(frames);
        pkt.resize(pkt.len() + pad, 0x00);
        pkt.resize(pkt.len() + TAG_LEN, 0xAA);
        Bytes::from(pkt)
    }
}

/// Minimal frame scanner for finding `NEW_CONNECTION_ID` frames in plaintext 1-RTT packets.
fn scan_new_cids(mut slice: &[u8], out: &mut Vec<(u64, ConnectionId)>) {
    while !slice.is_empty() {
        let Ok(ty) = take_var(&mut slice) else {
            return;
        };
        match ty {
            0x00 => {} // PADDING
            0x01 => {} // PING
            0x02 | 0x03 => {
                // ACK / ACK_ECN
                let _ = take_var(&mut slice);
                let _ = take_var(&mut slice);
                let Ok(count) = take_var(&mut slice) else {
                    return;
                };
                let _ = take_var(&mut slice);
                for _ in 0..count {
                    let _ = take_var(&mut slice);
                    let _ = take_var(&mut slice);
                }
                if ty == 0x03 {
                    let _ = take_var(&mut slice);
                    let _ = take_var(&mut slice);
                    let _ = take_var(&mut slice);
                }
            }
            0x18 => {
                let Ok(seq) = take_var(&mut slice) else {
                    return;
                };
                let Ok(_retire) = take_var(&mut slice) else {
                    return;
                };
                if slice.is_empty() {
                    return;
                }
                let len = slice[0] as usize;
                slice = &slice[1..];
                if slice.len() < len + 16 {
                    return;
                }
                let cid = ConnectionId::new(&slice[..len]);
                slice = &slice[len + 16..];
                if !out.iter().any(|(s, _)| *s == seq) {
                    out.push((seq, cid));
                }
            }
            0x1e => {} // HANDSHAKE_DONE
            0xaf => {
                // ACK_FREQUENCY
                let _ = take_var(&mut slice);
                let _ = take_var(&mut slice);
                let _ = take_var(&mut slice);
                let _ = take_var(&mut slice);
            }
            _ => return,
        }
    }
}

/// Extract the 8-byte token of the first `PATH_CHALLENGE` frame in a plaintext 1-RTT packet.
fn extract_path_challenge(datagram: &[u8]) -> Option<u64> {
    if datagram.is_empty() || datagram[0] & 0x80 != 0 {
        return None;
    }
    let pn_len = (datagram[0] & 0x03) as usize + 1;
    let start = 1 + CID_LEN + pn_len;
    let end = datagram.len().checked_sub(TAG_LEN)?;
    let mut slice = &datagram[start..end];
    while !slice.is_empty() {
        let ty = take_var(&mut slice).ok()?;
        match ty {
            0x00 | 0x01 | 0x1e | 0x1f => {}
            0x02 | 0x03 => {
                let _ = take_var(&mut slice).ok()?;
                let _ = take_var(&mut slice).ok()?;
                let count = take_var(&mut slice).ok()?;
                let _ = take_var(&mut slice).ok()?;
                for _ in 0..count {
                    let _ = take_var(&mut slice).ok()?;
                    let _ = take_var(&mut slice).ok()?;
                }
                if ty == 0x03 {
                    let _ = take_var(&mut slice).ok()?;
                    let _ = take_var(&mut slice).ok()?;
                    let _ = take_var(&mut slice).ok()?;
                }
            }
            0x1a => {
                if slice.len() < 8 {
                    return None;
                }
                let tok = u64::from_be_bytes(slice[..8].try_into().ok()?);
                return Some(tok);
            }
            0x1b => {
                if slice.len() < 8 {
                    return None;
                }
                slice = &slice[8..];
            }
            0x18 => {
                let _ = take_var(&mut slice).ok()?;
                let _ = take_var(&mut slice).ok()?;
                let len = *slice.first()? as usize;
                slice = slice.get(1 + len + 16..)?;
            }
            0x19 => {
                let _ = take_var(&mut slice).ok()?;
            }
            _ => return None,
        }
    }
    None
}

fn encode_stream_frame(stream_id: u64, offset: u64, data: &[u8], fin: bool) -> Vec<u8> {
    // 0x08 | OFF(0x04) | LEN(0x02) | FIN(0x01 if fin)
    let ty = 0x08 | 0x04 | 0x02 | u8::from(fin);
    let mut out = Vec::new();
    out.push(ty);
    put_var(&mut out, stream_id);
    put_var(&mut out, offset);
    put_var(&mut out, data.len() as u64);
    out.extend_from_slice(data);
    out
}

fn encode_reset_stream_frame(stream_id: u64, error_code: u64, final_size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0x04);
    put_var(&mut out, stream_id);
    put_var(&mut out, error_code);
    put_var(&mut out, final_size);
    out
}

fn assert_transport_error(err: Option<ConnectionError>, expected: TransportErrorCode) {
    match err {
        Some(ConnectionError::TransportError(te)) => assert_eq!(te.code, expected, "error: {te}"),
        other => panic!("expected TransportError({expected:?}), got {other:?}"),
    }
}

/// A shorter initial FIN after already receiving higher stream offsets must fail with
/// FINAL_SIZE_ERROR (matching RESET_STREAM), both on open and stopped streams.
#[test]
fn shorter_initial_fin_and_reset_return_final_size_error() {
    for (use_reset, stop_first) in [(false, false), (false, true), (true, false)] {
        let mut pair = WirePair::new(false, Duration::from_millis(10));
        let cids = pair.connect_and_capture_server_cids();
        let server_cid = cids[0].1;

        // Client opens uni stream 2 (initiator=Client, Dir::Uni, index=0 => id=2) and sends 2 bytes.
        let stream_id = u64::from(StreamId::new(Side::Client, Dir::Uni, 0));
        let pkt1 = pair.build_1rtt(
            &server_cid,
            &encode_stream_frame(stream_id, 0, b"ab", false),
        );
        pair.server.deliver(pair.now, pair.client.addr, pkt1);
        assert!(pair.server.poll_close_error().is_none());

        if stop_first {
            pair.server
                .conn()
                .recv_stream(StreamId::new(Side::Client, Dir::Uni, 0))
                .stop(VarInt::from_u32(0))
                .unwrap();
        }

        // Now send a shorter final size (1 < 2) via FIN or RESET_STREAM.
        let frame = if use_reset {
            encode_reset_stream_frame(stream_id, 0, 1)
        } else {
            encode_stream_frame(stream_id, 0, b"a", true)
        };
        let pkt2 = pair.build_1rtt(&server_cid, &frame);
        pair.server.deliver(pair.now, pair.client.addr, pkt2);
        assert_transport_error(
            pair.server.poll_close_error(),
            TransportErrorCode::FINAL_SIZE_ERROR,
        );
    }

    // Positive control: FIN at exact high-water mark (offset 2, len 0) reaches clean EOF.
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let server_cid = cids[0].1;
    let id = StreamId::new(Side::Client, Dir::Uni, 0);
    let pkt1 = pair.build_1rtt(
        &server_cid,
        &encode_stream_frame(u64::from(id), 0, b"ab", false),
    );
    let pkt2 = pair.build_1rtt(
        &server_cid,
        &encode_stream_frame(u64::from(id), 2, b"", true),
    );
    pair.server.deliver(pair.now, pair.client.addr, pkt1);
    pair.server.deliver(pair.now, pair.client.addr, pkt2);
    assert!(pair.server.poll_close_error().is_none());

    let mut recv = pair.server.conn().recv_stream(id);
    let mut chunks = recv.read(true).unwrap();
    let chunk = chunks.next(16).unwrap().unwrap();
    assert_eq!(&chunk.bytes[..], b"ab");
    assert!(
        matches!(chunks.next(16), Ok(None)),
        "stream should finish cleanly instead of staying Blocked"
    );
    let _ = chunks.finalize();
}

/// Non-minimal (wide-encoded) legal varint transport parameters must be accepted while trailing
/// bytes inside the declared length are still rejected (RFC 9000 §16).
#[test]
fn wide_encoded_numeric_transport_parameters_accepted() {
    let mut buf = Vec::new();
    put_var(&mut buf, 0x04); // initial_max_data = 1 in 2-byte varint
    put_var(&mut buf, 2);
    buf.extend_from_slice(&[0x40, 0x01]);
    put_var(&mut buf, 0x01); // max_idle_timeout = 10 in 4-byte varint
    put_var(&mut buf, 4);
    buf.extend_from_slice(&[0x80, 0x00, 0x00, 0x0a]);
    put_var(&mut buf, 0x08); // initial_max_streams_bidi = 4 in 8-byte varint
    put_var(&mut buf, 8);
    buf.extend_from_slice(&[0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04]);

    let parsed = TransportParameters::read(Side::Server, &mut buf.as_slice())
        .expect("legal wide-encoded numeric transport parameters must be accepted");
    let mut canonical = Vec::new();
    put_var(&mut canonical, 0x04);
    put_var(&mut canonical, 1);
    put_var(&mut canonical, 1);
    put_var(&mut canonical, 0x01);
    put_var(&mut canonical, 1);
    put_var(&mut canonical, 10);
    put_var(&mut canonical, 0x08);
    put_var(&mut canonical, 1);
    put_var(&mut canonical, 4);
    let expected = TransportParameters::read(Side::Server, &mut canonical.as_slice()).unwrap();
    assert_eq!(parsed, expected);

    // Trailing byte inside declared length must still be rejected.
    let mut bad_len = Vec::new();
    put_var(&mut bad_len, 0x04);
    put_var(&mut bad_len, 2);
    bad_len.extend_from_slice(&[0x01, 0x00]); // 1-byte varint + 1 trailing byte
    assert_eq!(
        TransportParameters::read(Side::Server, &mut bad_len.as_slice()),
        Err(TransportParamError::Malformed)
    );
}

/// Duplicate known extension IDs (`grease_quic_bit`, `min_ack_delay`) and duplicate unknown/reserved
/// IDs must be rejected while distinct unknown IDs remain ignored (RFC 9000 §7.4).
#[test]
fn duplicate_extension_and_unknown_transport_parameters_rejected() {
    // Duplicate grease_quic_bit (0x2ab2) must be rejected.
    let mut dup_grease = Vec::new();
    put_var(&mut dup_grease, 0x2ab2);
    put_var(&mut dup_grease, 0);
    put_var(&mut dup_grease, 0x2ab2);
    put_var(&mut dup_grease, 0);
    assert_eq!(
        TransportParameters::read(Side::Server, &mut dup_grease.as_slice()),
        Err(TransportParamError::Malformed)
    );

    // Duplicate min_ack_delay (0xff04de1b) must be rejected.
    let mut dup_min_ack = Vec::new();
    put_var(&mut dup_min_ack, 0xff04de1b);
    put_var(&mut dup_min_ack, 1);
    put_var(&mut dup_min_ack, 1);
    put_var(&mut dup_min_ack, 0xff04de1b);
    put_var(&mut dup_min_ack, 1);
    put_var(&mut dup_min_ack, 2);
    assert_eq!(
        TransportParameters::read(Side::Server, &mut dup_min_ack.as_slice()),
        Err(TransportParamError::Malformed)
    );

    // Duplicate unknown/reserved IDs (ordinary unknown 0x1234, reserved 58, and
    // ReservedTransportParameter 0x1b) must be rejected.
    for dup_id in [0x1234u64, 58u64, 0x1b] {
        let mut dup_unknown = Vec::new();
        put_var(&mut dup_unknown, dup_id);
        put_var(&mut dup_unknown, 0);
        put_var(&mut dup_unknown, dup_id);
        put_var(&mut dup_unknown, 0);
        assert_eq!(
            TransportParameters::read(Side::Server, &mut dup_unknown.as_slice()),
            Err(TransportParamError::Malformed)
        );
    }

    // Same unknown ID encoded with different varint widths (2-byte vs 4-byte) is still a duplicate.
    let mut dup_mixed_width = Vec::new();
    dup_mixed_width.extend_from_slice(&[0x52, 0x34]); // 0x1234 in 2-byte varint
    put_var(&mut dup_mixed_width, 0);
    dup_mixed_width.extend_from_slice(&[0x80, 0x00, 0x12, 0x34]); // 0x1234 in 4-byte varint
    put_var(&mut dup_mixed_width, 0);
    assert_eq!(
        TransportParameters::read(Side::Server, &mut dup_mixed_width.as_slice()),
        Err(TransportParamError::Malformed)
    );

    // Distinct unknown/reserved IDs (0x1234, 58, and 89) must be accepted.
    let mut distinct_unknown = Vec::new();
    put_var(&mut distinct_unknown, 0x1234);
    put_var(&mut distinct_unknown, 0);
    put_var(&mut distinct_unknown, 58);
    put_var(&mut distinct_unknown, 1);
    distinct_unknown.push(0x42);
    put_var(&mut distinct_unknown, 89);
    put_var(&mut distinct_unknown, 0);
    TransportParameters::read(Side::Server, &mut distinct_unknown.as_slice())
        .expect("distinct unknown transport parameters must be ignored");
}

/// Set up a server connection that has received the client's Initial ClientHello and enabled 0-RTT
/// keys, returning `(pair, server_cid, client_cid)` ready to receive 0-RTT packets.
fn setup_server_accepting_0rtt() -> (WirePair, ConnectionId, ConnectionId) {
    let mut pair = WirePair::new(true, Duration::from_millis(10));
    let client_flights = pair.client.emit(pair.now);
    assert!(!client_flights.is_empty());
    let first = &client_flights[0].1;
    // Extract client's Initial DCID and SCID from the first Initial packet.
    let dcid_len = first[5] as usize;
    let scid_off = 6 + dcid_len;
    let scid_len = first[scid_off] as usize;
    let client_cid = ConnectionId::new(&first[scid_off + 1..scid_off + 1 + scid_len]);

    for (_, pkt) in client_flights {
        pair.server.deliver(pair.now, pair.client.addr, pkt);
    }
    let server_flights = pair.server.emit(pair.now);
    let mut server_cids = Vec::new();
    for (_, pkt) in &server_flights {
        WirePair::extract_server_cids(pkt, &mut server_cids);
    }
    let server_cid = server_cids[0].1;
    (pair, server_cid, client_cid)
}

/// Table-driven verification of RFC 9000 §12.4/§12.5 forbidden 0-RTT frames.
#[test]
fn zero_rtt_rejects_forbidden_frames() {
    let make_ack = || {
        let mut b = Vec::new();
        b.push(0x02);
        put_var(&mut b, 0); // largest
        put_var(&mut b, 0); // delay
        put_var(&mut b, 0); // range count
        put_var(&mut b, 0); // first range
        b
    };
    let make_ack_ecn = || {
        let mut b = Vec::new();
        b.push(0x03);
        put_var(&mut b, 0); // largest
        put_var(&mut b, 0); // delay
        put_var(&mut b, 0); // range count
        put_var(&mut b, 0); // first range
        put_var(&mut b, 1); // ECT(0)
        put_var(&mut b, 2); // ECT(1)
        put_var(&mut b, 3); // ECN-CE
        b
    };
    let make_crypto = || {
        let mut b = Vec::new();
        b.push(0x06);
        put_var(&mut b, 0);
        put_var(&mut b, 1);
        b.push(0x00);
        b
    };
    let make_new_token = || {
        let mut b = Vec::new();
        b.push(0x07);
        put_var(&mut b, 1);
        b.push(0xaa);
        b
    };
    let make_retire_cid = || {
        let mut b = Vec::new();
        b.push(0x19);
        put_var(&mut b, 0);
        b
    };
    let make_path_response = || {
        let mut b = Vec::new();
        b.push(0x1b);
        b.extend_from_slice(&0x1122_3344_5566_7788u64.to_be_bytes());
        b
    };
    let make_handshake_done = || vec![0x1e];
    let make_ack_frequency = || {
        let mut b = Vec::new();
        put_var(&mut b, 0xaf);
        put_var(&mut b, 0);
        put_var(&mut b, 2);
        put_var(&mut b, 1000);
        put_var(&mut b, 3);
        b
    };
    let make_immediate_ack = || vec![0x1f];

    let forbidden: &[(&str, Vec<u8>)] = &[
        ("ACK", make_ack()),
        ("ACK_ECN", make_ack_ecn()),
        ("CRYPTO", make_crypto()),
        ("NEW_TOKEN", make_new_token()),
        ("RETIRE_CONNECTION_ID", make_retire_cid()),
        ("PATH_RESPONSE", make_path_response()),
        ("HANDSHAKE_DONE", make_handshake_done()),
        ("ACK_FREQUENCY", make_ack_frequency()),
        ("IMMEDIATE_ACK", make_immediate_ack()),
    ];
    for (name, frame) in forbidden {
        let (mut pair, server_cid, client_cid) = setup_server_accepting_0rtt();
        let pkt = pair.build_0rtt(&server_cid, &client_cid, frame);
        pair.server.deliver(pair.now, pair.client.addr, pkt);
        match pair.server.poll_close_error() {
            Some(ConnectionError::TransportError(te)) => assert_eq!(
                te.code,
                TransportErrorCode::PROTOCOL_VIOLATION,
                "0-RTT frame {name} must return PROTOCOL_VIOLATION, got {te}"
            ),
            other => panic!("0-RTT frame {name} must fail with PROTOCOL_VIOLATION, got {other:?}"),
        }
    }
}

/// Application CONNECTION_CLOSE (0x1d) and permitted 0-RTT frames must be accepted in 0-RTT
/// (RFC 9000 §12.4 Table 3, §19.19).
#[test]
fn zero_rtt_allows_application_close_and_permitted_frames() {
    {
        let (mut pair, server_cid, client_cid) = setup_server_accepting_0rtt();
        let mut app_close = Vec::new();
        app_close.push(0x1d);
        put_var(&mut app_close, 42);
        put_var(&mut app_close, 2);
        app_close.extend_from_slice(b"ok");
        let pkt = pair.build_0rtt(&server_cid, &client_cid, &app_close);
        pair.server.deliver(pair.now, pair.client.addr, pkt);
        let err = pair.server.poll_close_error();
        match err {
            Some(ConnectionError::ApplicationClosed(close)) => {
                assert_eq!(close.error_code, VarInt::from_u32(42));
                assert_eq!(&close.reason[..], b"ok");
            }
            other => panic!("0-RTT application CONNECTION_CLOSE must close cleanly, got {other:?}"),
        }
    }

    {
        let (mut pair, server_cid, client_cid) = setup_server_accepting_0rtt();
        let mut payload = Vec::new();
        payload.push(0x01); // PING
        payload.push(0x1a); // PATH_CHALLENGE
        payload.extend_from_slice(&0xdead_beef_cafe_babeu64.to_be_bytes());
        payload.extend_from_slice(&encode_stream_frame(2, 0, b"hi", true));
        payload.push(0x31); // DATAGRAM with length
        put_var(&mut payload, 2);
        payload.extend_from_slice(b"dg");
        let pkt = pair.build_0rtt(&server_cid, &client_cid, &payload);
        pair.server.deliver(pair.now, pair.client.addr, pkt);
        assert!(
            pair.server.poll_close_error().is_none(),
            "permitted 0-RTT frames must not trigger a protocol error"
        );
    }
}

/// A matching PATH_RESPONSE received over the old path must validate the challenged new path
/// (RFC 9000 §8.2.3) instead of being ignored and letting PathValidation time out and roll back.
#[test]
fn path_validation_accepts_response_from_old_path() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let server_cid = cids[0].1;
    let old_addr = pair.client.addr;
    let new_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 40099));

    // Client sends a non-probing packet (PING) from new_addr to initiate migration on server.
    let ping = pair.build_1rtt(&server_cid, &[0x01]);
    pair.server.deliver(pair.now, new_addr, ping);
    assert_eq!(pair.server.conn().remote_address(), new_addr);

    // Server sends PATH_CHALLENGE to new_addr (and another to old_addr).
    let server_pkts = pair.server.emit(pair.now);
    let new_path_token = server_pkts
        .iter()
        .filter(|(dest, _)| *dest == new_addr)
        .find_map(|(_, bytes)| extract_path_challenge(bytes))
        .expect("server must send PATH_CHALLENGE to new_addr");

    // Client returns a probing packet containing ONLY PATH_RESPONSE(new_path_token) via old_addr.
    let mut resp_frame = Vec::with_capacity(9);
    resp_frame.push(0x1b);
    resp_frame.extend_from_slice(&new_path_token.to_be_bytes());
    let resp_pkt = pair.build_1rtt(&server_cid, &resp_frame);
    pair.server.deliver(pair.now, old_addr, resp_pkt);

    // Advance past PathValidation timeout (3 * PTO); if the cross-path response was accepted,
    // PathValidation was cancelled and remote_address stays new_addr.
    pair.now += Duration::from_secs(10);
    let _ = pair.server.emit(pair.now);
    assert_eq!(
        pair.server.conn().remote_address(),
        new_addr,
        "cross-path PATH_RESPONSE must validate new_addr and prevent fallback to old_addr"
    );
}

/// RETIRE_CONNECTION_ID must reject sequence == issued (off-by-one boundary, RFC 9000 §19.16).
#[test]
fn retire_connection_id_rejects_unissued_boundary() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let issued = cids.len() as u64;
    assert!(issued >= 2, "expected initial + issued CIDs, got {issued}");
    let active_cid = cids[0].1;

    let mut frame = Vec::new();
    frame.push(0x19);
    put_var(&mut frame, issued); // valid sequences are 0..issued, so `issued` is unissued
    let pkt = pair.build_1rtt(&active_cid, &frame);
    pair.server.deliver(pair.now, pair.client.addr, pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::PROTOCOL_VIOLATION,
    );
}

/// RETIRE_CONNECTION_ID must reject retiring the Destination CID of the carrying packet
/// (RFC 9000 §19.16).
#[test]
fn retire_connection_id_rejects_carrying_packet_dst_cid() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let (seq0, cid0) = cids[0];
    assert_eq!(seq0, 0);

    let mut frame = Vec::new();
    frame.push(0x19);
    put_var(&mut frame, 0);
    let pkt = pair.build_1rtt(&cid0, &frame);
    pair.server.deliver(pair.now, pair.client.addr, pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::PROTOCOL_VIOLATION,
    );
}

/// Legal retirement of a non-carrying CID and duplicate retirement of an already-retired CID
/// must both succeed.
#[test]
fn retire_connection_id_allows_valid_and_duplicate_retirement() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let cid1 = cids
        .iter()
        .find(|(seq, _)| *seq == 1)
        .expect("server must issue CID seq 1")
        .1;

    let mut frame = Vec::new();
    frame.push(0x19);
    put_var(&mut frame, 0);
    let pkt1 = pair.build_1rtt(&cid1, &frame);
    let pkt2 = pair.build_1rtt(&cid1, &frame);
    pair.server.deliver(pair.now, pair.client.addr, pkt1);
    assert!(pair.server.poll_close_error().is_none());
    pair.server.deliver(pair.now, pair.client.addr, pkt2);
    assert!(pair.server.poll_close_error().is_none());
}

/// Discarding Initial keys after an Initial PTO must reset `pto_count` to 0 so Handshake PTO
/// does not inherit the doubled backoff from Initial (RFC 9002 §6.2.2, Appendix A.11).
#[test]
fn discard_space_resets_pto_backoff() {
    let latency = Duration::from_millis(20);
    let mut pair = WirePair::new(false, latency);

    // Client sends Initial #0; drop it so client's Initial PTO fires (`pto_count` 0 -> 1).
    let dropped_initial = pair.client.emit(pair.now);
    assert!(!dropped_initial.is_empty());
    let first_pto = pair
        .client
        .conn()
        .poll_timeout()
        .expect("initial PTO armed");
    let initial_pto_interval = first_pto.duration_since(pair.now);
    // initial_rtt = 100ms -> pto_base = 100 + 4*50 = 300ms.
    assert_eq!(initial_pto_interval, Duration::from_millis(300));

    // Fire Initial PTO -> client retransmits Initial and increments `pto_count` to 1.
    pair.now = first_pto;
    let retransmit = pair.client.emit(pair.now);
    assert!(!retransmit.is_empty());

    // Deliver retransmitted Initial to server after 1-way latency; server sends Initial (ACK) + Handshake.
    pair.now += latency;
    for (_, pkt) in retransmit {
        pair.server.deliver(pair.now, pair.client.addr, pkt);
    }
    let server_flight = pair.server.emit(pair.now);
    assert!(!server_flight.is_empty());

    // Deliver server's Initial + Handshake to client. Client has NOT had a Handshake packet ACKed,
    // so `peer_completed_address_validation()` is still false and `on_ack_received` did NOT clear
    // `pto_count`. When client transmits its first Handshake packet, `discard_space(Initial)` runs.
    pair.now += latency;
    for (_, pkt) in server_flight {
        pair.client.deliver(pair.now, pair.server.addr, pkt);
    }
    let client_hs = pair.client.emit(pair.now);
    assert!(
        !client_hs.is_empty(),
        "client must emit its first Handshake packet"
    );

    // Measure the armed Handshake PTO from `pair.now` (drop `client_hs`).
    // RTT sample was 2*latency = 40ms -> pto_base = 40ms + 4*20ms = 120ms.
    // With `pto_count == 0`, next PTO is ~120ms; with stale `pto_count == 1`, it would be ~240ms.
    let hs_pto = pair
        .client
        .conn()
        .poll_timeout()
        .expect("handshake PTO must be armed");
    let hs_pto_interval = hs_pto.duration_since(pair.now);
    let expected_pto_base = Duration::from_millis(120);
    assert_eq!(
        hs_pto_interval, expected_pto_base,
        "Handshake PTO must use unbacked-off pto_count=0 ({expected_pto_base:?}), not stale Initial backoff ({hs_pto_interval:?})"
    );
}

/// 62-bit long-header payload length exceeding 32-bit `usize::MAX` must be rejected in `u64`
/// before narrowing to `usize` (RFC 9000 §16, §17.2.2–17.2.4).
#[test]
fn wide_62bit_payload_length_rejected_without_truncation() {
    let parser = FixedLengthConnectionIdParser::new(CID_LEN);
    let mut buf = BytesMut::new();
    buf.put_u8(0xE0); // Long header, fixed bit, Handshake (0x2 << 4)
    buf.put_u32(QUIC_V1);
    buf.put_u8(4);
    buf.put_slice(&[1, 2, 3, 4]);
    buf.put_u8(4);
    buf.put_slice(&[5, 6, 7, 8]);
    put_var(&mut buf, (1u64 << 32) + 4);
    buf.put_slice(&[0u8; 32]);
    assert_eq!(
        PartialDecode::new(buf, &parser, &[QUIC_V1], true).unwrap_err(),
        PacketDecodeError::InvalidHeader("packet too short to contain payload length")
    );
}

/// 62-bit Initial token length exceeding 32-bit `usize::MAX` must be rejected in `u64` before
/// narrowing to `usize` (RFC 9000 §16, §17.2.2).
#[test]
fn wide_62bit_initial_token_length_rejected_without_truncation() {
    let parser = FixedLengthConnectionIdParser::new(CID_LEN);
    let mut buf = BytesMut::new();
    buf.put_u8(0xC0); // Long header, fixed bit, Initial (0x0 << 4)
    buf.put_u32(QUIC_V1);
    buf.put_u8(4);
    buf.put_slice(&[1, 2, 3, 4]);
    buf.put_u8(4);
    buf.put_slice(&[5, 6, 7, 8]);
    put_var(&mut buf, 1u64 << 32); // token_len = 2^32 (would truncate to 0 on 32-bit)
    put_var(&mut buf, 4); // payload_len
    buf.put_slice(&[0u8; 16]);
    assert_eq!(
        PartialDecode::new(buf, &parser, &[QUIC_V1], true).unwrap_err(),
        PacketDecodeError::InvalidHeader("token out of bounds")
    );
}

/// 62-bit ACK range count exceeding 32-bit `usize::MAX` must be rejected in `u64` before
/// narrowing to `usize` (RFC 9000 §16, §19.3).
#[test]
fn wide_62bit_ack_range_count_rejected_without_truncation() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let cids = pair.connect_and_capture_server_cids();
    let server_cid = cids[0].1;

    let mut ack = Vec::new();
    ack.push(0x02); // ACK
    put_var(&mut ack, 0); // largest_acked
    put_var(&mut ack, 0); // ack_delay
    put_var(&mut ack, 1u64 << 32); // ack_range_count = 2^32 (would truncate to 0 on 32-bit)
    put_var(&mut ack, 0); // first_ack_range
    let pkt = pair.build_1rtt(&server_cid, &ack);
    pair.server.deliver(pair.now, pair.client.addr, pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::FRAME_ENCODING_ERROR,
    );
}

fn build_datagram_frame(with_len: bool, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    frame.push(if with_len { 0x31 } else { 0x30 });
    if with_len {
        put_var(&mut frame, payload.len() as u64);
    }
    frame.extend_from_slice(payload);
    frame
}

/// RFC 9221 §3: DATAGRAM frames (0x30 without length, 0x31 with length) whose total wire size
/// equals the advertised `max_datagram_frame_size` succeed and reach the application queue.
#[test]
fn datagram_frame_at_advertised_limit_succeeds_for_both_0x30_and_0x31() {
    const LIMIT: u64 = 64;
    let mut pair =
        WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(LIMIT));
    let cids = pair.connect_and_capture_server_cids();
    let server_cid = cids[0].1;

    // Client's `max_size` subtracts `Datagram::SIZE_BOUND` (9) from the server's advertised limit.
    assert_eq!(
        pair.client.conn().datagrams().max_size(),
        Some((LIMIT - 9) as usize)
    );

    // 0x30 (1-byte type) + 63-byte payload = 64 bytes on wire.
    let payload_30 = vec![0xA5; 63];
    let pkt_30 = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &payload_30));
    pair.server.deliver(pair.now, pair.client.addr, pkt_30);
    assert!(pair.server.poll_close_error().is_none());
    assert_eq!(
        pair.server.conn().datagrams().recv(),
        Some(Bytes::from(payload_30))
    );

    // 0x31 (1-byte type + 1-byte varint len 62) + 62-byte payload = 64 bytes on wire.
    let payload_31 = vec![0x5A; 62];
    let pkt_31 = pair.build_1rtt(&server_cid, &build_datagram_frame(true, &payload_31));
    pair.server.deliver(pair.now, pair.client.addr, pkt_31);
    assert!(pair.server.poll_close_error().is_none());
    assert_eq!(
        pair.server.conn().datagrams().recv(),
        Some(Bytes::from(payload_31))
    );
}

/// RFC 9221 §3: DATAGRAM frames whose total wire size (type + optional length + payload) exceeds
/// the advertised `max_datagram_frame_size` MUST close the connection with `PROTOCOL_VIOLATION`
/// and MUST NOT enter the application receive queue, even when `datagram_receive_buffer_size` is
/// much larger.
#[test]
fn datagram_frame_over_advertised_limit_closes_with_protocol_violation() {
    // Case 1: 0x30 frame with 64-byte payload => wire length 65 > 64.
    {
        let mut pair =
            WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(64));
        let server_cid = pair.connect_and_capture_server_cids()[0].1;
        let pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &[0x11; 64]));
        pair.server.deliver(pair.now, pair.client.addr, pkt);
        assert_transport_error(
            pair.server.poll_close_error(),
            TransportErrorCode::PROTOCOL_VIOLATION,
        );
        assert!(pair.server.conn().datagrams().recv().is_none());
    }

    // Case 2: 0x31 frame with 63-byte payload (payload < 64, but 1 + 1 + 63 = 65 > 64).
    {
        let mut pair =
            WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(64));
        let server_cid = pair.connect_and_capture_server_cids()[0].1;
        let pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(true, &[0x22; 63]));
        pair.server.deliver(pair.now, pair.client.addr, pkt);
        assert_transport_error(
            pair.server.poll_close_error(),
            TransportErrorCode::PROTOCOL_VIOLATION,
        );
        assert!(pair.server.conn().datagrams().recv().is_none());
    }

    // Case 3: varint length width boundary (limit 66): payload 63 (1+1+63=65) fits,
    // payload 64 uses a 2-byte varint length (1+2+64=67 > 66) and triggers PROTOCOL_VIOLATION.
    {
        let mut pair =
            WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(66));
        let server_cid = pair.connect_and_capture_server_cids()[0].1;
        let ok_pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(true, &[0x33; 63]));
        pair.server.deliver(pair.now, pair.client.addr, ok_pkt);
        assert!(pair.server.poll_close_error().is_none());
        assert_eq!(
            pair.server.conn().datagrams().recv(),
            Some(Bytes::from_static(&[0x33; 63]))
        );

        let bad_pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(true, &[0x44; 64]));
        pair.server.deliver(pair.now, pair.client.addr, bad_pkt);
        assert_transport_error(
            pair.server.poll_close_error(),
            TransportErrorCode::PROTOCOL_VIOLATION,
        );
        assert!(pair.server.conn().datagrams().recv().is_none());
    }
}

/// RFC 9221 §3: advertising `max_datagram_frame_size = 0` rejects even an empty DATAGRAM frame
/// with `PROTOCOL_VIOLATION`, and the sender treats `0` as unable to receive any frame (F203).
#[test]
fn datagram_frame_limit_zero_rejects_any_datagram_with_protocol_violation() {
    let mut pair =
        WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(0));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    assert_eq!(pair.server_advertised_max_datagram_frame(), Some(0));
    assert_eq!(pair.client.conn().datagrams().max_size(), None);

    let pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &[]));
    pair.server.deliver(pair.now, pair.client.addr, pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::PROTOCOL_VIOLATION,
    );
    assert!(pair.server.conn().datagrams().recv().is_none());
}

/// RFC 9221 §3 / §5.3: explicit `max_datagram_frame_size` larger than what
/// `datagram_receive_buffer_size` can hold is clamped so every legal frame under the advertised
/// limit fits in the receive window without triggering `PROTOCOL_VIOLATION`.
#[test]
fn datagram_frame_explicit_limit_clamps_to_receive_window() {
    const WINDOW: usize = 100;
    let expected_limit = (WINDOW - size_of::<Bytes>() + 1) as u64;

    let mut transport = TransportConfig::default();
    transport
        .max_idle_timeout(None)
        .mtu_discovery_config(None)
        .initial_rtt(Duration::from_millis(100))
        .datagram_receive_buffer_size(Some(WINDOW))
        .max_datagram_frame_size(VarInt::from_u32(128));
    let mut pair =
        WirePair::with_server_transport(false, Duration::from_millis(10), Arc::new(transport));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    assert_eq!(
        pair.server_advertised_max_datagram_frame(),
        Some(expected_limit)
    );

    // A 0x30 frame at the exact clamped advertised limit succeeds and leaves the connection open.
    let legal_payload = vec![0x7E; (expected_limit - 1) as usize];
    let ok_pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &legal_payload));
    pair.server.deliver(pair.now, pair.client.addr, ok_pkt);
    assert!(pair.server.poll_close_error().is_none());

    // An oversized frame (limit + 1) closes with PROTOCOL_VIOLATION without evicting the queued
    // legal datagram.
    let bad_payload = vec![0xEE; expected_limit as usize];
    let bad_pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &bad_payload));
    pair.server.deliver(pair.now, pair.client.addr, bad_pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::PROTOCOL_VIOLATION,
    );
    assert_eq!(
        pair.server.conn().datagrams().recv(),
        Some(Bytes::from(legal_payload))
    );
    assert!(pair.server.conn().datagrams().recv().is_none());
}

/// F203: Quinn always writes length-prefixed `0x31` DATAGRAM frames (min 2 bytes), so peer
/// `max_datagram_frame_size` of `0` or `1` refuses sending (`UnsupportedByPeer`), while `2`
/// admits a 0-byte payload (2-byte frame) and rejects a 1-byte payload (`TooLarge`).
#[test]
fn datagram_send_rejects_peer_limit_below_min_encoded_frame() {
    for limit in [0u64, 1] {
        let mut pair =
            WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(limit));
        let _ = pair.connect_and_capture_server_cids();
        assert_eq!(pair.server_advertised_max_datagram_frame(), Some(limit));
        assert_eq!(pair.client.conn().datagrams().max_size(), None);
        assert_eq!(
            pair.client.conn().datagrams().send(Bytes::new(), false),
            Err(SendDatagramError::UnsupportedByPeer),
            "peer limit {limit} must refuse empty datagram send"
        );
    }

    // Peer limit 2 admits a 0-byte payload (encoded as 2-byte `0x31 0x00`) and rejects 1 byte.
    let mut pair =
        WirePair::with_server_max_datagram_frame(false, Duration::from_millis(10), Some(2));
    let _ = pair.connect_and_capture_server_cids();
    assert_eq!(pair.server_advertised_max_datagram_frame(), Some(2));
    assert_eq!(pair.client.conn().datagrams().max_size(), Some(0));
    assert_eq!(
        pair.client
            .conn()
            .datagrams()
            .send(Bytes::from_static(b"a"), false),
        Err(SendDatagramError::TooLarge)
    );
    pair.client
        .conn()
        .datagrams()
        .send(Bytes::new(), false)
        .expect("2-byte peer limit allows 0-byte payload in 2-byte 0x31 frame");
    let tx = pair.client.emit(pair.now);
    assert!(!tx.is_empty());
    for (_, pkt) in tx {
        pair.server.deliver(pair.now, pair.client.addr, pkt);
    }
    assert!(pair.server.poll_close_error().is_none());
    assert_eq!(pair.server.conn().datagrams().recv(), Some(Bytes::new()));
}

/// Real-handshake verification for `concord_quic::configure_datagrams` / `Transport::build`:
/// advertises exact values above `u16::MAX` (NaiveProxy 65536), saturates `>= 2^62` to
/// `VarInt::MAX` (`2^62 - 1`, never wrapping `2^62` to `0`), and omits the parameter when
/// `datagram_receive_buffer_size` is `None`.
#[test]
fn configure_datagrams_advertises_the_configured_size_up_to_the_receive_buffer() {
    let buffer = 128 * 65_527u64;
    let varint_max = VarInt::MAX.into_inner();
    let cases = [
        (65_536u64, 65_536..=65_536),
        (varint_max, buffer - 1024..=buffer),
        (1u64 << 62, buffer - 1024..=buffer),
        ((1u64 << 62) + 1, buffer - 1024..=buffer),
    ];
    for (configured, expected) in cases {
        let mut transport = TransportConfig::default();
        transport
            .max_idle_timeout(None)
            .mtu_discovery_config(None)
            .initial_rtt(Duration::from_millis(100));
        concord_quic::configure_datagrams(&mut transport, configured);
        let mut pair =
            WirePair::with_server_transport(false, Duration::from_millis(10), Arc::new(transport));
        let _ = pair.connect_and_capture_server_cids();
        let advertised = pair.server_advertised_max_datagram_frame().unwrap();
        assert!(
            expected.contains(&advertised),
            "configured={configured} advertised {advertised}, outside {expected:?}"
        );
    }

    // Disabled receive buffer omits max_datagram_frame_size and rejects any incoming DATAGRAM.
    let mut disabled = TransportConfig::default();
    disabled
        .max_idle_timeout(None)
        .mtu_discovery_config(None)
        .initial_rtt(Duration::from_millis(100))
        .datagram_receive_buffer_size(None);
    let mut pair =
        WirePair::with_server_transport(false, Duration::from_millis(10), Arc::new(disabled));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    assert_eq!(pair.server_advertised_max_datagram_frame(), None);
    let pkt = pair.build_1rtt(&server_cid, &build_datagram_frame(false, &[]));
    pair.server.deliver(pair.now, pair.client.addr, pkt);
    assert_transport_error(
        pair.server.poll_close_error(),
        TransportErrorCode::PROTOCOL_VIOLATION,
    );
}

#[test]
fn a_configured_frame_size_does_not_size_the_receive_buffer_past_a_udp_payload() {
    const BOUND: usize = 128 * 65_527;
    const PAYLOAD: usize = 1_300;
    let mut transport = TransportConfig::default();
    transport
        .max_idle_timeout(None)
        .mtu_discovery_config(None)
        .initial_rtt(Duration::from_millis(100));
    concord_quic::configure_datagrams(&mut transport, u64::from(u32::MAX));
    let mut pair =
        WirePair::with_server_transport(false, Duration::from_millis(10), Arc::new(transport));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let frame = build_datagram_frame(false, &[7; PAYLOAD]);
    for _ in 0..BOUND / PAYLOAD + 512 {
        let packet = pair.build_1rtt(&server_cid, &frame);
        pair.server.deliver(pair.now, pair.client.addr, packet);
    }
    let conn = pair.server.conn();
    assert!(!conn.is_closed());
    let mut held = 0;
    while let Some(datagram) = conn.datagrams().recv() {
        held += datagram.len();
    }
    assert!(held > BOUND / 2, "only {held} bytes were held");
    assert!(held <= BOUND, "{held} unread bytes were held");
}

/// A server that has migrated to a path it has not validated and has used up what that path allows.
struct Blocked {
    pair: WirePair,
    server_cid: ConnectionId,
    old: SocketAddr,
    new: SocketAddr,
}

fn blocked_after_migration() -> Blocked {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let old = pair.client.addr;
    let new = SocketAddr::from((Ipv4Addr::LOCALHOST, 40099));

    let ping = pair.build_1rtt(&server_cid, &[0x01]);
    pair.server.deliver(pair.now, new, ping);
    assert_eq!(pair.server.conn().remote_address(), new);
    let stream = pair.server.conn().streams().open(Dir::Uni).unwrap();
    pair.server
        .conn()
        .send_stream(stream)
        .write(&[0; 65536])
        .unwrap();
    assert!(!sent_to(&pair.server.emit(pair.now), new).is_empty());
    assert!(sent_to(&pair.server.emit(pair.now), new).is_empty());

    Blocked {
        pair,
        server_cid,
        old,
        new,
    }
}

fn sent_to(sent: &[(SocketAddr, Bytes)], to: SocketAddr) -> Vec<Bytes> {
    sent.iter()
        .filter(|(destination, _)| *destination == to)
        .map(|(_, datagram)| datagram.clone())
        .collect()
}

fn path_challenge(token: u64, padding: usize) -> Vec<u8> {
    let mut frames = vec![0x1a];
    frames.extend_from_slice(&token.to_be_bytes());
    frames.resize(frames.len() + padding, 0x00);
    frames
}

/// The token of a 1-RTT datagram that starts with PATH_RESPONSE.
fn path_response_token(datagram: &[u8]) -> Option<u64> {
    let start = 1 + CID_LEN + usize::from(datagram[0] & 0x03) + 1;
    let frames = datagram.get(start..)?;
    (datagram[0] & 0x80 == 0 && frames.first() == Some(&0x1b))
        .then(|| u64::from_be_bytes(frames[1..9].try_into().unwrap()))
}

/// Datagrams from another address must not raise what may be sent to the current, unvalidated one
/// (RFC 9000 §8.1, §9.3.1).
#[test]
fn anti_amplification_credit_ignores_other_addresses() {
    let Blocked {
        mut pair,
        server_cid,
        old,
        new,
        ..
    } = blocked_after_migration();
    let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));

    for from in [other, old] {
        let padding = pair.build_1rtt(&server_cid, &[0; 1170]);
        pair.server.deliver(pair.now, from, padding);
        assert!(
            sent_to(&pair.server.emit(pair.now), new).is_empty(),
            "a datagram from {from} must not unblock {new}"
        );
    }

    let padding = pair.build_1rtt(&server_cid, &[0; 1170]);
    pair.server.deliver(pair.now, new, padding);
    assert!(!sent_to(&pair.server.emit(pair.now), new).is_empty());
}

/// A PATH_CHALLENGE from a validated address is answered although the current path is limited, also
/// when an on-path response the current path cannot send is queued after it.
#[test]
fn off_path_response_is_sent_while_the_current_path_is_blocked() {
    let Blocked {
        mut pair,
        server_cid,
        old,
        new,
    } = blocked_after_migration();

    let from_old = pair.build_1rtt(&server_cid, &path_challenge(0x0101, 0));
    pair.server.deliver(pair.now, old, from_old);
    let from_new = pair.build_1rtt(&server_cid, &path_challenge(0x0202, 0));
    pair.server.deliver(pair.now, new, from_new);

    let sent = pair.server.emit(pair.now);
    assert!(sent_to(&sent, new).is_empty());
    let answers = sent_to(&sent, old);
    let answer = answers
        .iter()
        .find(|x| path_response_token(x) == Some(0x0101))
        .expect("the response to the old address must go out");
    assert_eq!(answer.len(), 1200);
}

/// An unvalidated address gets its response expanded to 1200 bytes, or to what is left of three
/// times the bytes it sent (RFC 9000 §8.2.2).
#[test]
fn off_path_response_is_expanded_to_what_its_address_has_paid_for() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));
    let mut token = 0;
    let mut answered = |datagrams: &[usize]| {
        for &len in datagrams {
            token += 1;
            // 36 bytes of header, PATH_CHALLENGE and tag surround the padding.
            let probe = pair.build_1rtt(&server_cid, &path_challenge(token, len - 36));
            assert_eq!(probe.len(), len);
            pair.server.deliver(pair.now, other, probe);
        }
        let answers = sent_to(&pair.server.emit(pair.now), other);
        assert_eq!(answers.len(), 1);
        assert_eq!(path_response_token(&answers[0]), Some(token));
        answers[0].len()
    };

    assert_eq!(answered(&[399]), 1197);
    assert_eq!(answered(&[400]), 1200);
    assert_eq!(answered(&[200, 200]), 1200, "both probes count");
    assert_eq!(answered(&[600]), 1200);
    assert_eq!(
        answered(&[100]),
        900,
        "600 unused bytes and three times 100"
    );
}

/// What an address sent before its first PATH_CHALLENGE counts as well.
#[test]
fn bytes_before_the_first_challenge_count_toward_its_response() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));

    // 27 bytes of header and tag surround the frames.
    let padding = pair.build_1rtt(&server_cid, &[0; 373]);
    assert_eq!(padding.len(), 400);
    pair.server.deliver(pair.now, other, padding);
    assert!(sent_to(&pair.server.emit(pair.now), other).is_empty());

    let probe = pair.build_1rtt(&server_cid, &path_challenge(0x0606, 64));
    assert_eq!(probe.len(), 100);
    pair.server.deliver(pair.now, other, probe);
    let answers = sent_to(&pair.server.emit(pair.now), other);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].len(), 1200);
}

/// A response queued for the current path that is still unsent when that path is given up has
/// nothing to be sent with.
#[test]
fn response_left_by_an_abandoned_path_is_not_sent_unpaid() {
    let Blocked {
        mut pair,
        server_cid,
        new,
        ..
    } = blocked_after_migration();
    let next = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));

    let challenge = pair.build_1rtt(&server_cid, &path_challenge(0x0404, 0));
    pair.server.deliver(pair.now, new, challenge);
    assert!(sent_to(&pair.server.emit(pair.now), new).is_empty());
    let ping = pair.build_1rtt(&server_cid, &[0x01]);
    pair.server.deliver(pair.now, next, ping);
    assert_eq!(pair.server.conn().remote_address(), next);

    assert!(sent_to(&pair.server.emit(pair.now), new).is_empty());
}

/// A response for another path leaves the current path's congestion window and pacing alone.
#[test]
fn off_path_response_does_not_use_the_current_paths_send_budget() {
    let flight = |probed: bool| {
        let Blocked {
            mut pair,
            server_cid,
            old,
            new,
            ..
        } = blocked_after_migration();
        if probed {
            let challenge = pair.build_1rtt(&server_cid, &path_challenge(0x0505, 0));
            pair.server.deliver(pair.now, old, challenge);
            assert_eq!(sent_to(&pair.server.emit(pair.now), old).len(), 1);
        }
        for _ in 0..8 {
            let padding = pair.build_1rtt(&server_cid, &[0; 1170]);
            pair.server.deliver(pair.now, new, padding);
        }
        sent_to(&pair.server.emit(pair.now), new).len()
    };

    assert_eq!(flight(true), flight(false));
}

/// An ACK covering both an untracked off-path response and packets of the current path says
/// nothing about that path's round trip, and its largest number does not condemn them
/// (RFC 9000 §9.4).
#[test]
fn ack_ending_in_an_off_path_response_leaves_rtt_and_loss_alone() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let current = pair.client.addr;
    let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));
    // Let both sides' delayed ACKs out, so that nothing older is left to be declared lost.
    for _ in 0..4 {
        pair.now += Duration::from_secs(1);
        for (_, datagram) in pair.client.emit(pair.now) {
            pair.server.deliver(pair.now, current, datagram);
        }
        let from = pair.server.addr;
        for (_, datagram) in pair.server.emit(pair.now) {
            pair.client.deliver(pair.now, from, datagram);
        }
    }
    pair.now += Duration::from_secs(5);

    let stream = pair.server.conn().streams().open(Dir::Uni).unwrap();
    let send = |pair: &mut WirePair| {
        pair.server
            .conn()
            .send_stream(stream)
            .write(&[0; 100])
            .unwrap();
        let sent = sent_to(&pair.server.emit(pair.now), current);
        packets(&sent[0]).last().unwrap().pn
    };
    let acked = send(&mut pair);
    let unacked = send(&mut pair);
    let mut answered = Vec::new();
    for token in 1..=3 {
        let probe = pair.build_1rtt(&server_cid, &path_challenge(token, 0));
        pair.server.deliver(pair.now, other, probe);
        let answers = sent_to(&pair.server.emit(pair.now), other);
        answered.push(packets(&answers[0])[0].pn);
    }
    assert!(answered[0] > unacked);

    let rtt = pair.server.conn().rtt();
    let congestion = pair.server.conn().stats().path.congestion_events;
    pair.now += Duration::from_millis(30);
    answered.reverse();
    answered.push(acked);
    let ack = pair.build_1rtt(&server_cid, &ack_of(&answered));
    pair.server.deliver(pair.now, current, ack);

    assert_eq!(pair.server.conn().rtt(), rtt);
    assert_eq!(
        pair.server.conn().stats().path.congestion_events,
        congestion
    );
}

fn ack_with_ect0(acked: &[u64], ect0: u64) -> Vec<u8> {
    let mut frame = ack_of(acked);
    frame[0] = 0x03;
    for value in [ect0, 0, 0] {
        put_var(&mut frame, value);
    }
    frame
}

/// ECN validation does not fail on an ACK that does not raise the largest acknowledged number,
/// whether or not it carries counts (RFC 9000 §13.4.2.1), also when that number has no record.
#[test]
fn ecn_is_judged_only_by_acks_that_raise_the_largest_acknowledged() {
    for second_ack_has_counts in [true, false] {
        let mut pair = WirePair::new(false, Duration::from_millis(10));
        let server_cid = pair.connect_and_capture_server_cids()[0].1;
        // A migration starts a path on which ECN is still being tried.
        let new = SocketAddr::from((Ipv4Addr::LOCALHOST, 40099));
        let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));
        let ping = pair.build_1rtt(&server_cid, &[0x01]);
        pair.server.deliver(pair.now, new, ping);
        for _ in 0..8 {
            let padding = pair.build_1rtt(&server_cid, &[0; 1170]);
            pair.server.deliver(pair.now, new, padding);
        }
        let mut first: Vec<u64> = sent_to(&pair.server.emit(pair.now), new)
            .iter()
            .map(|x| packets(x)[0].pn)
            .collect();
        first.reverse();
        let mut ect0 = first.len() as u64;
        let ack = pair.build_1rtt(&server_cid, &ack_with_ect0(&first, ect0));
        pair.server.deliver(pair.now, new, ack);

        let stream = pair.server.conn().streams().open(Dir::Uni).unwrap();
        let send = |pair: &mut WirePair| {
            pair.server
                .conn()
                .send_stream(stream)
                .write(&[0; 100])
                .unwrap();
            packets(&sent_to(&pair.server.emit(pair.now), new)[0])[0].pn
        };
        let low = send(&mut pair);
        let high = send(&mut pair);
        let probe = pair.build_1rtt(&server_cid, &path_challenge(1, 0));
        pair.server.deliver(pair.now, other, probe);
        let unrecorded = packets(&sent_to(&pair.server.emit(pair.now), other)[0])[0].pn;

        ect0 += 1;
        let ack = pair.build_1rtt(&server_cid, &ack_with_ect0(&[unrecorded, low], ect0));
        pair.server.deliver(pair.now, new, ack);
        // `high` arrives late and with its mark cleared.
        let all = [unrecorded, high, low];
        let frame = match second_ack_has_counts {
            true => ack_with_ect0(&all, ect0),
            false => ack_of(&all),
        };
        let ack = pair.build_1rtt(&server_cid, &frame);
        pair.server.deliver(pair.now, new, ack);

        pair.server
            .conn()
            .send_stream(stream)
            .write(&[0; 100])
            .unwrap();
        let mut buf = Vec::new();
        let transmit = pair.server.conn().poll_transmit(pair.now, 1, &mut buf);
        assert_eq!(
            transmit.unwrap().ecn,
            Some(EcnCodepoint::Ect0),
            "counts: {second_ack_has_counts}"
        );
    }
}

/// Packet numbers are encoded against the largest number the peer acknowledged, also when that
/// packet has no record.
#[test]
fn packet_number_length_follows_the_largest_acknowledged_number() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let current = pair.client.addr;
    let other = SocketAddr::from((Ipv4Addr::LOCALHOST, 40100));

    // More off-path responses than a one-byte packet number reaches across.
    let mut last = 0;
    for token in 0..150 {
        let probe = pair.build_1rtt(&server_cid, &path_challenge(token, 0));
        pair.server.deliver(pair.now, other, probe);
        last = packets(&sent_to(&pair.server.emit(pair.now), other)[0])[0].pn;
    }
    let ack = pair.build_1rtt(&server_cid, &ack_of(&[last]));
    pair.server.deliver(pair.now, current, ack);

    let stream = pair.server.conn().streams().open(Dir::Uni).unwrap();
    pair.server
        .conn()
        .send_stream(stream)
        .write(&[0; 100])
        .unwrap();
    let sent = sent_to(&pair.server.emit(pair.now), current);
    assert_eq!(sent[0][0] & 0x03, 0, "one byte of packet number is enough");
}

/// Moves the server to `from`, with enough bytes from there for it to answer.
fn move_client(pair: &mut WirePair, server_cid: &ConnectionId, from: SocketAddr) {
    let ping = pair.build_1rtt(server_cid, &[0x01]);
    pair.server.deliver(pair.now, from, ping);
    for _ in 0..8 {
        let padding = pair.build_1rtt(server_cid, &[0; 1170]);
        pair.server.deliver(pair.now, from, padding);
    }
}

/// Sends stream data and returns the number of the last packet that went to `to`.
fn send_data(pair: &mut WirePair, stream: quinn_proto::StreamId, to: SocketAddr) -> u64 {
    pair.server
        .conn()
        .send_stream(stream)
        .write(&[0; 100])
        .unwrap();
    let sent = sent_to(&pair.server.emit(pair.now), to);
    packets(sent.last().unwrap())[0].pn
}

/// An RTT sample belongs to the path its packet was sent on (RFC 9000 §9.4), whichever address the
/// ACK arrives from.
#[test]
fn rtt_sample_goes_to_the_path_its_packet_was_sent_on() {
    let mut pair = WirePair::new(false, Duration::from_millis(10));
    let server_cid = pair.connect_and_capture_server_cids()[0].1;
    let first = pair.client.addr;
    let second = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 40101));
    let third = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 3), 40102));
    let first_rtt = pair.server.conn().rtt();
    let stream = pair.server.conn().streams().open(Dir::Uni).unwrap();
    let on_first = send_data(&mut pair, stream, first);

    move_client(&mut pair, &server_cid, second);
    let unsampled = pair.server.conn().rtt();
    // Both ACKs arrive within the second path's validation period.
    pair.now += Duration::from_millis(500);
    let ack = pair.build_1rtt(&server_cid, &ack_of(&[on_first]));
    pair.server.deliver(pair.now, second, ack);
    assert_eq!(
        pair.server.conn().rtt(),
        unsampled,
        "the first path's packet"
    );

    let on_second = send_data(&mut pair, stream, second);
    pair.now += Duration::from_millis(50);
    let ack = pair.build_1rtt(&server_cid, &ack_of(&[on_second, on_first]));
    pair.server.deliver(pair.now, second, ack);
    assert_eq!(pair.server.conn().rtt(), Duration::from_millis(50));
    assert_eq!(
        pair.server.conn().stats().path.min_rtt,
        Duration::from_millis(50)
    );

    // The second path is never validated, so another move releases it.
    let released = send_data(&mut pair, stream, second);
    move_client(&mut pair, &server_cid, third);
    pair.now += Duration::from_millis(5);
    let ack = pair.build_1rtt(&server_cid, &ack_of(&[released, on_second, on_first]));
    pair.server.deliver(pair.now, third, ack);
    assert_eq!(
        pair.server.conn().rtt(),
        unsampled,
        "a released path's packet"
    );

    // Validation of the third path fails and the first one, which got its sample, returns.
    pair.now += Duration::from_secs(5);
    pair.server.emit(pair.now);
    assert!(pair.server.conn().rtt() > first_rtt + Duration::from_millis(50));
}

/// The type and packet number of each of a datagram's packets; the mock keys leave both in clear.
struct SentPacketHeader {
    long_type: Option<u8>,
    pn: u64,
}

fn packets(datagram: &[u8]) -> Vec<SentPacketHeader> {
    fn read_pn(b: &[u8], len: usize) -> u64 {
        b[..len].iter().fold(0, |pn, &x| pn << 8 | u64::from(x))
    }
    let mut out = Vec::new();
    let mut rest = datagram;
    while let Some(&first) = rest.first() {
        let pn_len = usize::from(first & 0x03) + 1;
        // The fixed bit is not read: quinn greases it.
        if first & 0x80 == 0 {
            out.push(SentPacketHeader {
                long_type: None,
                pn: read_pn(&rest[1 + CID_LEN..], pn_len),
            });
            break;
        }
        let long_type = first >> 4 & 0x03;
        let mut cursor = &rest[5..];
        for _ in 0..2 {
            let len = usize::from(cursor.get_u8());
            cursor.advance(len);
        }
        if long_type == 0 {
            let token = take_var(&mut cursor).unwrap() as usize;
            cursor.advance(token);
        }
        let len = take_var(&mut cursor).unwrap() as usize;
        out.push(SentPacketHeader {
            long_type: Some(long_type),
            pn: read_pn(cursor, pn_len),
        });
        rest = &cursor[len..];
    }
    out
}

fn client_cid_of(initial: &[u8]) -> ConnectionId {
    let scid_off = 6 + usize::from(initial[5]);
    let scid_len = usize::from(initial[scid_off]);
    ConnectionId::new(&initial[scid_off + 1..scid_off + 1 + scid_len])
}

fn ack_frame(pn: u64) -> Vec<u8> {
    let mut frame = vec![0x02];
    for value in [pn, 0, 0, 0] {
        put_var(&mut frame, value);
    }
    frame
}

/// An ACK frame for `acked`, which is in descending order.
fn ack_of(acked: &[u64]) -> Vec<u8> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for &pn in acked {
        match ranges.last_mut() {
            Some((_, low)) if *low == pn + 1 => *low = pn,
            _ => ranges.push((pn, pn)),
        }
    }
    let (largest, mut low) = ranges[0];
    let mut frame = vec![0x02];
    for value in [largest, 0, ranges.len() as u64 - 1, largest - low] {
        put_var(&mut frame, value);
    }
    for &(high, next_low) in &ranges[1..] {
        put_var(&mut frame, low - high - 2);
        put_var(&mut frame, high - next_low);
        low = next_low;
    }
    frame
}

/// A client whose TLS handshake is complete while the server's HANDSHAKE_DONE has not arrived.
struct Unconfirmed {
    pair: WirePair,
    client_cid: ConnectionId,
    zero_rtt_pn: Option<u64>,
    stream: StreamId,
}

fn unconfirmed_client(enable_0rtt: bool) -> Unconfirmed {
    let latency = Duration::from_millis(20);
    let mut pair = WirePair::new(enable_0rtt, latency);
    let mut stream = None;
    if enable_0rtt {
        let id = pair.client.conn().streams().open(Dir::Uni).unwrap();
        pair.client.conn().send_stream(id).write(b"early").unwrap();
        stream = Some(id);
    }
    let first = pair.client.emit(pair.now);
    let client_cid = client_cid_of(&first[0].1);
    let zero_rtt_pn = first
        .iter()
        .flat_map(|(_, x)| packets(x))
        .find(|x| x.long_type == Some(1))
        .map(|x| x.pn);

    pair.now += latency;
    for (_, datagram) in first {
        pair.server.deliver(pair.now, pair.client.addr, datagram);
    }
    let flight = pair.server.emit(pair.now);
    pair.now += latency;
    for (_, datagram) in flight {
        pair.client.deliver(pair.now, pair.server.addr, datagram);
    }
    assert!(!pair.client.conn().is_handshaking());
    let stream = stream.unwrap_or_else(|| pair.client.conn().streams().open(Dir::Uni).unwrap());
    pair.client.emit(pair.now);
    Unconfirmed {
        pair,
        client_cid,
        zero_rtt_pn,
        stream,
    }
}

impl Unconfirmed {
    /// Writes to the stream and returns the number of the 1-RTT packet that carries it.
    fn send_data(&mut self) -> u64 {
        let conn = self.pair.client.conn();
        conn.send_stream(self.stream).write(&[7; 100]).unwrap();
        let sent = self.pair.client.emit(self.pair.now);
        sent.iter()
            .flat_map(|(_, x)| packets(x))
            .find(|x| x.long_type.is_none())
            .expect("a 1-RTT packet")
            .pn
    }

    fn receive_from_server(&mut self, frames: &[u8]) {
        let datagram = self.pair.build_1rtt(&self.client_cid, frames);
        let from = self.pair.server.addr;
        self.pair.client.deliver(self.pair.now, from, datagram);
        assert!(self.pair.client.poll_close_error().is_none());
        self.pair.client.emit(self.pair.now);
    }

    /// Runs the client's next timers and returns the long-header types of what it sent, `None` for
    /// a 1-RTT packet.
    fn probes(&mut self) -> Vec<Option<u8>> {
        let mut sent = Vec::new();
        for _ in 0..4 {
            let Some(next) = self.pair.client.conn().poll_timeout() else {
                break;
            };
            self.pair.now = self.pair.now.max(next);
            sent.extend(self.pair.client.emit(self.pair.now));
        }
        sent.iter()
            .flat_map(|(_, x)| packets(x))
            .map(|x| x.long_type)
            .collect()
    }
}

/// Application Data is not probed before the handshake is confirmed (RFC 9002 §6.2.1).
#[test]
fn client_application_pto_waits_for_handshake_done() {
    let mut client = unconfirmed_client(false);
    client.send_data();
    let probes = client.probes();
    assert!(probes.contains(&Some(2)), "Handshake probes: {probes:?}");
    assert!(!probes.contains(&None), "1-RTT probes: {probes:?}");

    client.receive_from_server(&[0x1e]);
    let probes = client.probes();
    assert!(probes.contains(&None), "1-RTT probes: {probes:?}");
    assert!(!probes.contains(&Some(2)), "Handshake probes: {probes:?}");
}

/// An ACK of a 1-RTT packet confirms the handshake without HANDSHAKE_DONE (RFC 9001 §4.1.2).
#[test]
fn client_one_rtt_ack_confirms_the_handshake() {
    let mut client = unconfirmed_client(false);
    let acked = client.send_data();
    client.send_data();
    client.receive_from_server(&ack_frame(acked));
    let probes = client.probes();
    assert!(probes.contains(&None), "1-RTT probes: {probes:?}");
    assert!(!probes.contains(&Some(2)), "Handshake probes: {probes:?}");
}

/// 0-RTT packets share the Application Data number space; acknowledging one confirms nothing.
#[test]
fn client_zero_rtt_ack_does_not_confirm_the_handshake() {
    let mut client = unconfirmed_client(true);
    let early = client.zero_rtt_pn.expect("a 0-RTT packet");
    client.send_data();
    client.receive_from_server(&ack_frame(early));
    let probes = client.probes();
    assert!(probes.contains(&Some(2)), "Handshake probes: {probes:?}");
    assert!(!probes.contains(&None), "1-RTT probes: {probes:?}");
}
