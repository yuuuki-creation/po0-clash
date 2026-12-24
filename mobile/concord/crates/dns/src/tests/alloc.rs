#![allow(
    unsafe_code,
    reason = "a counting global allocator wraps the system one"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use concord_common::{EventSink, HostResolver, Initiator, IpVersion};
use concord_config::dns::EnhancedMode;
use concord_config::hosts::{HostEntry, HostValue, HostsConfig};
use concord_config::net::IpCidr;
use hickory_proto::op::{Message, Query};
use hickory_proto::rr::{Name, RecordType};
use tokio::net::UdpSocket;

use crate::Resolver;
use crate::client::Client;
use crate::dialer::{Cx, UdpLink};
use crate::hosts::Hosts;
use crate::msg;
use crate::plain::exchange_datagram;
use crate::resolver::{Group, GroupParts};
use crate::trie::{DomainSet, DomainTrie};

struct Counting;

/// What memory handed out while counting is filled with, to show what was written since.
const POISON: u8 = 0xa5;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
    static ZEROED: Cell<usize> = const { Cell::new(0) };
}

fn note(size: usize) {
    if ARMED.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        let _ = BYTES.try_with(|bytes| bytes.set(bytes.get() + size));
    }
}

// SAFETY: forwards every call to the system allocator, and only fills memory it just handed out.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: the caller's contract passes straight through to the system allocator.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && ARMED.try_with(Cell::get).unwrap_or(false) {
            // SAFETY: `ptr` is a new allocation of `layout.size()` bytes.
            unsafe { ptr.write_bytes(POISON, layout.size()) };
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        if ARMED.try_with(Cell::get).unwrap_or(false) {
            let _ = ZEROED.try_with(|zeroed| zeroed.set(zeroed.get() + layout.size()));
        }
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn start() {
    ALLOCS.with(|count| count.set(0));
    BYTES.with(|bytes| bytes.set(0));
    ZEROED.with(|zeroed| zeroed.set(0));
    ARMED.with(|armed| armed.set(true));
}

fn stop() -> (usize, usize) {
    ARMED.with(|armed| armed.set(false));
    (ALLOCS.with(Cell::get), BYTES.with(Cell::get))
}

struct Quiet;

impl EventSink for Quiet {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _event: concord_common::CoreEvent) {}
}

fn answer(name: &Name) -> Message {
    let mut resp = Message::query();
    resp.add_query(Query::query(name.clone(), RecordType::A));
    for last in 1..=3 {
        resp.answers
            .push(msg::a_record(name, 300, Ipv4Addr::new(10, 0, 0, last)));
    }
    resp
}

struct FixedAnswer(Message);

#[async_trait::async_trait]
impl Client for FixedAnswer {
    async fn exchange(&self, _: &Message, _: Cx) -> std::io::Result<Message> {
        Ok(self.0.clone())
    }

