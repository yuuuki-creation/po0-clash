use std::sync::Arc;

use concord_api::{Control, ControlOptions, ControlService, EventBus};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::ErrorData;
use concord_proto::types::*;

const TAILSCALE: MeshParams = MeshParams {
    network: MeshNetwork::Tailscale,
};

fn watching() -> MeshWatchParams {
    MeshWatchParams {
        network: MeshNetwork::Tailscale,
        watch: WatchOptions::default(),
    }
}

#[tokio::test]
async fn an_unconfigured_core_reports_stopped_for_status_and_watch_and_rejects_controls() {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine, bus, ControlOptions::default());

    let status = control.mesh_status(TAILSCALE).await.unwrap();
    assert_eq!(status.network, MeshNetwork::Tailscale);
    assert_eq!(status.state, MeshState::Stopped);

    let sub = control.mesh_watch(watching()).await.unwrap();
    assert_eq!(sub.snapshot.unwrap().state, MeshState::Stopped);

    let set_err = control
        .mesh_set_exit_node(MeshExitNodeParams {
            network: MeshNetwork::Tailscale,
            exit_node: "router".into(),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&set_err.data, ErrorData::Unsupported { capability: Some(capability), .. } if capability == "exit_node_live"),
        "a host sets the exit node with an apply: {set_err:?}"
    );
    let logout_err = control.mesh_logout(TAILSCALE).await.unwrap_err();
    assert!(
        matches!(&logout_err.data, ErrorData::Unavailable { target } if target.as_deref() == Some("mesh.tailscale"))
    );
    let ping_err = control
        .mesh_ping(MeshPingParams {
            network: MeshNetwork::Tailscale,
            addr: "100.64.0.2".into(),
            timeout_ms: 1000,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&ping_err.data, ErrorData::Unavailable { target } if target.as_deref() == Some("100.64.0.2"))
    );
}
