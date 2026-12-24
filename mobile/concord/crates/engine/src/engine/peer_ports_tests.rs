use std::collections::BTreeMap;
use std::sync::Arc;

use concord_common::CoreOptions;
use concord_common::Origin;
use concord_common::mesh::InboundPorts;

use super::super::tests::{quiet_config, setup_request};
use super::super::{Engine, ProfileSource, SetupRequest};
use super::PeerAdmission;
use crate::error::Failure;

struct Rig {
    engine: Arc<Engine>,
    home: tempfile::TempDir,
}

const JOINED: &str = "mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n";

fn with_table(table: &str, rest: &str) -> String {
    format!("{JOINED}    inbound: {table}\n{rest}")
}

fn ports(tcp: &[u16], udp: &[u16]) -> InboundPorts {
    InboundPorts {
        tcp: tcp.iter().copied().collect(),
        udp: udp.iter().copied().collect(),
    }
}

impl Rig {
    async fn new(standalone: bool) -> Self {
        let engine = Engine::new(quiet_config());
        engine.set_profile_controller(standalone);
        let home = tempfile::tempdir().unwrap();
        engine
            .init_async(home.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        Rig { engine, home }
    }

    async fn apply(&self, profile: &str, admission: PeerAdmission) -> Result<(), Failure> {
        std::fs::write(self.home.path().join("config.yaml"), profile).unwrap();
        let ticket = self.engine.life_ticket().unwrap();
        self.engine
            .setup_admitting(ticket, Origin::Host, setup_request(), None, None, admission)
            .await
            .map(drop)
    }

    async fn standalone(&self, profile: &str) -> Result<(), Failure> {
        std::fs::write(self.home.path().join("config.yaml"), profile).unwrap();
        self.engine
            .setup(SetupRequest {
                source: ProfileSource::Started,
                selected: BTreeMap::new(),
                options: CoreOptions::default(),
            })
            .await
    }

    async fn committed(&self) -> Option<InboundPorts> {
        let ticket = self.engine.life_ticket().unwrap();
        let state = self.engine.admitted(ticket).await.unwrap();
        state.as_ref().map(|applied| applied.peer_ports.clone())
    }
}

/// A controller at `address`, as a host asks for one and as a core's own profile names one.
fn controller_at(address: &str) -> PeerAdmission {
    let host_controller = crate::accepted::ControllerPatch {
        address: Some(address.to_owned()),
        ..Default::default()
    };
    PeerAdmission {
        host_controller,
        ..PeerAdmission::default()
    }
}

fn refused(result: Result<(), Failure>, naming: &str) {
    let text = result.expect_err(naming).to_string();
    assert!(text.contains(naming), "{text}");
}

#[tokio::test]
async fn a_core_that_owns_its_profile_takes_the_ports_from_it() {
    let rig = Rig::new(true).await;
    let profile = with_table("{tcp: [22, 3389], udp: [3389]}", "");
    rig.standalone(&profile).await.unwrap();
    assert_eq!(rig.committed().await, Some(ports(&[22, 3389], &[3389])));
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_profile_without_a_table_opens_nothing() {
    let rig = Rig::new(true).await;
    rig.standalone(JOINED).await.unwrap();
    assert_eq!(rig.committed().await, Some(ports(&[], &[])));
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_wrong_table_rejects_the_profile_and_keeps_the_one_in_force() {
    let rig = Rig::new(true).await;
    rig.standalone(&with_table("{tcp: [22]}", ""))
        .await
        .unwrap();
    for table in ["{tcp: [0]}", "{tcp: [22, 22]}", "{tcp: [1]}"] {
        let result = rig.standalone(&with_table(table, "")).await;
        refused(result, "mesh.tailscale.inbound");
        assert_eq!(rig.committed().await, Some(ports(&[22], &[])), "{table}");
    }
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_hosts_core_takes_the_ports_from_the_request_alone() {
    let rig = Rig::new(false).await;
    let profile = with_table("{tcp: [22], udp: [53]}", "");
    let admission = PeerAdmission {
        host_ports: ports(&[8022], &[]),
        ..PeerAdmission::default()
    };
    rig.apply(&profile, admission).await.unwrap();
    assert_eq!(rig.committed().await, Some(ports(&[8022], &[])));
    rig.apply(&profile, PeerAdmission::default()).await.unwrap();
    assert_eq!(rig.committed().await, Some(ports(&[], &[])));
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_hosts_core_warns_about_a_profile_table_and_does_not_read_it() {
    let rig = Rig::new(false).await;
    let profile = with_table("{tcp: not-even-a-list}", "");
    rig.apply(&profile, PeerAdmission::default()).await.unwrap();
    let warnings = rig.engine.warnings.load_full();
    let warned = warnings
        .read()
        .iter()
        .any(|warning| warning.path() == "mesh.tailscale.inbound");
    assert!(warned);
    assert_eq!(rig.committed().await, Some(ports(&[], &[])));
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_port_one_of_the_listeners_holds_is_refused_and_nothing_changes() {
    let rig = Rig::new(true).await;
    rig.standalone(&with_table("{tcp: [22]}", ""))
        .await
        .unwrap();
    for (listeners, table, naming) in [
        ("mixed-port: 17890\n", "{tcp: [17890]}", "tcp port 17890"),
        ("socks-port: 17891\n", "{tcp: [17891]}", "tcp port 17891"),
        ("port: 17892\n", "{tcp: [17892]}", "tcp port 17892"),
        ("redir-port: 17893\n", "{udp: [17893]}", "udp port 17893"),
        ("tproxy-port: 17894\n", "{udp: [17894]}", "udp port 17894"),
        (
            "listeners:\n  - {name: in, type: http, port: 17895}\n",
            "{tcp: [17895]}",
            "tcp port 17895",
        ),
        (
            "tunnels:\n  - {network: [udp], address: '127.0.0.1:17896', target: '1.1.1.1:53'}\n",
            "{udp: [17896]}",
            "udp port 17896",
        ),
        (
            "dns: {enable: true, listen: '127.0.0.1:17897', nameserver: [1.1.1.1]}\n",
            "{tcp: [17897]}",
            "tcp port 17897",
        ),
        (
            "dns: {enable: true, listen: '127.0.0.1:17898', nameserver: [1.1.1.1]}\n",
            "{udp: [17898]}",
            "udp port 17898",
        ),
    ] {
        refused(rig.standalone(&with_table(table, listeners)).await, naming);
        assert_eq!(rig.committed().await, Some(ports(&[22], &[])), "{naming}");
    }
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_port_held_for_the_other_protocol_only_is_free() {
    let rig = Rig::new(true).await;
    for (listeners, table) in [
        ("port: 17892\n", "{udp: [17892]}"),
        (
            "tunnels:\n  - {network: [udp], address: '127.0.0.1:17896', target: '1.1.1.1:53'}\n",
            "{tcp: [17896]}",
        ),
    ] {
        rig.standalone(&with_table(table, listeners)).await.unwrap();
    }
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_table_without_a_node_is_not_checked() {
    let rig = Rig::new(true).await;
    let profile = "mixed-port: 17890\nmesh:\n  tailscale:\n    inbound: {tcp: [17890]}\n";
    rig.standalone(profile).await.unwrap();
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn the_controllers_port_is_held_however_its_address_is_written() {
    for address in [
        "127.0.0.1:19090",
        ":19090",
        "localhost:19090",
        "[::1]:19090",
    ] {
        let rig = Rig::new(false).await;
        let admission = PeerAdmission {
            host_ports: ports(&[19090], &[]),
            ..controller_at(address)
        };
        refused(rig.apply(JOINED, admission).await, "external-controller");
        assert_eq!(rig.committed().await, None, "{address}");
        rig.engine.shutdown().await;
    }
}

#[tokio::test]
async fn no_controller_holds_no_port() {
    let rig = Rig::new(false).await;
    let admission = PeerAdmission {
        host_ports: ports(&[19090], &[]),
        ..controller_at("")
    };
    rig.apply(JOINED, admission).await.unwrap();
    rig.engine.shutdown().await;
}