    fn address(&self) -> String {
        "upstream".to_owned()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_cache_hit_reads_the_shared_message() {
    let name = Name::from_ascii("Cache.Example.com.").unwrap();
    let events: Arc<dyn EventSink> = Arc::new(Quiet);
    let group = Group::new(
        GroupParts {
            main: vec![Arc::new(FixedAnswer(answer(&name)))],
            fallback: Vec::new(),
            fallback_domain: Vec::new(),
            fallback_ip: Vec::new(),
            fallback_lazy: false,
            policy: Arc::new(Vec::new()),
            cache_algorithm: Default::default(),
            cache_size: 16,
            ipv6_timeout: Duration::ZERO,
            tasks: concord_common::Tasks::current(Default::default(), Default::default()),
        },
        events,
    );
    let mut req = Message::query();
    req.add_query(Query::query(name, RecordType::A));
    group.exchange(&req, Initiator::Other).await.unwrap();

    let hit = group.exchange_with(&req, Initiator::Other, msg::answer_ips);
    start();
    let ips = hit.await.unwrap();
    let (allocs, bytes) = stop();
    assert_eq!(ips.len(), 3);
    assert_eq!(
        allocs, 1,
        "a hit allocates only the address list ({bytes} bytes counted)"
    );
}

#[test]
fn a_trie_lookup_does_not_allocate() {
    let mut trie = DomainTrie::new();
    for (index, pattern) in ["www.example.com", "*.google.com", "+.baidu.com"]
        .into_iter()
        .enumerate()
    {
        trie.insert(pattern, index).unwrap();
    }
    start();
    let found = [
        trie.search("www.example.com").copied(),
        trie.search("WWW.Example.COM").copied(),
        trie.search("a.google.com").copied(),
        trie.search("x.y.baidu.com").copied(),
        trie.search("example.org").copied(),
    ];
    let (allocs, bytes) = stop();
    assert_eq!(found, [Some(0), Some(0), Some(1), Some(2), None]);
    assert_eq!(allocs, 0, "{bytes} bytes counted");
}

#[test]
fn an_empty_trie_answers_without_allocating() {
    let trie: DomainTrie<u32> = DomainTrie::new();
    let set = DomainSet::new();
    start();
    let found = (trie.search("www.example.com"), set.has("Bad..Name"));
    let (allocs, bytes) = stop();
    assert_eq!(found, (None, false));
    assert_eq!(allocs, 0, "{bytes} bytes counted");
}

#[tokio::test(flavor = "current_thread")]
async fn inflated_qdcount_does_not_preallocate_question_vec() {
    // 12-byte header claiming 65,535 questions: Hickory's Message::from_vec preallocates >2 MiB.
    let short_packet = [0x12, 0x34, 0x01, 0x00, 0xff, 0xff, 0, 0, 0, 0, 0, 0];
    start();
    let err = msg::decode(&short_packet);
    let (_, bytes) = stop();
    assert!(err.is_err());
    assert!(
        bytes < 4096,
        "msg::decode with QDCOUNT=65535 allocated {bytes} bytes"
    );

    // Client upstream decode entry.
    start();
    let client_err = crate::client::decode(&short_packet);
    let (_, client_bytes) = stop();
    assert!(client_err.is_err());
    assert!(
        client_bytes < 4096,
        "client::decode with QDCOUNT=65535 allocated {client_bytes} bytes"
    );

    // NOTIMP branch in admit also decodes via msg::decode.
    let notimp_packet = [0x12, 0x34, 0x20, 0x00, 0xff, 0xff, 0, 0, 0, 0, 0, 0];
    start();
    let admitted = msg::admit(&notimp_packet);
    let (_, notimp_bytes) = stop();
    assert!(matches!(admitted, msg::Admission::Reply(_)));
    assert!(
        notimp_bytes < 4096,
        "NOTIMP with QDCOUNT=65535 allocated {notimp_bytes} bytes"
    );

    // TCP/TUN-TCP (`handle_query`) and UDP/TUN-UDP (`handle_query_udp`) entries.
    let (resolver, _) = crate::tests::support::build(&crate::tests::support::config(&[]));
    start();
    let tcp_out = resolver.handle_query(&short_packet, Initiator::App).await;
    let (_, tcp_bytes) = stop();
    assert!(tcp_out.is_none());
    assert!(
        tcp_bytes < 4096,
        "handle_query with QDCOUNT=65535 allocated {tcp_bytes} bytes"
    );

    start();
    let udp_out = resolver
        .handle_query_udp(&short_packet, Initiator::App)
        .await;
    let (_, udp_bytes) = stop();
    assert!(udp_out.is_none());
    assert!(
        udp_bytes < 4096,
        "handle_query_udp with QDCOUNT=65535 allocated {udp_bytes} bytes"
    );

    // Large malformed packet whose body could hold 12,000 root questions: read_queries caps prealloc at 8.
    let mut wide = vec![0xffu8; 12 + 12_000 * 5];
    wide[..12].copy_from_slice(&[0x12, 0x34, 0x01, 0x00, 0x2e, 0xe0, 0, 0, 0, 0, 0, 0]);
    start();
    let wide_err = msg::decode(&wide);
    let (_, wide_bytes) = stop();
    assert!(wide_err.is_err());
    assert!(
        wide_bytes < 16 * 1024,
        "malformed body with QDCOUNT=12000 allocated {wide_bytes} bytes"
    );
}

#[test]
fn fit_udp_truncates_large_answer_in_one_pass() {
    let name = Name::from_ascii("many.test.").unwrap();
    let mut resp = Message::response(9, hickory_proto::op::OpCode::Query);
    resp.add_query(Query::query(name.clone(), RecordType::A));
    for i in 0..3000u32 {
        let ip = Ipv4Addr::from(0x0a00_0000u32 + i);
        resp.add_answer(msg::a_record(&name, 60, ip));
    }
    start();
    let wire = msg::fit_udp(resp, 512).unwrap();
    let (allocs, bytes) = stop();
    assert!(wire.len() <= 512);
    let parsed = msg::decode(&wire).unwrap();
    assert!(parsed.metadata.truncation);
    assert!(!parsed.answers.is_empty());
    // Quadratic pop-and-reencode allocated ~3000 Vecs (>100 MiB). Single-pass stays under 64 KiB.
    assert!(
        bytes < 64 * 1024,
        "fit_udp allocated {bytes} bytes across {allocs} allocations"
    );
}

#[test]
fn a_system_hosts_miss_does_not_allocate() {
    let hosts = Hosts::from_config(&HostsConfig::default(), true).unwrap();
    hosts.lookup("warm.invalid").ips();
    start();
    let found = hosts.lookup("nothing.invalid").ips();
    let (allocs, bytes) = stop();
    assert!(found.is_none());
    assert_eq!(allocs, 0, "{bytes} bytes counted");
}

/// A link with `reply` queued on it, so no task has to answer while the allocations are counted. The caller keeps the
/// upstream's socket: a query sent to a closed port draws an ICMP error, which Linux reports ahead of the queued reply.
#[allow(
    clippy::disallowed_methods,
    reason = "a loopback pair stands in for an upstream"
)]
async fn link_holding(reply: &[u8]) -> (UdpSocket, UdpLink) {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client.connect(server.local_addr().unwrap()).await.unwrap();
    server
        .send_to(reply, client.local_addr().unwrap())
        .await
        .unwrap();
    (server, UdpLink::Socket(client))
}

