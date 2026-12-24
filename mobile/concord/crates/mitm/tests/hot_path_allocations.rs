//! How often an intercepted exchange copies its URL, its host and a buffered body, counted at the
//! allocator. Every task runs on the test's thread, and its peers allocate nothing in a round.
#![allow(
    unsafe_code,
    reason = "a counting global allocator wraps the system one"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use concord_common::intercept::{
    ConnTag, DialFailure, FlowName, InterceptFlow, Offer, Route, RouteDecision, RoutePlan,
    RuleLabel, Upstream, UpstreamDialer, UpstreamRequest,
};
use concord_common::{Address, ConnTiming, FlowMeta, InboundInfo, InboundKind, Network, Tasks};
use concord_mitm::{Mitm, MitmEnv, PrepareTarget, RawConfig, UtcClock};
use concord_platform::HomeDir;
use concord_tls::TrustStore;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const HOST_LEN: usize = 241;
const PATH_LEN: usize = 5003;
const URL_LEN: usize = "http://".len() + HOST_LEN + PATH_LEN;
const BODY_LEN: usize = 1_000_003;

#[derive(Clone, Copy, Default)]
struct Counts {
    url: u64,
    path: u64,
    host: u64,
    /// Bytes asked for in grown buffers of the body's order.
    grown: u64,
    /// Buffers taken at the body's size.
    whole: u64,
}

thread_local! {
    static COUNTS: Cell<Counts> = const { Cell::new(Counts { url: 0, path: 0, host: 0, grown: 0, whole: 0 }) };
}

fn count(size: usize, align: usize, regrown: bool) {
    let _ = COUNTS.try_with(|cell| {
        let mut counts = cell.get();
        if align == 1 {
            counts.url += u64::from(size == URL_LEN);
            counts.path += u64::from(size == PATH_LEN);
            counts.host += u64::from(size == HOST_LEN);
            counts.whole += u64::from(size == BODY_LEN);
            if regrown && (BODY_LEN / 16..=BODY_LEN * 2).contains(&size) {
                counts.grown += size as u64;
            }
        }
        cell.set(counts);
    });
}

struct Counting;

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size(), layout.align(), false);
        // SAFETY: as above.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size, layout.align(), true);
        // SAFETY: as above.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn host() -> String {
    let label = "h".repeat(57);
    let host = format!("{label}.{label}.{label}.{label}.a.test");
    format!("{}{host}", "h".repeat(HOST_LEN - host.len()))
}

/// Answers every request head with `response`.
async fn serve(mut stream: DuplexStream, response: Arc<[u8]>) {
    let mut buf = vec![0u8; 16 << 10];
    let mut held = 0;
    loop {
        let Ok(read @ 1..) = stream.read(&mut buf[held..]).await else {
            return;
        };
        held += read;
        if buf[..held].ends_with(b"\r\n\r\n") {
            held = 0;
            if stream.write_all(&response).await.is_err() {
                return;
            }
        }
    }
}

struct Origin(Arc<[u8]>);

#[async_trait]
impl RoutePlan for Origin {
    async fn dial(self: Box<Self>, _: UpstreamRequest) -> Result<Upstream, DialFailure> {
        let (near, far) = tokio::io::duplex(64 << 10);
        tokio::spawn(serve(far, self.0));
        Ok(Upstream {
            stream: Box::new(near),
            conn: None,
            held: None,
        })
    }
}

#[async_trait]
impl UpstreamDialer for Origin {
    async fn route(&self, _: &UpstreamRequest) -> Result<Route, DialFailure> {
        Ok(Route::new(
            Arc::from([Arc::from("DIRECT")]),
            None,
            false,
            RouteDecision::Dial(Box::new(Origin(self.0.clone()))),
        ))
    }

    fn record_closed(
        &self,
        _: &InterceptFlow,
        _: &[Arc<str>],
        _: Option<&RuleLabel>,
    ) -> Option<Arc<ConnTag>> {
        None
    }
}

