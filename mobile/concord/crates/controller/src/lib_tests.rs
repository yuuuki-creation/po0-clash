#![allow(
    clippy::disallowed_methods,
    reason = "the dashboard here is the outside world, not the core's own sockets"
)]

use std::sync::Arc;
use std::time::Duration;

use concord_api::{Control, ControlOptions, ControllerSettings, EventBus};
use concord_common::Tasks;
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::run;

const PATIENCE: Duration = Duration::from_secs(10);

/// The status of one request on `connection`, which stays open after it.
async fn status(connection: &mut BufReader<TcpStream>, secret: Option<&str>) -> u16 {
    let mut request = "GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\n".to_string();
    if let Some(secret) = secret {
        request.push_str(&format!("Authorization: Bearer {secret}\r\n"));
    }
    request.push_str("\r\n");
    let sent = connection.get_mut().write_all(request.as_bytes());
    sent.await.unwrap();
    let answer = async {
        let mut line = String::new();
        connection.read_line(&mut line).await.unwrap();
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        let mut length = 0;
        loop {
            line.clear();
            connection.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        connection.read_exact(&mut vec![0; length]).await.unwrap();
        status
    };
    tokio::time::timeout(PATIENCE, answer)
        .await
        .expect("no answer")
}

/// A controller serving `open`, its settings in force behind the sender, and one connection to it.
async fn serving(
    open: impl FnOnce(u16) -> ControllerSettings,
) -> (watch::Sender<ControllerSettings>, BufReader<TcpStream>) {
    let engine = Engine::new(EngineConfig {
        sink: EventBus::new(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine, EventBus::new(), ControlOptions::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let open = open(port);
    let (set, in_force) = watch::channel(open.clone());
    let sessions = Tasks::current(TaskTracker::new(), CancellationToken::new());
    tokio::spawn(run(control, listener, (Arc::new(open), in_force), sessions));
    let connection = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    (set, BufReader::new(connection))
}

fn guarded(port: u16) -> ControllerSettings {
    ControllerSettings {
        address: format!("127.0.0.1:{port}"),
        secret: "old".into(),
        ..ControllerSettings::default()
    }
}

#[tokio::test]
async fn a_kept_connection_is_answered_by_nothing_once_the_controller_closes() {
    let (set, mut connection) = serving(guarded).await;
    assert_eq!(status(&mut connection, Some("old")).await, 200);

    set.send(ControllerSettings::default()).unwrap();
    assert_eq!(status(&mut connection, None).await, 503);
}

#[tokio::test]
async fn a_kept_connection_is_answered_by_nothing_once_the_controller_moves() {
    let (set, mut connection) = serving(guarded).await;
    assert_eq!(status(&mut connection, Some("old")).await, 200);

    set.send(ControllerSettings {
        address: "127.0.0.1:1".into(),
        secret: String::new(),
        ..ControllerSettings::default()
    })
    .unwrap();
    assert_eq!(status(&mut connection, None).await, 503);
}

#[tokio::test]
async fn a_kept_connection_needs_the_secret_in_force_for_each_request() {
    let (set, mut connection) = serving(guarded).await;
    assert_eq!(status(&mut connection, Some("old")).await, 200);

    set.send_modify(|settings| settings.secret = "new".into());
    assert_eq!(status(&mut connection, Some("old")).await, 401);
    assert_eq!(status(&mut connection, Some("new")).await, 200);
}