#[tokio::test(flavor = "current_thread")]
async fn a_udp_reply_leaves_the_rest_of_a_whole_message_buffer_unwritten() {
    let (_upstream, link) = link_holding(b"reply").await;
    let mut buf = Vec::new();
    start();
    let received = tokio::time::timeout(Duration::from_secs(5), link.recv(&mut buf)).await;
    stop();
    received.unwrap().unwrap();
    assert_eq!(buf, b"reply");
    assert!(
        buf.capacity() >= msg::MAX_MESSAGE_BYTES,
        "{}",
        buf.capacity()
    );
    let written = buf
        .spare_capacity_mut()
        .iter()
        // SAFETY: `Counting` filled the whole allocation when it handed it out.
        .filter(|byte| unsafe { byte.assume_init() } != POISON)
        .count();
    assert_eq!(written, 0, "bytes written past the reply");
}

#[tokio::test(flavor = "current_thread")]
async fn a_udp_exchange_takes_a_large_reply_without_zeroing_its_buffer() {
    let req = msg::build_query("zeroed.example.com", RecordType::A).unwrap();
    let mut large = msg::empty_answer(&req);
    large.answers = (0..200u32)
        .map(|i| msg::a_record(&req.queries[0].name, 60, Ipv4Addr::from(0x0a00_0000 + i)))
        .collect();
    let reply = msg::encode(&large).unwrap();
    assert!(reply.len() > 4096, "{} bytes", reply.len());
    let (_upstream, link) = link_holding(&reply).await;
    start();
    let answer = tokio::time::timeout(Duration::from_secs(5), exchange_datagram(&link, &req)).await;
    stop();
    assert_eq!(answer.unwrap().unwrap().answers.len(), 200);
    let zeroed = ZEROED.with(Cell::get);
    assert!(zeroed < 4096, "{zeroed} bytes zeroed");
}

#[tokio::test(flavor = "current_thread")]
async fn a_short_name_is_found_by_its_address_without_allocating() {
    let mut config = crate::tests::support::config(&[]);
    config.enhanced_mode = EnhancedMode::FakeIp;
    config.fake_ip_range = IpCidr::parse("198.18.0.1/16");
    let (resolver, _) = crate::tests::support::build(&config);
    let (_, pool) = resolver.fake_ip_pools().next().unwrap();
    // No longer than 12 bytes, which a `Host` holds inline on 32-bit targets too.
    let fake = pool.lookup("www.test.cn").unwrap();
    let real = "93.184.0.1".parse().unwrap();
    resolver.insert_host_by_ip(real, "api.test.cn");

    start();
    let again = pool.lookup("www.test.cn");
    let by_fake = resolver.find_answer_by_ip(fake);
    let by_real = resolver.find_answer_by_ip(real);
    let (allocs, bytes) = stop();
    assert_eq!(again, Some(fake));
    assert_eq!(by_fake.unwrap().0, "www.test.cn");
    assert_eq!(by_real.unwrap().0, "api.test.cn");
    assert_eq!(allocs, 0, "{bytes} bytes counted");
}

/// The allocations of serving `host`'s A question once it has been served before.
async fn served_again(resolver: &Resolver, host: &str) -> usize {
    let wire = crate::tests::support::query_bytes(host, RecordType::A);
    resolver
        .handle_query_udp(&wire, Initiator::App)
        .await
        .unwrap();
    let again = resolver.handle_query_udp(&wire, Initiator::App);
    start();
    let reply = again.await.unwrap();
    let (allocs, _) = stop();
    assert!(!msg::decode(&reply).unwrap().answers.is_empty());
    allocs
}

#[tokio::test(flavor = "current_thread")]
async fn a_served_fake_ip_allocates_for_the_name_and_the_reply() {
    let mut config = crate::tests::support::config(&[]);
    config.use_hosts = true;
    config.enhanced_mode = EnhancedMode::FakeIp;
    config.fake_ip_range = IpCidr::parse("198.18.0.1/16");
    let (resolver, _) = crate::tests::support::build(&config);
    let allocs = served_again(&resolver, "www.test.cn").await;
    assert!(allocs <= 11, "{allocs} allocations");
}

