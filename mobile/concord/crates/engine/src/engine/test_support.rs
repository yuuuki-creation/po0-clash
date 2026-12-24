use std::sync::Arc;

use concord_common::sync::lock;

use super::Engine;

impl Engine {
    /// Stops the next setup after its peer ports are checked, under the config guard, until the sender is used.
    pub fn pause_next_setup(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (resume, resume_rx) = tokio::sync::oneshot::channel();
        *lock(&self.pause_after_setup_read_before_prepare) = Some((entered_tx, resume_rx));
        (entered, resume)
    }

    pub async fn peer_ports_in_force(&self) -> Option<concord_common::mesh::InboundPorts> {
        let state = self.state.lock().await;
        state.as_ref().map(|applied| applied.peer_ports.clone())
    }

    pub fn connection_count(&self) -> usize {
        self.table.len()
    }

    pub fn clock_offset_nanos(&self) -> i64 {
        self.shared.clock.nanos()
    }

    pub fn watchdog_config(&self) -> Option<crate::oom::WatchdogConfig> {
        self.watchdog.active_config()
    }

    /// Refused, with a warning, when the engine is not in a lifetime that admits it.
    pub async fn stop_listeners(self: &Arc<Self>) {
        let stopped = match self.life_ticket() {
            Ok(ticket) => self.stop_listeners_with(ticket).await,
            Err(err) => Err(err),
        };
        if let Err(err) = stopped {
            tracing::warn!("stop listeners: {err}");
        }
    }

    pub(super) async fn pause_after_setup_read(&self) {
        let hook = lock(&self.pause_after_setup_read_before_prepare).take();
        if let Some((entered_tx, resume_rx)) = hook {
            let _ = entered_tx.send(());
            let _ = resume_rx.await;
        }
    }
}
