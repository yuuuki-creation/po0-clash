use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use concord_common::sync::lock;
use concord_common::{
    Address, BoxStream, CoreOptions, DialCx, EventSink, HostResolver, IpVersion, Outbound,
    OutboundInfo, OutboundKind, PacketSession, Tasks,
};
use concord_group::{BuildFailure, Built, Builtin, GroupDeps, NodeFactory, Outbounds, RouteMoved};
use concord_platform::Platform;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::host::EngineWatchdogHost;
use super::*;
use crate::engine::{Engine, EngineConfig, SetupRequest, UpdateRequest};

async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> std::task::Poll<F::Output> {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx)))
        .await
}

const MIB: u64 = 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(5);
static PROCESS_PRESSURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn sample(usage: u64, available: Option<u64>) -> MemorySample {
    MemorySample {
        usage: Some(usage),
        available,
    }
}

fn limit(bytes: u64) -> WatchdogConfig {
    WatchdogConfig {
        enabled: true,
        memory_limit: bytes,
        ..Default::default()
    }
}

async fn wait_for_pressure(level: MemoryPressure) {
    tokio::time::timeout(PATIENCE, async {
        while concord_common::pressure::memory_pressure() != level {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("watchdog pressure did not reach the expected level");
}

async fn finish_tasks(tracker: TaskTracker) {
    tracker.close();
    tokio::time::timeout(PATIENCE, tracker.wait())
        .await
        .expect("watchdog tasks must exit");
}

struct ControllableSource {
    supported: Mutex<bool>,
    current: Mutex<MemorySample>,
    samples: AtomicUsize,
    sampled: tokio::sync::Notify,
}

impl ControllableSource {
    fn new(supported: bool, initial: MemorySample) -> Arc<Self> {
        Arc::new(Self {
            supported: Mutex::new(supported),
            current: Mutex::new(initial),
            samples: AtomicUsize::new(0),
            sampled: tokio::sync::Notify::new(),
        })
    }

    async fn wait_for_next_sample(&self, previous: usize) {
        tokio::time::timeout(PATIENCE, async {
            while self.samples.load(Ordering::SeqCst) == previous {
                self.sampled.notified().await;
            }
        })
        .await
        .expect("sampler did not read again");
    }
}

impl MemorySource for ControllableSource {
    fn available_supported(&self) -> bool {
        *lock(&self.supported)
    }

    fn sample(&self) -> MemorySample {
        self.samples.fetch_add(1, Ordering::SeqCst);
        self.sampled.notify_one();
        *lock(&self.current)
    }
}

struct QuietSink;

impl EventSink for QuietSink {
    fn enabled(&self) -> bool {
        false
    }
    fn publish(&self, _: concord_common::CoreEvent) {}
}

struct SpyOutbound {
    info: OutboundInfo,
    resets: Arc<AtomicUsize>,
}

#[async_trait]
impl Outbound for SpyOutbound {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }
    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> std::io::Result<BoxStream> {
        Err(std::io::Error::other("unused"))
    }
    async fn associate(
        &self,
        _: &DialCx<'_>,
        _: &Address,
    ) -> std::io::Result<Arc<dyn PacketSession>> {
        Err(std::io::Error::other("unused"))
    }
    fn reset_sessions(&self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

struct SpyFactory(Arc<AtomicUsize>);

impl NodeFactory for SpyFactory {
    fn builtin(&self, which: Builtin) -> Arc<dyn Outbound> {
        let name = match which {
            Builtin::Direct => "DIRECT",
            Builtin::Reject => "REJECT",
            Builtin::RejectReply(name) => name,
            Builtin::RejectDrop => "REJECT-DROP",
            Builtin::Compatible => "COMPATIBLE",
            Builtin::Pass => "PASS",
            Builtin::PassRule => "PASS-RULE",
        };
        Arc::new(SpyOutbound {
            info: OutboundInfo {
                name: Arc::from(name),
                kind: OutboundKind::Direct,
                addr: Arc::from(""),
                udp: false,
                provider: None,
                ip_version: IpVersion::Dual,
            },
            resets: self.0.clone(),
        })
    }
    fn build_def(
        &self,
        _: &concord_config::proxy::ProxyDef,
    ) -> Result<Arc<dyn Outbound>, BuildFailure> {
        Err(BuildFailure {
            message: "unused".into(),
        })
    }
    fn build_map(
        &self,
        _: &serde_json::Map<String, serde_json::Value>,
        _: &mut dyn FnMut(&mut concord_config::proxy::ProxyDef),
    ) -> Result<Built, String> {
        Err("unused".into())
    }
}

struct NoopRoute;
impl RouteMoved for NoopRoute {
    fn moved(&self) {}
}

struct EngineFixture {
    dir: tempfile::TempDir,
    engine: Arc<Engine>,
}

impl EngineFixture {
    async fn new_async() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            host: crate::HostProfile::native(),
            platform: Arc::new(concord_platform::NativePlatform::default()) as Arc<dyn Platform>,
            sink: Arc::new(QuietSink) as Arc<dyn EventSink>,
        });
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        Self { dir, engine }
    }

    fn watchdog(&self, source: Arc<dyn MemorySource>) -> (MemoryWatchdog, TaskTracker) {
        let tracker = TaskTracker::new();
        let host = EngineWatchdogHost {
            table: self.engine.table.clone(),
            tunnel: self.engine.shared.tunnel.clone(),
            pressure: self.engine.pressure.clone(),
            tasks: Tasks::current(tracker.clone(), CancellationToken::new()),
        };
        (MemoryWatchdog::new(host, source), tracker)
    }

    fn write_yaml(&self, yaml: &str) {
        std::fs::write(self.dir.path().join("config.yaml"), yaml).unwrap();
    }

    async fn setup_yaml(&self, yaml: &str, options: CoreOptions) {
        self.write_yaml(yaml);
        self.engine
            .setup(SetupRequest {
                source: crate::ProfileSource::Working,
                selected: Default::default(),
                options,
            })
            .await
            .unwrap();
    }

    fn register_conn(
        &self,
    ) -> (
        Arc<concord_common::ConnRecord>,
        concord_tunnel::Registration,
    ) {
        Self::register_conn_on(&self.engine.table)
    }

    fn register_conn_on(
        table: &Arc<concord_tunnel::ConnTable>,
    ) -> (
        Arc<concord_common::ConnRecord>,
        concord_tunnel::Registration,
    ) {
        let record = Arc::new(concord_common::ConnRecord::new(
            concord_common::ConnMeta {
                network: concord_common::Network::Tcp,
                inbound: concord_common::InboundInfo::new(concord_common::InboundKind::Http),
                src: "127.0.0.1:12345".parse().unwrap(),
                dst_ip: Some("1.1.1.1".parse().unwrap()),
                dst_port: 443,
                host: concord_common::Host::default(),
                sniff_host: concord_common::Host::default(),
                dns_mode: None,
                uid: None,
                process: String::new(),
                process_path: String::new(),
                remote_destination: String::new(),
                src_geoip: None,
                dst_geoip: None,
                src_asn: String::new(),
                dst_asn: String::new(),
                rematch_name: String::new(),
                special_rules: String::new(),
                special_proxy: String::new(),
            },
            Box::new([Arc::from("DIRECT")]),
            Box::new([]),
            Arc::from("MATCH"),
            Arc::from(""),
            true,
            0,
        ));
        let reg = table.register(record.clone(), 0);
        (record, reg)
    }

    fn install_spy_outbounds(&self) -> Arc<AtomicUsize> {
        let runtime = self.engine.shared.tunnel.runtime().unwrap();
        let resets = Arc::new(AtomicUsize::new(0));
        let mut profile = concord_config::Profile::rejected_empty();
        let base_env = runtime.outbounds.env();
        let deps = GroupDeps {
            selections: Arc::default(),
            env: Arc::new(move |_| (*base_env).clone()),
            fetcher: self.engine.shared.fetcher.clone(),
            events: self.engine.shared.events.clone(),
            route: Arc::new(NoopRoute),
            options: self.engine.shared.options.clone(),
            default_url: Default::default(),
            home: self.engine.home().unwrap(),
            trust: concord_tls::TrustStore::new(&[], Vec::new()),
            tasks: self.engine.own.clone(),
            factory: Arc::new(SpyFactory(resets.clone())),
            extra_builtins: Vec::new(),
            etag_support: true,
        };
        let spy_outbounds = Outbounds::build(&mut profile, deps).unwrap();
        let compile_env = concord_rules::CompileEnv::new(runtime.geo.clone(), Arc::default());
        let program =
            concord_rules::RouteProgram::compile(&[], &Default::default(), &compile_env).unwrap();
        let spy_runtime = concord_tunnel::Runtime::new(concord_tunnel::RuntimeParts {
            program,
            outbounds: spy_outbounds,
            dns: runtime.dns.clone(),
            sniffer: runtime.sniffer.clone(),
            geo: runtime.geo.clone(),
            platform: runtime.platform.clone(),
            scripts: runtime.scripts.clone(),
            upstreams: self.engine.shared.tunnel.dns_upstreams(),
            live: concord_tunnel::LiveOptions::default(),
            refuse_all: false,
        });
        self.engine.shared.tunnel.install(spy_runtime);
        resets
    }
}

fn seed_all_pools(tun_pool: &concord_tun::testing::ChunkPool) {
    std::thread::spawn(|| {
        let packets: Vec<_> = (0..96).map(|_| concord_common::PacketBuf::take()).collect();
        drop(packets);
        let layout = concord_common::stream_buffer::ReadBufferOptions::for_copy(
            Default::default(),
            Default::default(),
        )
        .unwrap();
        let streams: Vec<_> = (0..40).map(|_| layout.take()).collect();
        drop(streams);
    })
    .join()
    .unwrap();
    tun_pool.seed_cached_chunk();
    assert!(concord_common::PacketBuf::shared_cached() > 0);
    assert!(concord_common::stream_buffer::StreamBuffer::shared_cached() > 0);
    assert!(tun_pool.cached() > 0);
}

fn assert_all_pools_drained(tun_pool: &concord_tun::testing::ChunkPool) {
    assert_eq!(concord_common::PacketBuf::shared_cached(), 0);
    assert_eq!(
        concord_common::stream_buffer::StreamBuffer::shared_cached(),
        0
    );
    assert_eq!(tun_pool.cached(), 0);
}

fn empty_setup() -> SetupRequest {
    SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: Default::default(),
    }
}

mod arbiter;
mod core;
mod handover;
mod integration;
mod matrix;
mod reinit;
mod shutdown;
