use concord_common::{FlowMeta, InboundInfo, InboundKind};
use concord_config::Profile;

use super::*;
use crate::sniff::{Dispatcher, DispatcherConfig};
use crate::udp::tests::inner;
use crate::udp::tests::lifecycle::{GateOutbound, profile_of, test_runtime_with_profile};

fn flow_from(kind: InboundKind, network: Network) -> FlowState {
    FlowState::new(FlowMeta {
        dscp: 0,
        network,
        inbound: InboundInfo::new(kind),
        src: "10.0.0.1:40000".parse().unwrap(),
        dst: Address::new("a.test", 443),
    })
}

fn installed(tunnel: &crate::Tunnel, profile: Profile) -> Arc<Runtime> {
    let inner = tunnel.inner().clone();
    let outbound = GateOutbound::node("DIRECT", true);
    let sniffer = Dispatcher::new(DispatcherConfig::default());
    test_runtime_with_profile(tunnel, &inner, outbound, sniffer, profile)
}

/// What the flow was routed to; the rig builds every built-in as one outbound, so only the
/// name it was resolved by tells them apart.
async fn routed_to(runtime: &Runtime, mut flow: FlowState) -> String {
    let decision = route(&mut flow, runtime, &runtime.live(), Touch::No)
        .await
        .unwrap();
    decision.target
}

const APP_KINDS: [InboundKind; 5] = [
    InboundKind::Tun,
    InboundKind::Http,
    InboundKind::Socks5,
    InboundKind::Redir,
    InboundKind::TProxy,
];

#[tokio::test]
async fn a_config_that_refuses_all_rejects_every_flow_but_the_cores_own() {
    let (tunnel, _) = inner();
    let runtime = installed(&tunnel, Profile::rejected_empty());
    for kind in APP_KINDS {
        for network in [Network::Tcp, Network::Udp] {
            let exit = routed_to(&runtime, flow_from(kind, network)).await;
            assert_eq!(exit, "REJECT", "{kind:?} {network:?}");
        }
    }
    let own = flow_from(InboundKind::Inner, Network::Tcp);
    assert_ne!(routed_to(&runtime, own).await, "REJECT");

    let runtime = installed(&tunnel, profile_of("{}"));
    let app = flow_from(InboundKind::Tun, Network::Udp);
    assert_eq!(routed_to(&runtime, app).await, "DIRECT");
}
