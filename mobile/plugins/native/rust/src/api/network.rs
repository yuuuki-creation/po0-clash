use crate::frb_generated::StreamSink;
use flutter_rust_bridge::for_generated::SseCodec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkState {
    pub wifi: bool,
    pub vpn: bool,
    /// Names the desktop's default uplink, its gateway and its networks, and the sleep it was
    /// read after; `None` without a default route. Compared for equality only.
    pub uplink: Option<String>,
}

pub fn network_changes(sink: StreamSink<NetworkState, SseCodec>) {
    crate::network::listen(sink)
}
