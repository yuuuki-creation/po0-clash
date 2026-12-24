mod allocations;
mod build;
mod delays;
mod dialing;
mod etag;
mod groups;
mod providers;
mod public_suffix;
mod selection_alg;
mod smart;
mod smart_clock;
mod smart_latency;
mod smart_wire;
mod stale_probe;
mod views;

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::sync::lock;
use concord_common::{
    Address, BoxStream, CoreEvent, DialCx, DialEnv, EventSink, FlowMeta, HostResolver, InboundInfo,
    InboundKind, Initiator, IpVersion, LookupIps, Network, Outbound, OutboundInfo, OutboundKind,
    PacketSession, ResourcePhase, SockOpts, SocketFactory,
};
use concord_config::proxy::{Capabilities, ProxyDef, ProxyParse, parse_proxy};
use concord_config::{LoadOptions, Profile, load_str};
use concord_download::{FetchError, FetchErrorKind, FetchHead, FetchRequest, Fetcher};
use concord_platform::HomeDir;
use concord_tls::TrustStore;
use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    BuildFailure, Built, Builtin, GroupDeps, NodeFactory, Outbounds, Resolved, RouteMoved,
    SelectionStore, TestDefaults, Touch,
};

pub struct Behavior {
    pub delay: Mutex<Duration>,
    pub fail: AtomicBool,
    pub status: AtomicU16,
    pub connects: AtomicUsize,
    pub links: AtomicUsize,
    pub requests: AtomicUsize,
    pub last_request: Mutex<String>,
    pub dialer: Mutex<Option<String>>,
}

impl Default for Behavior {
    fn default() -> Self {
        Behavior {
            delay: Mutex::new(Duration::from_millis(10)),
            fail: AtomicBool::new(false),
            status: AtomicU16::new(204),
            connects: AtomicUsize::new(0),
            links: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
            last_request: Mutex::new(String::new()),
            dialer: Mutex::new(None),
        }
    }
}

impl Behavior {
    pub fn set_delay(&self, millis: u64) {
        *lock(&self.delay) = Duration::from_millis(millis);
    }
}

#[derive(Default)]
pub struct Book(Mutex<HashMap<String, Arc<Behavior>>>);

impl Book {
    pub fn get(&self, name: &str) -> Arc<Behavior> {
        lock(&self.0).entry(name.to_string()).or_default().clone()
    }
}

pub struct FakeNode {
    info: OutboundInfo,
    behavior: Arc<Behavior>,
}

impl FakeNode {
    pub fn outbound(
        name: &str,
        kind: OutboundKind,
        udp: bool,
        behavior: Arc<Behavior>,
    ) -> Arc<dyn Outbound> {
        Arc::new(FakeNode {
            info: OutboundInfo {
                name: Arc::from(name),
                kind,
                addr: Arc::from(format!("{name}.test:443")),
                udp,
                provider: None,
                ip_version: concord_common::IpVersion::Dual,
            },
            behavior,
        })
    }
}

#[async_trait]
impl Outbound for FakeNode {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    fn link_changed(&self) {
        self.behavior.links.fetch_add(1, Ordering::SeqCst);
    }

