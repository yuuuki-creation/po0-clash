use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use concord_embed::{Core, EmbedOptions, ThreadHook};
use concord_engine::{HostProfile, Platform};
use concord_ffi::Receiver;
use concord_platform::NativePlatform;
use serde_json::{Value, json};

struct Tap(Sender<Vec<u8>>);

impl Receiver for Tap {
    fn deliver(&mut self, message: Vec<u8>) -> bool {
        self.0.send(message).is_ok()
    }
}

#[test]
fn hello_reports_the_host_profile_and_the_hosts_capabilities() {
    let options = EmbedOptions {
        host: HostProfile {
            platform: Platform::Ohos,
            ..HostProfile::android()
        },
        capabilities: &["tun.inherited", "host.protect"],
        workers: None,
    };
    let (core, _) = Core::new(options, None, NativePlatform::new, |_, _| {}).unwrap();
    let (sender, inbox) = channel();
    let session = core.hub().open(Box::new(Tap(sender)));
    let hello = json!({"id": 1, "method": "core.hello", "params": {
        "protocol": {"min": 1, "max": 1},
        "client": {"name": "test", "version": "0"}}});
    assert!(core.hub().send(session, hello.to_string().as_bytes()));
    let reply: Value =
        serde_json::from_slice(&inbox.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
    assert_eq!(reply["result"]["platform"]["os"], "ohos");
    assert_eq!(reply["result"]["platform"]["privileged"], false);
    assert_eq!(
        reply["result"]["platform"]["capabilities"],
        json!(["tun.inherited", "host.protect"])
    );
}

#[test]
fn the_requested_workers_start_and_each_runs_the_hook() {
    let started = Arc::new(AtomicUsize::new(0));
    let count = started.clone();
    let hook: ThreadHook = Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let options = EmbedOptions {
        host: HostProfile::native(),
        capabilities: &[],
        workers: NonZeroUsize::new(3),
    };
    let (core, _) = Core::new(options, Some(hook), NativePlatform::new, |_, _| {}).unwrap();
    // Workers start on their own threads; blocking threads could only add to the count.
    let deadline = Instant::now() + Duration::from_secs(10);
    while started.load(Ordering::SeqCst) < 3 {
        assert!(Instant::now() < deadline, "the workers did not start");
        std::thread::yield_now();
    }
    drop(core);
}

#[test]
fn the_platform_is_built_after_the_runtime() {
    let options = EmbedOptions {
        host: HostProfile::native(),
        capabilities: &[],
        workers: NonZeroUsize::new(1),
    };
    let mut on_the_runtime = false;
    let platform = || {
        on_the_runtime = tokio::runtime::Handle::try_current().is_ok();
        NativePlatform::new()
    };
    Core::new(options, None, platform, |_, _| {}).unwrap();
    assert!(on_the_runtime);
}
