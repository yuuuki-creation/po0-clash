//! One easytier-core instance in TUN mode, with Concord's user-space stack as its device.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use concord_easytier_abi as abi;
use easytier_core::config::toml::{ConfigLoader as _, TomlConfig};
use easytier_core::connectivity::composite::ConnectorHostAdapter;
use easytier_core::gateway::dhcp::{DhcpAddresses, DhcpApplyOutcome, DhcpHost};
use easytier_core::host::packet::{HostPacket, HostPacketReceiver};
use easytier_core::instance::{
    CoreHostAdapters, CoreInstance, CorePacketPlane, InstanceRuntimeHost, PacketEgressHost,
};
use easytier_core::process_runtime::CoreProcessRuntime;
use tokio::runtime::Handle as Runtime;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::core::{Core, lock};
use crate::host::{Environment, Host};

type Inner = CoreInstance<ConnectorHostAdapter<Host, Environment>>;

/// As many packets as easytier-core queues toward its host (`host/packet.rs`).
const PACKET_QUEUE: usize = 128;

/// How often the route table is compared with what Concord last got; easytier-core raises no
/// event for a route learned from another peer.
const PEERS_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct Tasks {
    runtime: Runtime,
    running: Arc<Mutex<Vec<AbortHandle>>>,
}

impl Tasks {
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let handle = self.runtime.spawn(task).abort_handle();
        lock(&self.running).push(handle);
    }

    fn abort(&self) {
        for task in lock(&self.running).drain(..) {
            task.abort();
        }
    }
}

/// Packets from Concord's stack, waiting for the packet plane.
#[derive(Default)]
pub(crate) struct Input {
    state: Mutex<InputState>,
    arrived: Notify,
}

#[derive(Default)]
struct InputState {
    queue: VecDeque<HostPacket>,
    armed: bool,
}

impl Input {
    pub(crate) fn offer<'a>(&self, packets: impl ExactSizeIterator<Item = &'a [u8]>) -> i64 {
        let offered = packets.len();
        let taken = {
            let mut state = lock(&self.state);
            let room = PACKET_QUEUE.saturating_sub(state.queue.len());
            let taken = offered.min(room);
            state
                .queue
                .extend(packets.take(taken).map(HostPacket::copy_from_payload));
            if taken == 0 && offered > 0 {
                state.armed = true;
                return abi::AGAIN;
            }
            taken
        };
        if taken > 0 {
            self.arrived.notify_one();
        }
        i64::try_from(taken).unwrap_or(abi::FAILED)
    }

    /// Moves what is queued into `batch`, and says whether a sender is waiting for the room.
    fn take(&self, batch: &mut VecDeque<HostPacket>) -> bool {
        let mut state = lock(&self.state);
        std::mem::swap(&mut state.queue, batch);
        !batch.is_empty() && std::mem::take(&mut state.armed)
    }

    async fn pump(self: Arc<Self>, core: Arc<Core>, plane: Arc<CorePacketPlane>) {
        let mut batch = VecDeque::new();
        loop {
            if self.take(&mut batch) {
                core.event(abi::EVENT_WRITABLE, &[]);
            }
            if batch.is_empty() {
                self.arrived.notified().await;
            }
            for packet in batch.drain(..) {
                if let Err(err) = plane.send_ip_packet(packet).await {
                    tracing::debug!("packet not routed: {err}");
                }
            }
        }
    }
}

pub(crate) struct Instance {
    inner: Arc<Inner>,
    tasks: Tasks,
    pub(crate) input: Arc<Input>,
}

impl Instance {
    /// Builds the instance and starts it on `runtime`; the outcome arrives as an event.
    pub(crate) fn start(
        core: Arc<Core>,
        runtime: &Runtime,
        toml: &str,
        id: Option<uuid::Uuid>,
    ) -> Result<Instance, String> {
        let _context = runtime.enter();
        // A parse error quotes the line it stopped at, which can be the network secret.
        let config = TomlConfig::new_from_str(toml)
            .map_err(|_| "the EasyTier configuration was not accepted".to_string())?;
        if let Some(id) = id {
            config.set_id(id);
        }
        let tasks = Tasks {
            runtime: runtime.clone(),
            running: Arc::default(),
        };
        let input = Arc::new(Input::default());
        let sockets = Arc::new(Host(core.clone()));
        let host = Arc::new(ConnectorHostAdapter::new(
            sockets.clone(),
            Arc::new(Environment),
        ));
        let mut adapters = CoreHostAdapters::new_with_packet_egress(
            host,
            sockets,
            Arc::new(ToConcord {
                core: core.clone(),
                tasks: tasks.clone(),
            }),
            CoreProcessRuntime::new(),
        );
        // A user-space TCP stack serves the subnet proxy and exit node, as in mihomo's build.
        adapters.config.set_smoltcp_stack(true);
        adapters.instance_runtime = Arc::new(FromConcord {
            core: core.clone(),
            input: input.clone(),
            tasks: tasks.clone(),
        });
        let inner = CoreInstance::from_toml(config, adapters).map_err(|err| format!("{err:#}"))?;
        let run = runtime.spawn(run(core.clone(), inner.clone(), tasks.clone()));
        lock(&tasks.running).push(run.abort_handle());
        tasks.spawn(async move {
            if let Err(err) = run.await
                && err.is_panic()
            {
                core.event(abi::EVENT_FAILED, b"the EasyTier instance panicked");
            }
        });
        Ok(Instance {
            inner,
            tasks,
            input,
        })
    }

