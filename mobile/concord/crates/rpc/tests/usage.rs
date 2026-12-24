//! `usage.*` as hosts reach it, over a server and a core that proxies.

#![allow(
    clippy::disallowed_methods,
    reason = "the peers here stand for the outside world, not the core's own sockets"
)]

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use concord_api::{Control, ControlOptions, EventBus};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_rpc::{Server, ServerConfig};
use concord_test_support::port_to_bind_later;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

mod support;
use support::MemoryChannel;

const PATIENCE: Duration = Duration::from_secs(20);

struct Host {
    channel: MemoryChannel,
    session: JoinHandle<()>,
    last_id: u64,
}

impl Host {
    async fn open(server: &Arc<Server<Control>>) -> Host {
        let (channel, theirs) = MemoryChannel::pair(16);
        let server = server.clone();
        let session = tokio::spawn(async move { server.serve(theirs).await });
        let mut host = Host {
            channel,
            session,
            last_id: 0,
        };
        host.done(
            "core.hello",
            json!({"protocol": {"min": 1, "max": 1}, "client": {"name": "test", "version": "0"}}),
        )
        .await;
        host
    }

    async fn close(self) {
        drop(self.channel);
        timeout(PATIENCE, self.session).await.unwrap().unwrap();
    }

    async fn exchange(&mut self, id: Value, method: &str, params: Value) -> Value {
        let call = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        assert!(self.channel.send(call.to_string().into_bytes()).await);
        let reply = timeout(PATIENCE, self.channel.recv()).await.unwrap();
        let reply: Value = serde_json::from_slice(&reply.unwrap()).unwrap();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        self.exchange(json!(self.last_id), method, params).await
    }

    async fn done(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.call(method, params).await;
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].take()
    }
}

struct Core {
    server: Arc<Server<Control>>,
    control: Arc<Control>,
    engine: Arc<Engine>,
    proxy: u16,
    _home: tempfile::TempDir,
}

