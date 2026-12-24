//! A port table is checked against the controller address its request will leave in force.

use super::*;

const JOINED: &str = "mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n";

fn listing(port: u16) -> String {
    format!("{JOINED}    inbound: {{tcp: [{port}]}}\n")
}

struct Rig {
    control: Arc<Control>,
    home: tempfile::TempDir,
    port: u16,
}

impl Rig {
    async fn new(profile_controller: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let control = control_with(ControlOptions {
            profile_controller,
            ..ControlOptions::default()
        });
        init(&control, home.path()).await;
        Rig {
            control,
            home,
            port: port_to_bind_later(),
        }
    }

    fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn controller(&self) -> String {
        self.control.external_controller().borrow().address.clone()
    }

    async fn load(&self, profile: &str) -> Result<(), String> {
        std::fs::write(self.home.path().join("config.yaml"), profile).unwrap();
        let loaded = self
            .control
            .reload_profile_as(Origin::Host, Reload::Started);
        loaded.await.map(drop).map_err(|err| format!("{err:?}"))
    }

    async fn put(&self, profile: String) -> Result<(), String> {
        let reload = Reload::Text(profile);
        let put = self.control.reload_profile_as(Origin::Controller, reload);
        put.await.map(drop).map_err(|err| format!("{err:?}"))
    }

    async fn host_apply(&self, controller: Option<String>, tcp: Vec<i64>) -> Result<(), String> {
        std::fs::write(self.home.path().join("config.yaml"), JOINED).unwrap();
        let setup = ApplySetup {
            host: controller.map(|address| HostSettings {
                external_controller: Some(address),
                ..HostSettings::default()
            }),
            tailscale_inbound: Some(TailscaleInbound {
                tcp,
                udp: Vec::new(),
            }),
            ..ApplySetup::default()
        };
        let params = whole_with(self.home.path(), setup);
        let applied = self.control.config_apply_as(Origin::Host, params).await;
        applied.map(drop).map_err(|err| format!("{err:?}"))
    }
}

