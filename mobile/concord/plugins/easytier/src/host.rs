//! What easytier-core asks of its host, each answered by a callback. The mapping of purposes and
//! the facts left empty follow mihomo's host (`component/easytier/platform.go`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use concord_easytier_abi as abi;
use easytier_core::connectivity::composite::{ConnectorEnvironment, ConnectorRuntime};
use easytier_core::connectivity::transport::ConnectedByteStream;
use easytier_core::host::dns::{DnsQuery, DnsRecordResolver, DnsResolver, DnsSrvRecord};
use easytier_core::socket::tcp::{
    TcpConnectOptions, TcpListenOptions, TcpListenPurpose, TcpSocketPurpose,
    VirtualTcpListenerFactory, VirtualTcpSocketFactory,
};
use easytier_core::socket::udp::{PreferredIpv6Source, UdpBindOptions, VirtualUdpSocketFactory};
use easytier_core::socket::{IpVersion, SocketContext};
use easytier_proto::peer_rpc::GetIpListResponse;
use url::Url;

use crate::core::Core;
use crate::socket::{Listener, Tcp, Udp};

pub(crate) struct Host(pub(crate) Arc<Core>);

fn unspecified(context: &SocketContext, only_v6: bool) -> SocketAddr {
    let ip: IpAddr = if only_v6 || context.ip_version == IpVersion::V6 {
        Ipv6Addr::UNSPECIFIED.into()
    } else {
        Ipv4Addr::UNSPECIFIED.into()
    };
    SocketAddr::new(ip, 0)
}

#[async_trait]
impl VirtualTcpSocketFactory for Host {
    type Socket = Tcp;

    async fn connect_tcp(&self, options: TcpConnectOptions) -> anyhow::Result<Tcp> {
        anyhow::ensure!(
            options.purpose != TcpSocketPurpose::FakeTcp,
            "FakeTCP is not supported"
        );
        let remote = options.remote_addr;
        let Some((handle, _)) = self.0.open(abi::TCP_CONNECT, remote) else {
            anyhow::bail!("a connection to {remote} could not be opened");
        };
        Ok(Tcp::connect(handle).await?)
    }
}

#[async_trait]
impl VirtualTcpListenerFactory for Host {
    type Listener = Listener;

    async fn bind_tcp(&self, options: TcpListenOptions) -> anyhow::Result<Arc<Listener>> {
        let external = matches!(
            options.purpose,
            TcpListenPurpose::DirectConnect | TcpListenPurpose::ManualConnect
        );
        let mut kind = if external {
            abi::TCP_LISTEN
        } else {
            abi::TCP_RESERVE
        };
        let bind = &options.bind;
        if bind.reuse_port || bind.reuse_addr == Some(true) {
            kind |= abi::REUSE;
        }
        let asked = bind
            .local_addr
            .unwrap_or_else(|| unspecified(&bind.context, bind.only_v6));
        let Some((handle, local)) = self.0.open(kind, asked) else {
            anyhow::bail!("a TCP listener on {asked} could not be opened");
        };
        Ok(Arc::new(Listener { handle, local }))
    }
}

#[async_trait]
impl VirtualUdpSocketFactory for Host {
    type Socket = Udp;

    async fn bind_udp(&self, options: UdpBindOptions) -> anyhow::Result<Arc<Udp>> {
        let asked = options
            .local_addr
            .unwrap_or_else(|| unspecified(&options.context, options.only_v6));
        let Some((handle, local)) = self.0.open(abi::UDP, asked) else {
            anyhow::bail!("a UDP socket on {asked} could not be opened");
        };
        Ok(Arc::new(Udp { handle, local }))
    }
}

#[async_trait]
impl ConnectorRuntime for Host {
    async fn connect_byte_stream(&self, url: &Url) -> anyhow::Result<ConnectedByteStream<Tcp>> {
        anyhow::bail!("{} peers are not supported", url.scheme())
    }

    async fn local_addr_for_remote(
        &self,
        remote_addr: SocketAddr,
        _context: SocketContext,
    ) -> anyhow::Result<SocketAddr> {
        self.0
            .local_addr_for(remote_addr)
            .ok_or_else(|| anyhow::anyhow!("no local address reaches {remote_addr}"))
    }

    async fn collect_ip_addrs(&self, _context: &SocketContext) -> GetIpListResponse {
        GetIpListResponse::default()
    }

    async fn preferred_ipv6_source(
        &self,
        _ip: Ipv6Addr,
        _context: SocketContext,
    ) -> Option<PreferredIpv6Source> {
        None
    }
}

impl Host {
    async fn ask(&self, kind: i32, name: &str) -> anyhow::Result<String> {
        self.0.lookup(kind, name).await.map_err(anyhow::Error::msg)
    }
}

#[async_trait]
impl DnsResolver for Host {
    async fn resolve(&self, query: DnsQuery) -> anyhow::Result<Vec<IpAddr>> {
        if let Ok(ip) = query.host.parse::<IpAddr>() {
            return Ok(vec![ip.to_canonical()]);
        }
        let kind = match query.context.ip_version {
            IpVersion::V4 => abi::DNS_V4,
            IpVersion::V6 => abi::DNS_V6,
            IpVersion::Both => abi::DNS_BOTH,
        };
        let answer = self.ask(kind, &query.host).await?;
        answer
            .lines()
            .map(|line| Ok(line.parse::<IpAddr>()?))
            .collect()
    }
}

#[async_trait]
impl DnsRecordResolver for Host {
    async fn resolve_txt(&self, query: DnsQuery) -> anyhow::Result<String> {
        self.ask(abi::DNS_TXT, &query.host).await
    }

    async fn resolve_srv(&self, query: DnsQuery) -> anyhow::Result<Vec<DnsSrvRecord>> {
        let answer = self.ask(abi::DNS_SRV, &query.host).await?;
        answer
            .lines()
            .map(|line| {
                srv(line)
                    .ok_or_else(|| anyhow::anyhow!("a malformed SRV answer for {}", query.host))
            })
            .collect()
    }
}

fn srv(line: &str) -> Option<DnsSrvRecord> {
    let mut fields = line.split(' ');
    Some(DnsSrvRecord {
        priority: fields.next()?.parse().ok()?,
        weight: fields.next()?.parse().ok()?,
        port: fields.next()?.parse().ok()?,
        target: fields.next()?.to_string(),
    })
}

pub(crate) struct Environment;

impl ConnectorEnvironment for Environment {
    fn socket_context(&self) -> SocketContext {
        SocketContext::default()
    }

    fn mapped_listeners(&self) -> Vec<Url> {
        Vec::new()
    }

    fn is_local_ip(&self, _ip: &IpAddr) -> bool {
        false
    }
}
