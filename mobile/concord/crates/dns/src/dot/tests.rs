use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Wake, Waker};

use super::*;
use crate::dialer::{Shared, Via};
use crate::tests::support::{Sink, deps, up};

fn client(url: &str) -> DotClient {
    let connector = Connector::new(
        Arc::new(Shared::of(&deps(&Arc::new(Sink::default())))),
        Via::Named("unavailable".to_string()),
        None,
    );
    DotClient::new(
        "localhost".to_string(),
        853,
        Arc::new(connector),
        &Params(&up(url)),
    )
    .unwrap()
}

#[tokio::test]
async fn a_dot_upstream_with_reuse_disabled_keeps_no_connection() {
    let client = client("tls://localhost#disable-reuse=true");
    let (socket, _peer) = tokio::io::duplex(64);
    let ticket = lock(&client.idle).resets.ticket();
    client.put_idle(Box::new(socket), ticket);
    assert!(lock(&client.idle).conns.is_empty());
}

#[tokio::test]
async fn reset_never_leaves_an_old_idle_connection_beside_a_new_ticket() {
    struct Observer(DotClient, AtomicBool);
    impl Wake for Observer {
        fn wake(self: Arc<Self>) {
            // Runs inside the reset's bump: a checkout able to lock here would take the new
            // ticket with whatever is still pooled.
            let exposed = self
                .0
                .idle
                .try_lock()
                .is_ok_and(|idle| !idle.conns.is_empty());
            self.1.store(exposed, Ordering::Relaxed);
        }
    }

    let client = client("tls://localhost");
    let (socket, _peer) = tokio::io::duplex(64);
    lock(&client.idle).conns.push(Box::new(socket));

    let observer = Arc::new(Observer(client, AtomicBool::new(false)));
    let resets = lock(&observer.0.idle).resets.clone();
    let mut dial =
        std::pin::pin!(resets.dial(resets.ticket(), std::future::pending::<io::Result<()>>()));
    let waker = Waker::from(observer.clone());
    assert!(
        dial.as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    observer.0.reset();
    assert!(!observer.1.load(Ordering::Relaxed));
    assert!(lock(&observer.0.idle).conns.is_empty());
}