fn refused(result: Result<(), String>) {
    let text = result.expect_err("the controller's port was opened to peers");
    assert!(text.contains("external-controller"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_put_profile_is_checked_against_the_controller_that_stays() {
    let rig = Rig::new(true).await;
    let profile = format!("external-controller: {}\n", rig.address());
    rig.load(&profile).await.unwrap();
    assert_eq!(rig.controller(), rig.address());
    refused(rig.put(listing(rig.port)).await);
    assert_eq!(rig.controller(), rig.address());
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loaded_profile_is_checked_against_its_own_controller() {
    let rig = Rig::new(true).await;
    let address = rig.address();
    rig.load(&format!("external-controller: {address}\n"))
        .await
        .unwrap();
    refused(
        rig.load(&format!(
            "external-controller: {address}\n{}",
            listing(rig.port)
        ))
        .await,
    );
    rig.load(&listing(rig.port)).await.unwrap();
    assert_eq!(rig.controller(), "");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_apply_that_names_no_controller_is_checked_against_the_one_in_force() {
    let rig = Rig::new(false).await;
    rig.host_apply(Some(rig.address()), Vec::new())
        .await
        .unwrap();
    assert_eq!(rig.controller(), rig.address());
    refused(rig.host_apply(None, vec![rig.port.into()]).await);
    assert_eq!(rig.controller(), rig.address());
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_behind_one_that_sets_the_controller_is_checked_against_that_controller() {
    let rig = Rig::new(false).await;
    rig.host_apply(None, Vec::new()).await.unwrap();
    let (reached, resume) = rig.control.engine.pause_next_setup();
    let mut first = std::pin::pin!(rig.host_apply(Some(rig.address()), Vec::new()));
    tokio::select! {
        ended = &mut first => panic!("the first apply did not stop: {ended:?}"),
        reached = reached => reached.unwrap(),
    }
    assert_eq!(rig.controller(), "");

    let mut second = std::pin::pin!(rig.host_apply(None, vec![rig.port.into()]));
    let early = tokio::time::timeout(Duration::from_millis(300), second.as_mut()).await;
    assert!(
        early.is_err(),
        "the second apply did not wait for the first"
    );
    resume.send(()).unwrap();
    let (first, second) = tokio::join!(first, second);
    first.unwrap();
    refused(second);
    assert_eq!(rig.controller(), rig.address());
    let in_force = rig.control.engine.peer_ports_in_force().await.unwrap();
    assert!(in_force.is_empty(), "{in_force:?}");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_apply_is_checked_against_the_controller_it_sends() {
    let rig = Rig::new(false).await;
    rig.host_apply(None, Vec::new()).await.unwrap();
    refused(
        rig.host_apply(Some(rig.address()), vec![rig.port.into()])
            .await,
    );
    assert_eq!(rig.controller(), "");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_apply_that_turns_the_controller_off_may_list_its_port() {
    let rig = Rig::new(false).await;
    rig.host_apply(Some(rig.address()), Vec::new())
        .await
        .unwrap();
    rig.host_apply(Some(String::new()), vec![rig.port.into()])
        .await
        .unwrap();
    assert_eq!(rig.controller(), "");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_table_is_refused_whole_before_anything_is_applied() {
    let rig = Rig::new(false).await;
    for tcp in [vec![0], vec![22, 22], vec![22, 1], vec![70000]] {
        let setup = ApplySetup {
            tailscale_inbound: Some(TailscaleInbound {
                tcp: tcp.clone(),
                udp: Vec::new(),
            }),
            ..ApplySetup::default()
        };
        let params = whole_with(rig.home.path(), setup);
        let err = rig.control.config_apply_as(Origin::Host, params).await;
        let text = err.unwrap_err().message;
        assert!(text.contains("tailscaleInbound.tcp"), "{tcp:?}: {text}");
    }
    rig.control.shutdown().await;
}

impl Rig {
    async fn patch(&self, patch: serde_json::Value) -> Result<(), String> {
        let patch: ConfigPatchParams = serde_json::from_value(patch).unwrap();
        let patched = self.control.config_patch(patch).await;
        patched.map(drop).map_err(|err| format!("{err:?}"))
    }

    async fn mixed_port(&self) -> u16 {
        let general = self.control.config_general(Empty {}).await.unwrap();
        general.mixed_port
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_patch_is_checked_against_the_ports_peers_reach() {
    let rig = Rig::new(false).await;
    rig.host_apply(None, vec![rig.port.into()]).await.unwrap();
    let header = rig.home.path().join("accepted.json");
    let saved = std::fs::read(&header).unwrap();
    let before = rig.mixed_port().await;

    let onto_listed = rig.patch(serde_json::json!({"mixedPort": rig.port})).await;
    let text = onto_listed.unwrap_err();
    assert!(text.contains("tailscale inbound tcp port"), "{text}");
    refused(
        rig.patch(serde_json::json!({"externalController": rig.address()}))
            .await,
    );
    assert_eq!(rig.mixed_port().await, before);
    assert_eq!(rig.controller(), "");
    assert_eq!(
        std::fs::read(&header).unwrap(),
        saved,
        "a refused patch saves nothing"
    );

    let elsewhere = port_to_bind_later();
    rig.patch(serde_json::json!({"mixedPort": elsewhere}))
        .await
        .unwrap();
    assert_eq!(rig.mixed_port().await, elsewhere);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_patch_of_a_profile_the_core_owns_is_checked_against_its_listed_ports() {
    let rig = Rig::new(true).await;
    rig.load(&listing(rig.port)).await.unwrap();
    let before = rig.mixed_port().await;
    let onto_listed = rig.patch(serde_json::json!({"mixedPort": rig.port})).await;
    let text = onto_listed.unwrap_err();
    assert!(text.contains("tailscale inbound tcp port"), "{text}");
    assert_eq!(rig.mixed_port().await, before);
    rig.control.shutdown().await;
}

impl Rig {
    /// The core a host starts again on this home, replaying the saved apply without credentials.
    async fn replayed(self) -> Self {
        self.control.shutdown().await;
        let control = control_with(ControlOptions::default());
        init(&control, self.home.path()).await;
        let source = ApplySource::Replay(ReplaySource::default());
        control
            .config_apply_as(Origin::Host, ConfigApplyParams { source })
            .await
            .unwrap();
        Rig { control, ..self }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_controller_replayed_without_its_secret_holds_no_port() {
    let rig = Rig::new(false).await;
    rig.host_apply(Some(rig.address()), Vec::new())
        .await
        .unwrap();
    let rig = rig.replayed().await;
    assert_eq!(rig.controller(), "");
    rig.host_apply(None, vec![rig.port.into()]).await.unwrap();
    assert_eq!(rig.controller(), "");
    let in_force = rig.control.engine.peer_ports_in_force().await.unwrap();
    assert!(!in_force.is_empty(), "{in_force:?}");
    rig.patch(serde_json::json!({"mode": "global"}))
        .await
        .unwrap();
    rig.control.shutdown().await;
}