/// The counts of one exchange on a warm connection that asks `GET` of a server answering `body`.
async fn per_exchange(body: usize, rules: serde_json::Value) -> Counts {
    let mut response = format!("HTTP/1.1 200 OK\r\nContent-Length: {body}\r\n\r\n").into_bytes();
    response.resize(response.len() + body, b'a');

    let home = tempfile::tempdir().unwrap();
    let tasks = Tasks::current(Default::default(), Default::default());
    let mitm = Mitm::new(MitmEnv {
        home: Arc::new(HomeDir::new(home.path())),
        trust: TrustStore::new(&[], Vec::new()),
        dialer: Arc::new(Origin(response.into())),
        clock: Arc::new(UtcClock),
        runtime: None,
        events: Arc::new(concord_common::NullSink),
        tasks: tasks.clone(),
    });
    mitm.set_running(true);
    let mut section = json!({ "enable": true, "hostname": [host()] });
    section
        .as_object_mut()
        .unwrap()
        .extend(rules.as_object().unwrap().clone());
    let raw: RawConfig = serde_json::from_value(section).unwrap();
    let def = concord_config::mitm::MitmDef::read(&raw);
    let limits = concord_mitm::resolve_limits(def.limits).unwrap();
    let target = PrepareTarget::from_def(
        def,
        limits,
        mitm.current_trust(),
        Default::default(),
        Default::default(),
    );
    let prepared = mitm.prepare(target, &tasks).await.unwrap();
    assert_eq!(
        mitm.commit(prepared, tasks).all_errors,
        Vec::<String>::new()
    );

    let dst = Address::new(&host(), 80);
    let flow = InterceptFlow {
        meta: FlowMeta {
            dscp: 0,
            network: Network::Tcp,
            inbound: InboundInfo::new(InboundKind::Tun),
            src: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40000),
            dst: dst.clone(),
        },
        name: match &dst {
            Address::Domain(name, _) => FlowName::Given(name.clone()),
            Address::Socket(_) => FlowName::Unnamed,
        },
        dst_ip: None,
        port: 80,
        timing: ConnTiming::start(),
        dns_queries: Vec::new(),
    };
    let (mut client, server) = tokio::io::duplex(64 << 10);
    let interceptor = mitm.interceptor();
    tokio::spawn(async move {
        let Offer::Serve(session) = interceptor.offer(&flow, Box::new(server), Vec::new()).await
        else {
            panic!("expected an HTTP session");
        };
        session.await;
    });

    let path = format!("/{}", "p".repeat(PATH_LEN - 1));
    let request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", host());
    let mut buf = vec![0u8; 64 << 10];
    let mut exchange = async || {
        client.write_all(request.as_bytes()).await.unwrap();
        let mut head = 0;
        let head_end = loop {
            head += client.read(&mut buf[head..]).await.unwrap();
            if let Some(at) = buf[..head].windows(4).position(|four| four == b"\r\n\r\n") {
                break at + 4;
            }
        };
        assert!(buf.starts_with(b"HTTP/1.1 200 "));
        let mut left = body - (head - head_end);
        while left > 0 {
            let read = client.read(&mut buf).await.unwrap();
            assert_ne!(read, 0, "the body ended early");
            left -= read;
        }
    };
    for _ in 0..4 {
        exchange().await;
    }
    const ROUNDS: u64 = 16;
    COUNTS.set(Counts::default());
    for _ in 0..ROUNDS {
        exchange().await;
    }
    let all = COUNTS.get();
    Counts {
        url: all.url / ROUNDS,
        path: all.path / ROUNDS,
        host: all.host / ROUNDS,
        grown: all.grown / ROUNDS,
        whole: all.whole / ROUNDS,
    }
}

#[tokio::test]
async fn an_exchange_no_rule_acts_on_copies_its_url_and_host_only_where_they_part() {
    let counts = per_exchange(64, json!({})).await;
    let copies = (counts.url, counts.path, counts.host);
    assert!(
        copies.0 <= 2 && copies.1 <= 3 && copies.2 <= 7,
        "copies of the URL, path and host: {copies:?}"
    );
}

#[tokio::test]
async fn a_body_of_a_declared_length_is_buffered_without_growing() {
    let rewrite = "http-response ^http://h+ zzz-absent x";
    let counts = per_exchange(BODY_LEN, json!({ "body-rewrite": [rewrite] })).await;
    assert!(counts.whole >= 1, "the body was not buffered");
    assert_eq!(counts.grown, 0, "bytes asked for in growing the buffer");
}
