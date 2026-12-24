use async_trait::async_trait;
use concord_common::BoxStream;

use super::lifecycle::{GateOutbound, profile_of, quic_dispatcher, test_runtime_with_profile};
use super::*;
use crate::intercept::{ConnInterceptor, InterceptFlow, Offer};
use crate::sniff::testdata::QUIC_NGINX;
use crate::sniff::{Dispatcher, DispatcherConfig};

const ADDRESS: &str = "192.0.2.1";
const SNI: &str = "quic.nginx.org";

struct Blocker {
    listed: &'static str,
    asked: Mutex<Vec<(String, Instant)>>,
}

#[async_trait]
impl ConnInterceptor for Blocker {
    async fn offer(&self, _: &InterceptFlow, _: BoxStream, _: Vec<u8>) -> Offer {
        unreachable!()
    }

    fn drop_quic(&self, flow: &InterceptFlow) -> bool {
        let name = match (flow.name.rule(), flow.dst_ip) {
            (Some(host), _) => host.to_string(),
            (None, ip) => ip.map(|ip| ip.to_string()).unwrap_or_default(),
        };
        let drop = name == self.listed;
        lock(&self.asked).push((name, Instant::now()));
        drop
    }
}

#[derive(Debug, PartialEq)]
struct Seen {
    /// What each decision was asked about, and whether it waited out the sniffer.
    asked: Vec<(String, bool)>,
    dials: usize,
    flows: usize,
}

async fn send_to(listed: &'static str, sniffer: Dispatcher, rounds: &[&[Vec<u8>]]) -> Seen {
    let (tunnel, inner) = inner();
    let outbound = GateOutbound::arc(false, []);
    // A forwarded flow is sent to the name it was sniffed as, which must not be looked up
    // on the network.
    let hosts = profile_of(&format!("hosts: {{{SNI}: {ADDRESS}}}"));
    let _runtime = test_runtime_with_profile(&tunnel, &inner, outbound.clone(), sniffer, hosts);
    let blocker = Arc::new(Blocker {
        listed,
        asked: Mutex::default(),
    });
    tunnel.set_interceptor(blocker.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let inbound = InboundInfo::new(InboundKind::Socks5);
    let mut asked = Vec::new();
    for round in rounds {
        let sent = Instant::now();
        for payload in *round {
            let flow = UdpFlow {
                inbound: &inbound,
                src: source(),
                conn: 0,
                dst: Address::Socket(SocketAddr::new(ADDRESS.parse().unwrap(), 443)),
                dscp: 0,
            };
            handle(&inner, flow, UdpPayload::Borrowed(payload), &reply);
        }
        sleep(QUIC_WAIT * 2).await;
        asked.extend(
            lock(&blocker.asked)
                .drain(..)
                .map(|(name, at)| (name, at - sent >= QUIC_WAIT)),
        );
    }
    Seen {
        asked,
        dials: outbound.dials.load(Ordering::SeqCst),
        flows: inner.nat.flows.len(),
    }
}

fn client_hello() -> Vec<Vec<u8>> {
    QUIC_NGINX[..2]
        .iter()
        .map(|packet| hex::decode(packet).unwrap())
        .collect()
}

fn blocked(name: &str, waited: bool) -> Seen {
    Seen {
        asked: vec![(name.to_string(), waited)],
        dials: 0,
        flows: 0,
    }
}

fn forwarded(name: &str, waited: bool) -> Seen {
    Seen {
        asked: vec![(name.to_string(), waited)],
        dials: 1,
        flows: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn quic_to_an_unlisted_address_is_dropped_by_its_listed_server_name() {
    let hello = client_hello();
    let seen = send_to(SNI, quic_dispatcher(), &[&hello]).await;
    assert_eq!(seen, blocked(SNI, false));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_quic_flow_is_sniffed_and_dropped_again_when_retransmitted() {
    let hello = client_hello();
    let seen = send_to(SNI, quic_dispatcher(), &[&hello, &hello]).await;
    assert_eq!(
        seen,
        Seen {
            asked: vec![(SNI.to_string(), false); 2],
            dials: 0,
            flows: 0,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn quic_with_an_unlisted_server_name_is_forwarded() {
    let hello = client_hello();
    let seen = send_to("other.test", quic_dispatcher(), &[&hello]).await;
    assert_eq!(seen, forwarded(SNI, false));
}

#[tokio::test(start_paused = true)]
async fn a_failed_quic_sniff_leaves_the_decision_to_the_address() {
    let short_header = [vec![0x40; 32]];
    let seen = send_to(SNI, quic_dispatcher(), &[&short_header]).await;
    assert_eq!(seen, forwarded(ADDRESS, false));
    let seen = send_to(ADDRESS, quic_dispatcher(), &[&short_header]).await;
    assert_eq!(seen, blocked(ADDRESS, false));
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_quic_sniff_leaves_the_decision_to_the_address() {
    let partial = [client_hello().swap_remove(0)];
    let seen = send_to(SNI, quic_dispatcher(), &[&partial]).await;
    assert_eq!(seen, forwarded(ADDRESS, true));
    let seen = send_to(ADDRESS, quic_dispatcher(), &[&partial]).await;
    assert_eq!(seen, blocked(ADDRESS, true));
}

#[tokio::test(start_paused = true)]
async fn without_a_quic_sniffer_the_decision_is_by_the_address() {
    let first = [client_hello().swap_remove(0)];
    let off = || Dispatcher::new(DispatcherConfig::default());
    let seen = send_to(SNI, off(), &[&first]).await;
    assert_eq!(seen, forwarded(ADDRESS, false));
    let seen = send_to(ADDRESS, off(), &[&first]).await;
    assert_eq!(seen, blocked(ADDRESS, false));
}