    async fn connect(&self, cx: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        self.behavior.connects.fetch_add(1, Ordering::SeqCst);
        let nested = lock(&self.behavior.dialer).clone();
        if let Some(via) = nested {
            let inner = cx.enter(&self.info.name)?;
            return inner.env.nodes.dial_via(&via, &inner, dst).await;
        }
        let delay = *lock(&self.behavior.delay);
        tokio::time::sleep(delay).await;
        if self.behavior.fail.load(Ordering::SeqCst)
            || matches!(self.info.kind, OutboundKind::Reject)
        {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "fake failure",
            ));
        }
        let (client, mut server) = tokio::io::duplex(4096);
        let behavior = self.behavior.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let mut seen = Vec::new();
            loop {
                match server.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => seen.extend_from_slice(&buf[..n]),
                }
                while let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                    *lock(&behavior.last_request) =
                        String::from_utf8_lossy(&seen[..end + 4]).into_owned();
                    seen.drain(..end + 4);
                    behavior.requests.fetch_add(1, Ordering::SeqCst);
                    let status = behavior.status.load(Ordering::SeqCst);
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n");
                    if server.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            }
        });
        Ok(Box::new(client))
    }

    async fn associate(
        &self,
        _cx: &DialCx<'_>,
        _hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

pub struct FakeFactory {
    pub book: Arc<Book>,
}

impl FakeFactory {
    fn node(&self, name: &str) -> Arc<dyn Outbound> {
        FakeNode::outbound(name, OutboundKind::Shadowsocks, true, self.book.get(name))
    }
}

impl NodeFactory for FakeFactory {
    fn builtin(&self, which: Builtin) -> Arc<dyn Outbound> {
        let (name, kind) = match which {
            Builtin::Direct => ("DIRECT", OutboundKind::Direct),
            Builtin::Reject => ("REJECT", OutboundKind::Reject),
            Builtin::RejectReply(name) => (name, OutboundKind::Reject),
            Builtin::RejectDrop => ("REJECT-DROP", OutboundKind::RejectDrop),
            Builtin::Compatible => ("COMPATIBLE", OutboundKind::Compatible),
            Builtin::Pass => ("PASS", OutboundKind::Pass),
            Builtin::PassRule => ("PASS-RULE", OutboundKind::PassRule),
        };
        FakeNode::outbound(name, kind, true, self.book.get(name))
    }

    fn build_def(&self, def: &ProxyDef) -> Result<Arc<dyn Outbound>, BuildFailure> {
        let outbound = self.node(&def.name);
        if !def.common.dialer_proxy.is_empty() {
            *lock(&self.book.get(&def.name).dialer) = Some(def.common.dialer_proxy.clone());
        }
        Ok(outbound)
    }

    fn build_map(
        &self,
        map: &Map<String, Value>,
        parsed: &mut dyn FnMut(&mut ProxyDef),
    ) -> Result<Built, String> {
        match parse_proxy(map, &Capabilities::full()).map_err(|err| err.to_string())? {
            ProxyParse::Quarantined { name, kind, reason } => {
                Ok(Built::Quarantined { name, kind, reason })
            }
            ProxyParse::Ok(mut def) => {
                parsed(&mut def);
                Ok(Built::Node(
                    self.build_def(&def).map_err(|err| err.message)?,
                ))
            }
        }
    }
}

type PublishHook = Box<dyn Fn(&CoreEvent) + Send>;

#[derive(Default)]
pub struct Events {
    pub seen: Mutex<Vec<CoreEvent>>,
    on_publish: Mutex<Option<PublishHook>>,
    on_enqueue: Mutex<Option<PublishHook>>,
}

impl EventSink for Events {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let Some(hook) = lock(&self.on_publish).as_ref() {
            hook(&event);
        }
        lock(&self.seen).push(event);
    }

    fn enqueue<'a>(&'a self, event: CoreEvent) -> Box<dyn FnOnce() + Send + 'a> {
        if let Some(hook) = lock(&self.on_enqueue).as_ref() {
            hook(&event);
        }
        Box::new(move || self.publish(event))
    }
}

impl Events {
    pub fn on_enqueue(&self, hook: impl Fn(&CoreEvent) + Send + 'static) {
        *lock(&self.on_enqueue) = Some(Box::new(hook));
    }

    pub fn on_publish(&self, hook: impl Fn(&CoreEvent) + Send + 'static) {
        *lock(&self.on_publish) = Some(Box::new(hook));
    }

    pub fn delays(&self) -> Vec<(String, String, i32)> {
        lock(&self.seen)
            .iter()
            .filter_map(|event| match event {
                CoreEvent::Delay(d) => Some((d.name.clone(), d.url.clone(), d.value)),
                _ => None,
            })
            .collect()
    }

