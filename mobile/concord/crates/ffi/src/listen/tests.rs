use std::ffi::{CString, c_char};
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use concord_api::{Control, ControlOptions, EventBus};
use concord_engine::{Engine, EngineConfig, HostProfile};
use concord_ipc::{FramedChannel, HANDSHAKE_TIMEOUT, Token};
use concord_platform::NativePlatform;
use concord_rpc::{Incoming, MessageChannel, MessageReader, MessageWriter, Server};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::runtime::Handle;

use super::{ListenError, concord_listen, concord_listen_stop};
use crate::Hub;

const TOKEN: &str = "00112233445566778899aabbccddeeff";
const OTHER: &str = "ffeeddccbbaa99887766554433221100";

/// Shorter than the handshake timeout, so what ends inside it was not ended by that timer.
const SOON: Duration = Duration::from_secs(2);

fn token(text: &str) -> Token {
    Token::parse(text).unwrap()
}

fn hub() -> Arc<Hub> {
    Hub::new(Handle::current(), server())
}

fn server() -> Arc<Server<Control>> {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine, bus, ControlOptions::default());
    Arc::new(Server::new(control))
}

/// `/tmp` rather than `TMPDIR`, whose path can leave no room in a `sockaddr_un`.
fn home() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("c.sock");
    (dir, path)
}

async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, work).await.expect("timed out")
}

struct Client {
    reader: concord_ipc::FramedReader<UnixStream>,
    writer: concord_ipc::FramedWriter<UnixStream>,
}

impl Client {
    async fn connect(path: &Path, text: &str) -> Client {
        let mut stream = UnixStream::connect(path).await.unwrap();
        within(SOON, concord_ipc::initiate(&mut stream, &token(text)))
            .await
            .unwrap();
        let (reader, writer) = FramedChannel::host(stream).split();
        Client { reader, writer }
    }

    async fn send(&mut self, message: &Value) {
        self.writer
            .send(message.to_string().into_bytes())
            .await
            .map_err(|_| "send")
            .unwrap();
    }

    async fn hello(&mut self) -> Value {
        self.send(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "core.hello", "params": {
            "protocol": {"min": 1, "max": 1},
            "client": {"name": "test", "version": "0"}}}),
        )
        .await;
        match within(SOON, self.reader.recv()).await.unwrap() {
            Some(Incoming::Message(bytes)) => serde_json::from_slice(&bytes).unwrap(),
            _ => panic!("the session ended instead of answering"),
        }
    }

    async fn ended(&mut self) {
        match within(SOON, self.reader.recv()).await {
            Ok(None) | Err(_) => {}
            Ok(Some(_)) => panic!("a message arrived where the session should have ended"),
        }
    }
}

async fn closed(stream: &mut UnixStream, limit: Duration) {
    let read = within(limit, stream.read(&mut [0u8; 1])).await;
    assert!(matches!(read, Ok(0) | Err(_)), "the connection is open");
}

#[tokio::test]
async fn a_client_that_holds_the_token_gets_a_session() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let reply = Client::connect(&path, TOKEN).await.hello().await;
    assert_eq!(reply["result"]["server"]["implementation"], "concord");
}

#[tokio::test]
async fn a_client_whose_proof_is_wrong_gets_no_session() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let mut stream = UnixStream::connect(&path).await.unwrap();
    let mut nonce = 16u32.to_le_bytes().to_vec();
    nonce.extend_from_slice(&[7; 16]);
    stream.write_all(&nonce).await.unwrap();
    within(SOON, stream.read_exact(&mut [0u8; 4 + 48]))
        .await
        .unwrap();
    let mut proof = 32u32.to_le_bytes().to_vec();
    proof.extend_from_slice(&[0; 32]);
    stream.write_all(&proof).await.unwrap();
    closed(&mut stream, SOON).await;
}

#[tokio::test(start_paused = true)]
async fn a_client_that_never_speaks_is_dropped_by_the_handshake_timeout() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let mut silent = UnixStream::connect(&path).await.unwrap();
    closed(&mut silent, HANDSHAKE_TIMEOUT * 2).await;
}

#[tokio::test]
async fn a_client_that_never_speaks_does_not_hold_up_the_next() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let _silent = UnixStream::connect(&path).await.unwrap();
    Client::connect(&path, TOKEN).await.hello().await;
}

#[tokio::test]
async fn a_reconnecting_client_is_served_while_its_old_session_lives() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let mut old = Client::connect(&path, TOKEN).await;
    old.hello().await;
    let mut new = Client::connect(&path, TOKEN).await;
    new.hello().await;
    drop(new);
    let reply = old.hello().await;
    assert_eq!(reply["result"]["server"]["implementation"], "concord");
}

#[tokio::test]
async fn the_socket_is_its_owners_alone() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn a_socket_left_behind_is_replaced() {
    let hub = hub();
    let (_dir, path) = home();
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());

    hub.listen(&path, token(TOKEN)).unwrap();
    Client::connect(&path, TOKEN).await.hello().await;
}

