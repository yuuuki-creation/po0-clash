//! Alone in its binary: a start replaces the process's panic hook, subscriber and hub.

use std::io;
use std::sync::{Arc, Mutex};

use concord_common::sync::lock;
use concord_embed::{Core, EmbedOptions, Log, Process};
use concord_engine::HostProfile;
use concord_platform::NativePlatform;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn info(message: &str) {
    lock(&LINES).push(format!("info: {message}"));
}

fn error(message: &str) {
    lock(&LINES).push(format!("error: {message}"));
}

struct Host(Core);

impl AsRef<Core> for Host {
    fn as_ref(&self) -> &Core {
        &self.0
    }
}

fn build() -> io::Result<Host> {
    let options = EmbedOptions {
        host: HostProfile::native(),
        capabilities: &[],
        workers: None,
    };
    Core::new(options, None, NativePlatform::new, |_, _| {}).map(|(core, _)| Host(core))
}

#[test]
fn only_a_successful_first_start_installs_the_core() {
    let log = Log { info, error };

    let failing = Process::<Host>::new();
    assert!(!failing.start(log, || Err(io::Error::other("no threads"))));
    assert!(!failing.start(log, || unreachable!("a failed start is not retried")));
    assert!(failing.get().is_none());
    assert!(concord_ffi::hub().is_none());

    let running = Process::new();
    assert!(running.start(log, build));
    assert!(running.start(log, || unreachable!("the core is built once")));
    let installed = concord_ffi::hub().expect("the hub is installed");
    assert!(Arc::ptr_eq(installed, running.get().unwrap().0.hub()));

    let _ = std::panic::take_hook();
    assert_eq!(
        lock(&LINES).first().map(String::as_str),
        Some("error: runtime: no threads")
    );
}