const SERVED_ADDRESSES: [Ipv4Addr; 3] = [
    Ipv4Addr::new(93, 184, 0, 1),
    Ipv4Addr::new(93, 184, 0, 2),
    Ipv4Addr::new(93, 184, 0, 3),
];

/// A redir-host resolver whose upstream answers `SERVED_ADDRESSES`.
async fn redir_host_over(
    events: Arc<dyn EventSink>,
) -> (Arc<Resolver>, crate::tests::support::Server) {
    let upstream = crate::tests::support::serve_udp(
        Arc::new(|req: &Message| {
            let mut resp = msg::empty_answer(req);
            resp.answers = SERVED_ADDRESSES
                .map(|ip| msg::a_record(&req.queries[0].name, 300, ip))
                .to_vec();
            Some(resp)
        }),
        Duration::ZERO,
    )
    .await;
    let mut config = crate::tests::support::config(&[upstream.udp_url()]);
    config.use_hosts = true;
    config.enhanced_mode = EnhancedMode::RedirHost;
    let sink = Arc::default();
    let mut deps = crate::tests::support::deps(&sink);
    deps.events = events;
    let resolver = Resolver::new(&config, &HostsConfig::default(), deps).unwrap();
    (resolver, upstream)
}

#[tokio::test(flavor = "current_thread")]
async fn a_served_cache_hit_copies_the_answer_once_and_maps_every_address() {
    let (resolver, _upstream) = redir_host_over(Arc::new(Quiet)).await;
    let allocs = served_again(&resolver, "www.test.cn").await;
    assert!(allocs <= 15, "{allocs} allocations");
    for ip in SERVED_ADDRESSES {
        let (name, _) = resolver.find_answer_by_ip(ip.into()).unwrap();
        assert_eq!(name, "www.test.cn");
    }
}

/// Subscribed to something, but not to DNS records.
struct Elsewhere;

impl EventSink for Elsewhere {
    fn enabled(&self) -> bool {
        true
    }

    fn wants_dns(&self) -> bool {
        false
    }

    fn publish(&self, event: concord_common::CoreEvent) {
        assert!(!matches!(event, concord_common::CoreEvent::Dns(_)));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_hit_with_no_dns_watcher_builds_no_record_and_keeps_its_id() {
    let (resolver, _upstream) = redir_host_over(Arc::new(Elsewhere)).await;
    let allocs = served_again(&resolver, "www.test.cn").await;
    // One more than with nothing subscribed at all: the id goes on the caller's trail.
    assert!(allocs <= 16, "{allocs} allocations");
    let (_, query) = resolver
        .find_answer_by_ip(SERVED_ADDRESSES[0].into())
        .unwrap();
    assert!(query.is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn a_dual_lookup_of_two_cached_families_starts_no_task() {
    let upstream = crate::tests::support::serve_udp(
        Arc::new(|req: &Message| {
            let query = req.queries.first()?;
            let mut resp = msg::empty_answer(req);
            resp.answers.push(match query.query_type {
                RecordType::A => msg::a_record(&query.name, 300, Ipv4Addr::new(93, 184, 0, 1)),
                _ => msg::aaaa_record(&query.name, 300, "2606:2800::1".parse().unwrap()),
            });
            Some(resp)
        }),
        Duration::ZERO,
    )
    .await;
    let config = crate::tests::support::config(&[upstream.udp_url()]);
    let sink = Arc::default();
    let mut deps = crate::tests::support::deps(&sink);
    deps.events = Arc::new(Quiet);
    let resolver = Resolver::new(&config, &HostsConfig::default(), deps).unwrap();
    let lookup = || resolver.lookup("www.test.cn", IpVersion::Dual, Initiator::App);
    lookup().await.unwrap();
    let again = lookup();
    start();
    let answer = again.await.unwrap();
    let (allocs, bytes) = stop();
    assert_eq!((answer.v4.len(), answer.v6.len()), (1, 1));
    assert!(allocs <= 10, "{allocs} allocations, {bytes} bytes");
}

#[test]
fn a_configured_address_only_allocates_the_returned_ips() {
    let ips = vec!["192.0.2.1".parse().unwrap()];
    let entries = vec![HostEntry {
        domain: "+.example.test".into(),
        value: HostValue::Ips(ips.clone()),
    }];
    let hosts = Hosts::from_config(&HostsConfig { entries }, false).unwrap();
    start();
    let found = hosts.lookup("A.example.test").ips();
    let (allocs, _) = stop();
    assert_eq!(found, Some(ips));
    assert_eq!(allocs, 1);
}