#[tokio::test]
async fn a_file_that_is_not_a_socket_is_refused_and_kept() {
    let hub = hub();
    let (_dir, path) = home();
    std::fs::write(&path, b"kept").unwrap();

    let refused = hub.listen(&path, token(TOKEN));
    assert!(matches!(refused, Err(ListenError::NotASocket)));
    assert_eq!(std::fs::read(&path).unwrap(), b"kept");
}

#[tokio::test]
async fn a_link_to_a_socket_is_refused_and_both_are_kept() {
    let hub = hub();
    let (dir, path) = home();
    let other = dir.path().join("o.sock");
    let _other = std::os::unix::net::UnixListener::bind(&other).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();

    let refused = hub.listen(&path, token(TOKEN));
    assert!(matches!(refused, Err(ListenError::NotASocket)));
    assert_eq!(std::fs::read_link(&path).unwrap(), other);
    assert!(other.exists());
}

#[tokio::test]
async fn a_path_that_does_not_fit_an_address_is_named_as_such() {
    let hub = hub();
    let (dir, _) = home();
    let refused = hub.listen(&dir.path().join("s".repeat(120)), token(TOKEN));
    assert!(matches!(refused, Err(ListenError::PathTooLong)));
}

#[tokio::test]
async fn a_second_listen_is_refused_and_leaves_the_first_serving() {
    let hub = hub();
    let (dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    let second = dir.path().join("d.sock");
    let refused = hub.listen(&second, token(OTHER));
    assert!(matches!(refused, Err(ListenError::AlreadyListening)));
    assert!(!second.exists());
    Client::connect(&path, TOKEN).await.hello().await;
}

#[tokio::test]
async fn the_socket_is_gone_when_stop_returns() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();

    hub.listen_stop();
    assert!(!path.exists());
    hub.listen_stop();
}

#[tokio::test]
async fn stopping_ends_the_sessions_accepted() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();
    let mut client = Client::connect(&path, TOKEN).await;
    client.hello().await;

    hub.listen_stop();
    client.ended().await;
}

#[tokio::test]
async fn stopping_ends_a_handshake_under_way() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();
    let mut stream = UnixStream::connect(&path).await.unwrap();
    let mut nonce = 16u32.to_le_bytes().to_vec();
    nonce.extend_from_slice(&[7; 16]);
    stream.write_all(&nonce).await.unwrap();
    within(SOON, stream.read_exact(&mut [0u8; 4 + 48]))
        .await
        .unwrap();

    hub.listen_stop();
    closed(&mut stream, SOON).await;
}

#[tokio::test]
async fn a_core_that_stopped_listening_does_not_listen_again() {
    let hub = hub();
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();
    hub.listen_stop();

    let refused = hub.listen(&path, token(OTHER));
    assert!(matches!(refused, Err(ListenError::Stopped)));
    assert!(!path.exists());
}

#[tokio::test]
async fn dropping_the_hub_closes_its_listener_and_sessions() {
    let server = server();
    let hub = Hub::new(Handle::current(), server.clone());
    let (_dir, path) = home();
    hub.listen(&path, token(TOKEN)).unwrap();
    let mut client = Client::connect(&path, TOKEN).await;
    client.hello().await;

    drop(hub);
    assert!(!path.exists());
    client.ended().await;
    within(SOON, async {
        while Arc::strong_count(&server) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[test]
fn the_c_functions_serve_the_installed_hub_and_say_why_they_refuse() {
    crate::tests::install_world();
    let (_dir, path) = home();
    let c = |text: &str| CString::new(text).unwrap();
    let (address, good, bad) = (c(path.to_str().unwrap()), c(TOKEN), c("short"));
    let call = |path: *const c_char, token: *const c_char| {
        // SAFETY: every caller passes null or a `CString` that outlives the call.
        unsafe { concord_listen(path, token) }
    };
    let listen = |path: &CString, token: &CString| call(path.as_ptr(), token.as_ptr());

    assert_eq!(call(std::ptr::null(), good.as_ptr()), -2);
    assert_eq!(call(address.as_ptr(), std::ptr::null()), -2);
    assert_eq!(listen(&address, &bad), -2);
    assert_eq!(listen(&c(""), &good), -2);
    assert_eq!(listen(&c(&"/s".repeat(80)), &good), -3);
    std::fs::write(&path, b"kept").unwrap();
    assert_eq!(listen(&address, &good), -5);
    std::fs::remove_file(&path).unwrap();
    let nowhere = c(path.join("under/c.sock").to_str().unwrap());
    assert_eq!(listen(&nowhere, &good), -6);
    assert_eq!(listen(&address, &good), 0);
    assert_eq!(listen(&address, &good), -4);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let reply = runtime.block_on(async { Client::connect(&path, TOKEN).await.hello().await });
    assert_eq!(reply["result"]["server"]["implementation"], "concord");

    concord_listen_stop();
    assert!(!path.exists());
    assert_eq!(listen(&address, &good), -7);
}