    pub fn resources(&self) -> Vec<(String, ResourcePhase)> {
        lock(&self.seen)
            .iter()
            .filter_map(|event| match event {
                CoreEvent::Resource(update) => {
                    Some((update.name.to_string(), update.phase.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub fn loops(&self) -> Vec<String> {
        lock(&self.seen)
            .iter()
            .filter_map(|event| match event {
                CoreEvent::DialerLoop(name) => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Default)]
pub struct Moves(pub AtomicUsize, Mutex<Option<Box<dyn Fn() + Send>>>);

impl RouteMoved for Moves {
    fn moved(&self) {
        if let Some(hook) = lock(&self.1).as_ref() {
            hook();
        }
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Moves {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

type TimeoutHook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub struct Defaults {
    pub unified: AtomicBool,
    on_delay_timeout: Mutex<Option<TimeoutHook>>,
}

impl Defaults {
    pub fn once_on_delay_timeout(&self, hook: impl FnOnce() + Send + 'static) {
        *lock(&self.on_delay_timeout) = Some(Box::new(hook));
    }
}

impl TestDefaults for Defaults {
    fn unified_delay(&self) -> bool {
        self.unified.load(Ordering::SeqCst)
    }

    fn delay_timeout(&self) -> Option<Duration> {
        let hook = lock(&self.on_delay_timeout).take();
        if let Some(hook) = hook {
            hook();
        }
        None
    }
}

#[derive(Clone)]
pub enum FakeBody {
    Bytes(Vec<u8>),
    Repeat { byte: u8, len: u64 },
    Held(Arc<Held>),
}

/// A reply that waits for `release` after announcing the request on `entered`.
#[derive(Default)]
pub struct Held {
    pub entered: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
    body: Vec<u8>,
}

type Reply = Result<(u16, Vec<(String, String)>, FakeBody), FetchError>;

#[derive(Default)]
pub struct FakeFetcher {
    pub replies: Mutex<HashMap<String, Reply>>,
    pub requests: Mutex<Vec<(String, Option<String>)>>,
    pub conditions: Mutex<Vec<Option<String>>>,
    /// Answers taken in turn before `replies`.
    pub queued: Mutex<std::collections::VecDeque<Reply>>,
}

impl FakeFetcher {
    pub fn serve_with(&self, url: &str, status: u16, headers: &[(&str, &str)], body: &str) {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        lock(&self.replies).insert(
            url.to_string(),
            Ok((status, headers, FakeBody::Bytes(body.as_bytes().to_vec()))),
        );
    }

    pub fn serve_held(&self, url: &str, body: &str) -> Arc<Held> {
        let held = Arc::new(Held {
            body: body.as_bytes().to_vec(),
            ..Held::default()
        });
        let reply = (200, Vec::new(), FakeBody::Held(held.clone()));
        lock(&self.replies).insert(url.to_string(), Ok(reply));
        held
    }

    pub fn queue(&self, status: u16, headers: &[(&str, &str)], body: &str) {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        lock(&self.queued).push_back(Ok((status, headers, FakeBody::Bytes(body.into()))));
    }

    pub fn queue_held(&self, status: u16) -> Arc<Held> {
        let held = Arc::<Held>::default();
        lock(&self.queued).push_back(Ok((status, Vec::new(), FakeBody::Held(held.clone()))));
        held
    }

    pub fn serve_repeated(&self, url: &str, status: u16, byte: u8, len: u64) {
        lock(&self.replies).insert(
            url.to_string(),
            Ok((status, Vec::new(), FakeBody::Repeat { byte, len })),
        );
    }
}

#[async_trait]
impl Fetcher for FakeFetcher {
    async fn get_into(
        &self,
        request: FetchRequest,
        sink: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
    ) -> Result<FetchHead, FetchError> {
        use tokio::io::AsyncWriteExt as _;

        lock(&self.requests).push((request.url.clone(), request.via_proxy.clone()));
        let condition = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("if-none-match"))
            .map(|(_, value)| value.clone());
        lock(&self.conditions).push(condition);
        let queued = lock(&self.queued).pop_front();
        let reply = queued.or_else(|| lock(&self.replies).get(&request.url).cloned());
        match reply {
            Some(Ok((status, headers, FakeBody::Bytes(body)))) => {
                sink.write_all(&body).await.map_err(FetchError::from_io)?;
                Ok(FetchHead { status, headers })
            }
            Some(Ok((status, headers, FakeBody::Repeat { byte, len }))) => {
                let chunk = vec![byte; 64 * 1024];
                let mut left = len;
                while left > 0 {
                    let take = usize::try_from(left.min(chunk.len() as u64)).unwrap();
                    sink.write_all(&chunk[..take])
                        .await
                        .map_err(FetchError::from_io)?;
                    left -= take as u64;
                }
                Ok(FetchHead { status, headers })
            }
            Some(Ok((status, headers, FakeBody::Held(held)))) => {
                held.entered.notify_one();
                held.release.notified().await;
                sink.write_all(&held.body)
                    .await
                    .map_err(FetchError::from_io)?;
                Ok(FetchHead { status, headers })
            }
            Some(Err(err)) => Err(err),
            None => Err(FetchError::new(
                FetchErrorKind::Connection,
                "connection refused",
            )),
        }
    }
}

struct NoSockets;

#[async_trait]
impl SocketFactory for NoSockets {
    async fn connect_tcp(
        &self,
        _target: SocketAddr,
        _opts: &SockOpts,
    ) -> io::Result<tokio::net::TcpStream> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn bind_udp(
        &self,
        _peer: std::net::IpAddr,
        _opts: &SockOpts,
    ) -> io::Result<tokio::net::UdpSocket> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

struct NoResolver;

#[async_trait]
impl HostResolver for NoResolver {
    async fn lookup(
        &self,
        _host: &str,
        _version: IpVersion,
        _initiator: Initiator,
    ) -> io::Result<LookupIps> {
        Ok(LookupIps::default())
    }
}

type FactoryBuilder = Box<dyn FnOnce(Arc<Book>) -> Arc<dyn NodeFactory>>;

pub struct Rig {
    pub out: Arc<Outbounds>,
    pub moved: Arc<Moves>,
    pub events: Arc<Events>,
    pub book: Arc<Book>,
    pub store: Arc<SelectionStore>,
    pub fetcher: Arc<FakeFetcher>,
    pub defaults: Arc<Defaults>,
    pub _dir: tempfile::TempDir,
}

pub const TEST_URL: &str = "http://probe.test/generate_204";

pub(crate) fn completed(delay: u16) -> crate::health::ProbeResult {
    crate::health::ProbeResult::Completed {
        delay,
        matched: true,
    }
}

pub(crate) fn key(url: &str) -> crate::TestUrl {
    crate::TestUrl::new(url).unwrap()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a loopback port nothing listens on yields the system's own refusal"
)]
pub fn refused_by_the_system() -> io::Error {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    std::net::TcpStream::connect(addr).unwrap_err()
}

pub fn profile(yaml: &str) -> Profile {
    load_str(yaml, &LoadOptions::default()).unwrap_or_else(|err| panic!("config: {err}"))
}

fn test_tasks() -> concord_common::Tasks {
    let handle = tokio::runtime::Handle::try_current().unwrap_or_else(|_| {
        static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        RT.get_or_init(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        })
        .handle()
        .clone()
    });
    concord_common::Tasks::new(Default::default(), Default::default(), handle)
}

impl Rig {
    pub fn new(yaml: &str) -> Rig {
        Rig::with(&profile(yaml), Arc::new(SelectionStore::new()), None)
    }

    pub fn with(profile: &Profile, store: Arc<SelectionStore>, keep: Option<&Rig>) -> Rig {
        Rig::try_with(profile, store, keep).unwrap_or_else(|err| panic!("build: {err}"))
    }

    pub fn try_with(
        profile: &Profile,
        store: Arc<SelectionStore>,
        keep: Option<&Rig>,
    ) -> Result<Rig, crate::GroupError> {
        Rig::try_on(profile, store, keep, test_tasks())
    }

    pub fn tracked(yaml: &str, tasks: concord_common::Tasks) -> Rig {
        let store = Arc::new(SelectionStore::new());
        Rig::try_on(&profile(yaml), store, None, tasks).unwrap_or_else(|err| panic!("build: {err}"))
    }

    pub fn with_factory(
        yaml: &str,
        factory: impl FnOnce(Arc<Book>) -> Arc<dyn NodeFactory> + 'static,
    ) -> Rig {
        let store = Arc::new(SelectionStore::new());
        Rig::try_on_with_factory(
            &profile(yaml),
            store,
            None,
            test_tasks(),
            Some(Box::new(factory)),
        )
        .unwrap_or_else(|err| panic!("build: {err}"))
    }

    fn try_on(
        profile: &Profile,
        store: Arc<SelectionStore>,
        keep: Option<&Rig>,
        tasks: concord_common::Tasks,
    ) -> Result<Rig, crate::GroupError> {
        Rig::try_on_with_factory(profile, store, keep, tasks, None)
    }

    fn try_on_with_factory(
        profile: &Profile,
        store: Arc<SelectionStore>,
        keep: Option<&Rig>,
        tasks: concord_common::Tasks,
        custom_factory: Option<FactoryBuilder>,
    ) -> Result<Rig, crate::GroupError> {
        let dir = tempfile::tempdir().unwrap();
        let home = Arc::new(HomeDir::new(dir.path()));
        let book = keep.map_or_else(|| Arc::new(Book::default()), |rig| rig.book.clone());
        let moved = Arc::new(Moves::default());
        let events = Arc::new(Events::default());
        let fetcher = Arc::new(FakeFetcher::default());
        let defaults = Arc::new(Defaults::default());
        let env_events = events.clone();
        let factory = match custom_factory {
            Some(make) => make(book.clone()),
            None => Arc::new(FakeFactory { book: book.clone() }),
        };
        let deps = GroupDeps {
            selections: store.clone(),
            env: Arc::new(move |nodes| DialEnv {
                sockets: Arc::new(NoSockets),
                resolver: Arc::new(NoResolver),
                nodes,
                events: env_events.clone(),
                sock_opts: SockOpts::default(),
                tcp_concurrent: false,
                ipv6: true,
                mesh: None,
            }),
            fetcher: fetcher.clone(),
            events: events.clone(),
            route: moved.clone(),
            options: defaults.clone(),
            default_url: Default::default(),
            home: home.clone(),
            trust: TrustStore::new(b"", Vec::new()),
            factory,
            extra_builtins: Vec::new(),
            tasks,
            etag_support: profile.general.etag_support,
        };
        let out = Outbounds::build(&mut profile.clone(), deps)?;
        Ok(Rig {
            out,
            moved,
            events,
            book,
            store,
            fetcher,
            defaults,
            _dir: dir,
        })
    }

    pub fn flow(host: &str) -> FlowMeta {
        FlowMeta {
            dscp: 0,
            network: Network::Tcp,
            inbound: InboundInfo::new(InboundKind::Socks5),
            src: SocketAddr::from(([127, 0, 0, 1], 5000)),
            dst: Address::new(host, 443),
        }
    }

    pub fn resolve(&self, name: &str) -> Resolved {
        self.out
            .resolve(name, &Rig::flow("example.com"), None, Touch::Yes)
    }

    pub fn leaf(&self, name: &str) -> String {
        self.leaf_at(name, "example.com")
    }

    pub fn leaf_at(&self, name: &str, host: &str) -> String {
        match self.out.resolve(name, &Rig::flow(host), None, Touch::Yes) {
            Resolved::Route { leaf, .. } | Resolved::Rematch(leaf) => leaf.info().name.to_string(),
            Resolved::Pass => "<pass>".into(),
            Resolved::PassRule => "<pass-rule>".into(),
            Resolved::Rejected(_) => "<rejected>".into(),
            Resolved::Unknown => "<unknown>".into(),
        }
    }

    pub fn chain(&self, name: &str) -> Vec<String> {
        match self.resolve(name) {
            Resolved::Route { chain, .. } => chain.iter().map(|name| name.to_string()).collect(),
            _ => Vec::new(),
        }
    }

    pub async fn test(&self, name: &str) -> i32 {
        self.out
            .test_delay(name, key(TEST_URL), Duration::from_secs(5))
            .await
            .value
    }
}

pub fn tracked() -> (
    concord_common::Tasks,
    tokio_util::task::TaskTracker,
    tokio_util::sync::CancellationToken,
) {
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let tasks = concord_common::Tasks::new(
        tracker.clone(),
        stop.clone(),
        tokio::runtime::Handle::current(),
    );
    (tasks, tracker, stop)
}

pub async fn ended_within(tracker: &tokio_util::task::TaskTracker, bound: Duration) -> bool {
    tracker.close();
    let ended = tokio::time::timeout(bound, tracker.wait()).await.is_ok();
    tracker.reopen();
    ended
}

pub(crate) trait TestDelay {
    async fn test_delay(
        &self,
        name: &str,
        url: crate::TestUrl,
        timeout: Duration,
    ) -> concord_common::DelayResult;
}

impl TestDelay for Arc<crate::Outbounds> {
    async fn test_delay(
        &self,
        name: &str,
        url: crate::TestUrl,
        timeout: Duration,
    ) -> concord_common::DelayResult {
        crate::DelayTest::new(Some(self.clone()), url, Default::default(), timeout)
            .run(&crate::DelayTarget::Named, name)
            .await
    }
}
