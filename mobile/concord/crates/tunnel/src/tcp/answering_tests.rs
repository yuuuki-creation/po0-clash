use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use concord_common::packet::PacketSession;
use concord_common::sync::lock;
use concord_common::{
    Address, Answer, BoxStream, DialCx, FlowHandler as _, FlowMeta, InboundInfo, InboundKind,
    IpVersion, Network, NullSink, Outbound, OutboundInfo, OutboundKind, Special, Stream,
};
use concord_net::LoopbackGuard;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::Notify;
use tokio::time::timeout;

use crate::runtime::Tunnel;
use crate::table::ConnTable;
use crate::udp::tests::lifecycle::test_runtime;

const WITHIN: Duration = Duration::from_secs(5);

/// A DIRECT node whose dial waits for `open`, then fails with `fail` or hands out a pipe.
struct Held {
    info: OutboundInfo,
    entered: Notify,
    open: Notify,
    fail: Option<io::ErrorKind>,
    far: Mutex<Option<DuplexStream>>,
}

impl Held {
    fn arc(fail: Option<io::ErrorKind>) -> Arc<Self> {
        Arc::new(Held {
            info: OutboundInfo {
                name: Arc::from("DIRECT"),
                kind: OutboundKind::Direct,
                addr: Arc::from(""),
                udp: false,
                provider: None,
                ip_version: IpVersion::Dual,
            },
            entered: Notify::new(),
            open: Notify::new(),
            fail,
            far: Mutex::new(None),
        })
    }
}

#[async_trait::async_trait]
impl Outbound for Held {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    async fn connect(&self, _cx: &DialCx<'_>, _dst: &Address) -> io::Result<BoxStream> {
        self.entered.notify_one();
        self.open.notified().await;
        if let Some(kind) = self.fail {
            return Err(io::Error::new(kind, "held"));
        }
        let (near, far) = tokio::io::duplex(64);
        *lock(&self.far) = Some(far);
        Ok(Box::new(near))
    }

    async fn associate(
        &self,
        _cx: &DialCx<'_>,
        _hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// The client's stream, noting each read and flush the tunnel makes on it.
struct Watched {
    inner: DuplexStream,
    seen: Arc<Mutex<Vec<&'static str>>>,
}

impl AsyncRead for Watched {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        lock(&this.seen).push("read");
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Watched {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, data)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        lock(&this.seen).push("flush");
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        lock(&this.seen).push("shutdown");
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

impl Stream for Watched {
    concord_common::stream_policy!(default: all);
}

#[derive(Default)]
struct Refused {
    kind: Mutex<Option<io::ErrorKind>>,
    done: Notify,
}

struct Recorder(Arc<Refused>);

impl Answer for Recorder {
    fn refuse(&self, err: &io::Error) {
        *lock(&self.0.kind) = Some(err.kind());
        self.0.done.notify_one();
    }
}

struct Flow {
    tunnel: Tunnel,
    held: Arc<Held>,
    client: DuplexStream,
    seen: Arc<Mutex<Vec<&'static str>>>,
    refused: Arc<Refused>,
}

fn answering(fail: Option<io::ErrorKind>) -> Flow {
    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let held = Held::arc(fail);
    let _runtime = test_runtime(&tunnel, tunnel.inner(), held.clone());
    let mut inbound = InboundInfo::new(InboundKind::Socks5);
    inbound.special = Some(Arc::new(Special {
        proxy: Some(Arc::from("DIRECT")),
        rules: None,
    }));
    let meta = FlowMeta {
        dscp: 0,
        network: Network::Tcp,
        inbound,
        src: std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
        dst: Address::new("192.0.2.1", 80),
    };
    let (client, far) = tokio::io::duplex(64);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let refused = Arc::new(Refused::default());
    let stream = Watched {
        inner: far,
        seen: seen.clone(),
    };
    tunnel.handle_tcp_answering(meta, Box::new(stream), Box::new(Recorder(refused.clone())));
    Flow {
        tunnel,
        held,
        client,
        seen,
        refused,
    }
}

#[tokio::test]
async fn an_answering_flow_is_not_read_while_it_dials_and_is_flushed_once_connected() {
    let mut flow = answering(None);
    flow.client.write_all(b"early").await.unwrap();
    timeout(WITHIN, flow.held.entered.notified()).await.unwrap();
    tokio::time::sleep(super::FIRST_BYTES_WINDOW * 2).await;
    assert!(lock(&flow.seen).is_empty(), "{:?}", lock(&flow.seen));

    flow.held.open.notify_one();
    let mut far = timeout(WITHIN, async {
        loop {
            if let Some(far) = lock(&flow.held.far).take() {
                return far;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut early = [0; 5];
    timeout(WITHIN, far.read_exact(&mut early))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&early, b"early");
    assert_eq!(lock(&flow.seen).first(), Some(&"flush"));
    assert!(lock(&flow.refused.kind).is_none());
    drop(flow.tunnel);
}

#[tokio::test]
async fn an_answering_flow_that_cannot_connect_is_refused_with_the_dial_error_and_shut_down() {
    let mut flow = answering(Some(io::ErrorKind::ConnectionRefused));
    flow.held.open.notify_one();
    timeout(WITHIN, flow.refused.done.notified()).await.unwrap();
    assert_eq!(
        *lock(&flow.refused.kind),
        Some(io::ErrorKind::ConnectionRefused)
    );
    let mut rest = Vec::new();
    timeout(WITHIN, flow.client.read_to_end(&mut rest))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*lock(&flow.seen), ["shutdown"]);
    drop(flow.tunnel);
}