    /// Stops the instance and its tasks. Not to be called on a runtime thread.
    pub(crate) fn stop(&self) {
        self.tasks.runtime.block_on(self.inner.stop());
        self.tasks.abort();
    }
}

async fn run(core: Arc<Core>, instance: Arc<Inner>, tasks: Tasks) {
    if let Err(err) = instance.start().await {
        core.event(abi::EVENT_FAILED, format!("{err:#}").as_bytes());
        return;
    }
    core.event(abi::EVENT_STARTED, instance.instance_id().as_bytes());
    tasks.spawn(report_peers(core.clone(), instance.clone()));
    instance.wait().await;
    core.event(abi::EVENT_ENDED, &[]);
}

async fn report_peers(core: Arc<Core>, instance: Arc<Inner>) {
    let mut reported = String::new();
    let mut tick = tokio::time::interval(PEERS_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let own = instance.node_snapshot().await;
        let mut peers = String::new();
        if let Some(inet) = own.ipv4_addr {
            line(&mut peers, inet.address(), &own.hostname);
        }
        for route in instance.route_snapshots().await {
            if let Some(addr) = route.ipv4_addr.and_then(|inet| inet.address) {
                line(&mut peers, Ipv4Addr::from(addr.addr), &route.hostname);
            }
        }
        if peers != reported {
            core.event(abi::EVENT_PEERS, peers.as_bytes());
            reported = peers;
        }
    }
}

fn line(out: &mut String, addr: Ipv4Addr, hostname: &str) {
    let hostname = hostname.replace(['\r', '\n'], " ");
    let _ = writeln!(out, "{addr} {hostname}");
}

struct ToConcord {
    core: Arc<Core>,
    tasks: Tasks,
}

#[async_trait]
impl PacketEgressHost for ToConcord {
    async fn start(&self, receiver: HostPacketReceiver) -> anyhow::Result<()> {
        self.tasks.spawn(deliver(self.core.clone(), receiver));
        Ok(())
    }

    async fn stop(&self) {}

    fn request_stop(&self) {}
}

async fn deliver(core: Arc<Core>, mut receiver: HostPacketReceiver) {
    let mut batch = Vec::with_capacity(PACKET_QUEUE);
    while let Some(first) = receiver.recv().await {
        batch.push(first);
        while batch.len() < PACKET_QUEUE {
            tokio::select! {
                biased;
                next = receiver.recv() => match next {
                    Some(packet) => batch.push(packet),
                    None => break,
                },
                () = std::future::ready(()) => break,
            }
        }
        if !hand_over(&core, &batch).await {
            return;
        }
        batch.clear();
    }
}

/// False once Concord takes no more packets for this instance.
async fn hand_over(core: &Core, batch: &[HostPacket]) -> bool {
    let mut done = 0;
    while done < batch.len() {
        let mut room = std::pin::pin!(core.packets_ready.notified());
        room.as_mut().enable();
        let taken = {
            let rest: Vec<&[u8]> = batch.iter().skip(done).map(HostPacket::payload).collect();
            core.packets(&rest)
        };
        match usize::try_from(taken) {
            Ok(0) => room.await,
            Ok(taken) => done += taken,
            Err(_) if taken == abi::AGAIN => room.await,
            Err(_) => return false,
        }
    }
    true
}

struct FromConcord {
    core: Arc<Core>,
    input: Arc<Input>,
    tasks: Tasks,
}

#[async_trait]
impl InstanceRuntimeHost for FromConcord {
    async fn prepare(
        &self,
        packet_plane: Arc<CorePacketPlane>,
    ) -> anyhow::Result<Option<Arc<dyn DhcpHost>>> {
        self.tasks
            .spawn(self.input.clone().pump(self.core.clone(), packet_plane));
        Ok(Some(Arc::new(Dhcp(self.core.clone()))))
    }

    async fn shutdown(&self) {}
}

struct Dhcp(Arc<Core>);

#[async_trait]
impl DhcpHost for Dhcp {
    fn take_interface_closed(&self) -> bool {
        false
    }

    async fn apply_dhcp(&self, next: DhcpAddresses) -> DhcpApplyOutcome {
        match next.ipv4 {
            Some(inet) => self.0.event(abi::EVENT_ADDR, &inet.address().octets()),
            None => self.0.event(abi::EVENT_ADDR, &[]),
        }
        DhcpApplyOutcome::applied(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_answers_again_and_arms_the_wake() {
        let input = Input::default();
        let packet = [0u8; 20];
        let many: Vec<&[u8]> = vec![&packet; 200];
        assert_eq!(input.offer(many.iter().copied()), 128);
        assert_eq!(input.offer(many.iter().copied()), abi::AGAIN);
        assert!(input.take(&mut VecDeque::new()));
        assert_eq!(input.offer(many.iter().take(1).copied()), 1);
        assert!(!input.take(&mut VecDeque::new()));
    }
}