impl Core {
    /// A core proxying on `proxy`, and the session that started it.
    async fn start(config: ServerConfig, profile: &str) -> (Core, Host) {
        let home = tempfile::tempdir().unwrap();
        let bus = EventBus::new();
        let engine = Engine::new(EngineConfig {
            sink: bus.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let control = Control::new(engine.clone(), bus, ControlOptions::default());
        let server = Arc::new(Server::with_config(control.clone(), config));
        let proxy = port_to_bind_later();
        std::fs::write(
            home.path().join("config.yaml"),
            format!("mixed-port: {proxy}\n{profile}"),
        )
        .unwrap();
        let mut host = Host::open(&server).await;
        host.done("core.init", json!({"home": home.path().to_str().unwrap()}))
            .await;
        let profile = home.path().join("config.yaml");
        let source = json!({"whole": {"path": profile.to_str().unwrap()}});
        host.done("config.apply", json!({"source": source})).await;
        host.done("engine.start", json!({})).await;
        let core = Core {
            server,
            control,
            engine,
            proxy,
            _home: home,
        };
        (core, host)
    }

    /// Returns once the connection has ended, so all it moved is counted.
    async fn ping(&self, host: &str) {
        ping_through(self.proxy, host).await;
        timeout(PATIENCE, async {
            while self.engine.connection_count() != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}

async fn echo_once() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut ping = [0u8; 4];
        stream.read_exact(&mut ping).await.unwrap();
        stream.write_all(&ping).await.unwrap();
    });
    port
}

async fn ping_through(proxy: u16, host: &str) {
    let target = echo_once().await;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    let request = format!("CONNECT {host}:{target} HTTP/1.1\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    stream.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
}

fn empty() -> Value {
    json!({"id": 0, "entries": []})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_is_taken_again_until_acked_whichever_session_asks() {
    let (core, mut first) =
        Core::start(ServerConfig::default(), "rules:\n  - MATCH,DIRECT\n").await;
    assert_eq!(first.done("usage.take", json!({})).await, empty());
    core.ping("127.0.0.1").await;

    let batch = first.done("usage.take", json!({})).await;
    let entry = &batch["entries"][0];
    let slot = entry["slot"].as_u64().unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert_eq!(slot % 900_000, 0, "{batch}");
    assert!(now.as_millis() as u64 - slot < 2 * 900_000, "{batch}");
    assert_eq!(
        *entry,
        json!({"slot": slot, "app": entry["app"], "domain": "127.0.0.1", "host": "127.0.0.1",
            "node": "DIRECT", "direct": true, "up": 4, "down": 4})
    );
    assert_eq!(batch["entries"].as_array().unwrap().len(), 1);
    assert_eq!(first.done("usage.take", json!({})).await, batch);
    for bad in [json!({}), json!({"id": "1"})] {
        let refused = first.call("usage.ack", bad).await;
        assert_eq!(
            refused["error"]["data"]["kind"], "invalid_params",
            "{refused}"
        );
    }

    let mut second = Host::open(&core.server).await;
    first.close().await;
    assert_eq!(second.done("usage.take", json!({})).await, batch);
    second.done("usage.ack", json!({"id": batch["id"]})).await;
    assert_eq!(second.done("usage.take", json!({})).await, empty());
    core.ping("127.0.0.1").await;
    second.done("usage.stop", json!({})).await;
    assert_eq!(second.done("usage.take", json!({})).await, empty());

    core.control.shutdown().await;
}

const LIMIT: u64 = 8 * 1024;

fn limited() -> ServerConfig {
    ServerConfig {
        max_message: LIMIT,
        max_reply: LIMIT,
    }
}

fn through(node: &str) -> String {
    format!(
        "hosts:\n  '*.usage.test': 127.0.0.1\n\
         proxies:\n  - {{name: {node}, type: direct}}\n\
         rules:\n  - MATCH,{node}\n"
    )
}

/// The one entry of a ping to `a.usage.test` over `node`, with no process looked up.
fn entry_over(slot: u64, node: &str) -> Value {
    json!({"slot": slot, "app": "", "domain": "usage.test", "host": "a.usage.test",
        "node": node, "direct": true, "up": 4, "down": 4})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_goes_only_when_its_whole_reply_is_over_the_limit() {
    // Any slot or batch id of today is 13 digits.
    const MILLIS: u64 = 1_000_000_000_000;
    let reply = json!({"jsonrpc": "2.0", "id": 7,
        "result": {"id": MILLIS, "entries": [entry_over(MILLIS, "")]}});
    let fills = LIMIT as usize - reply.to_string().len();

    for (length, named) in [(fills, true), (fills + 1, false)] {
        let node = "n".repeat(length);
        let profile = format!("find-process-mode: off\n{}", through(&node));
        let (core, mut host) = Core::start(limited(), &profile).await;
        assert_eq!(host.done("usage.take", json!({})).await, empty());
        core.ping("a.usage.test").await;

        let reply = host.exchange(json!(7), "usage.take", json!({})).await;

        let entry = &reply["result"]["entries"][0];
        let slot = entry["slot"].as_u64().unwrap_or_default();
        if named {
            assert_eq!(*entry, entry_over(slot, &node), "{reply}");
            assert_eq!(reply.to_string().len(), LIMIT as usize);
        } else {
            assert_eq!(
                *entry,
                json!({"slot": slot, "app": "", "domain": "", "host": "", "node": "",
                    "direct": true, "up": 4, "down": 4})
            );
        }
        core.control.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_taken_batch_comes_again_to_a_reply_that_just_holds_it() {
    let (core, mut host) = Core::start(limited(), "rules:\n  - MATCH,DIRECT\n").await;
    // Leaves a reply room for the empty batch, though not for the head of a taken one.
    let longest = json!("i".repeat(LIMIT as usize - 59));
    let reply = host.exchange(longest, "usage.take", json!({})).await;
    assert_eq!(reply["result"], empty(), "{}", reply["error"]);
    core.ping("127.0.0.1").await;
    let batch = host.done("usage.take", json!({})).await;
    let around = json!({"jsonrpc": "2.0", "id": "", "result": batch}).to_string();
    let id = json!("i".repeat(LIMIT as usize - around.len()));

    let reply = host.exchange(id, "usage.take", json!({})).await;

    assert_eq!(reply["result"], batch);
    assert_eq!(reply.to_string().len(), LIMIT as usize);
    core.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_request_id_leaves_its_batch_less_room() {
    let (core, mut host) = Core::start(limited(), &through(&"n".repeat(1500))).await;
    assert_eq!(host.done("usage.take", json!({})).await, empty());
    for name in [
        "a.usage.test",
        "b.usage.test",
        "c.usage.test",
        "d.usage.test",
    ] {
        core.ping(name).await;
    }

    let id = json!("i".repeat(4000));
    let reply = host.exchange(id, "usage.take", json!({})).await;

    let entries = reply["result"]["entries"].as_array();
    assert_eq!(entries.map(Vec::len), Some(2), "{reply}");
    core.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_keeps_to_a_request_though_a_reply_may_be_larger() {
    let config = ServerConfig {
        max_message: LIMIT,
        ..ServerConfig::default()
    };
    let (core, mut host) = Core::start(config, &through(&"n".repeat(5000))).await;
    assert_eq!(host.done("usage.take", json!({})).await, empty());
    for name in ["a.usage.test", "b.usage.test", "c.usage.test"] {
        core.ping(name).await;
    }

    let batch = host.done("usage.take", json!({})).await;

    assert_eq!(
        batch["entries"].as_array().map(Vec::len),
        Some(1),
        "{batch}"
    );
    core.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batches_are_cut_to_what_this_servers_reply_to_this_id_holds() {
    // More than half the limit, so one entry fills most of a reply and two never fit.
    let node = "n".repeat(5000);
    let hosts = ["a.usage.test", "b.usage.test", "c.usage.test"];
    let (core, mut host) = Core::start(limited(), &through(&node)).await;
    assert_eq!(host.done("usage.take", json!({})).await, empty());
    for name in hosts {
        core.ping(name).await;
    }
    // Leaves a reply room for an empty batch and for the refusal, but not for any entry.
    let long_id = json!("i".repeat(LIMIT as usize - 150));
    let refused = host
        .exchange(long_id.clone(), "usage.take", json!({}))
        .await;
    assert_eq!(
        refused["error"]["data"]["kind"], "payload_too_large",
        "{refused}"
    );

    let mut taken = Vec::new();
    loop {
        let batch = host.done("usage.take", json!({})).await;
        if batch["id"] == 0 {
            break;
        }
        let refused = host
            .exchange(long_id.clone(), "usage.take", json!({}))
            .await;
        assert_eq!(
            refused["error"]["data"]["kind"], "payload_too_large",
            "{refused}"
        );
        assert_eq!(host.done("usage.take", json!({})).await, batch);
        let entries = batch["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "{batch}");
        assert_eq!(entries[0]["node"], node.as_str());
        taken.push(entries[0]["host"].as_str().unwrap().to_string());
        host.done("usage.ack", json!({"id": batch["id"]})).await;
    }
    taken.sort_unstable();
    assert_eq!(taken, hosts);

    core.control.shutdown().await;
}
