use super::*;
use concord_engine::ProfileSource;

const BROKEN: &str = "rules:\n  - NOT-A-RULE,x,DIRECT\n";

/// A TCP echo that counts the connections it accepts.
async fn counted_echo() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    (addr, accepted)
}

/// A UDP socket that notes each datagram it receives and answers none.
async fn noted_sink() -> (SocketAddr, Arc<tokio::sync::Notify>, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let arrived = Arc::new(tokio::sync::Notify::new());
    let received = Arc::new(AtomicUsize::new(0));
    let (note, count) = (arrived.clone(), Arc::clone(&received));
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while socket.recv_from(&mut buf).await.is_ok() {
            count.fetch_add(1, Ordering::SeqCst);
            note.notify_waiters();
        }
    });
    (addr, arrived, received)
}

/// Sends one datagram to `target` through the SOCKS5 relay on `port`; the control stream is
/// returned so the association outlives the send.
async fn socks_datagram(port: u16, target: SocketAddr) -> TcpStream {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 expected")
    };
    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    control.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    control.read_exact(&mut method).await.unwrap();
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0);
    let relay = SocketAddr::from((
        Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]),
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut packet = vec![0, 0, 0, 1];
    packet.extend_from_slice(&target.ip().octets());
    packet.extend_from_slice(&target.port().to_be_bytes());
    packet.extend_from_slice(b"datagram");
    socket.send_to(&packet, relay).await.unwrap();
    control
}

fn host_patch(port: u16) -> UpdateRequest {
    UpdateRequest::from(GeneralPatch {
        mixed_port: Some(port),
        mode: Some(concord_common::TunnelMode::Direct),
        ..GeneralPatch::default()
    })
}

/// Opens the listeners a host patches onto the fallback, as FlClash does after every apply.
async fn patched_fallback(rig: &Rig, port: u16) {
    assert!(rig.engine.general().await.unwrap().fell_back);
    rig.engine.update(host_patch(port)).await.unwrap();
    rig.engine.start_listeners().await;
}

/// Neither the TCP target nor the UDP one sees anything from the core on `port`.
async fn nothing_leaves(port: u16) {
    let (echo, accepted) = counted_echo().await;
    let (sink, arrived, received) = noted_sink().await;
    assert!(refused(port, echo).await, "a connection got through");
    let _association = socks_datagram(port, sink).await;
    let reached = notified_until(&arrived, Duration::from_secs(1), || {
        received.load(Ordering::SeqCst) > 0
    })
    .await;
    assert!(!reached, "a datagram got through");
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "the core dialed the target"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_rejected_while_one_runs_closes_its_connections_and_refuses_every_new_one() {
    let (echo, _) = counted_echo().await;
    let rig = Rig::new();
    rig.apply("rules:\n  - MATCH,DIRECT\n").await.unwrap();
    rig.engine.start_listeners().await;
    let mut open = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut open).await;

    let failure = rig.apply(BROKEN).await.unwrap_err();
    assert!(
        matches!(
            failure,
            Failure::ConfigRejected {
                fell_back: true,
                ..
            }
        ),
        "{failure:?}"
    );
    let mut rest = [0u8; 1];
    let ended = timeout(PATIENCE, open.read(&mut rest))
        .await
        .expect("the old connection stays open");
    assert!(matches!(ended, Ok(0) | Err(_)), "{ended:?}");

    patched_fallback(&rig, rig.mixed).await;
    nothing_leaves(rig.mixed).await;

    rig.apply("rules:\n  - MATCH,DIRECT\n").await.unwrap();
    assert!(!rig.engine.general().await.unwrap().fell_back);
    let mut stream = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut stream).await;
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_the_host_asks_for_refuses_every_connection() {
    let rig = Rig::new();
    rig.engine
        .setup(SetupRequest {
            source: ProfileSource::Fallback {
                reason: "the script failed".into(),
            },
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    patched_fallback(&rig, rig.mixed).await;
    nothing_leaves(rig.mixed).await;
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replayed_fallback_refuses_every_connection_on_the_ports_it_saved() {
    let first = Rig::new();
    first.apply(BROKEN).await.unwrap_err();
    patched_fallback(&first, first.mixed).await;
    let saved = first.mixed;
    first.engine.shutdown().await;
    let Rig { home, .. } = first;

    let next = Rig::at(home);
    next.engine
        .setup(SetupRequest {
            source: ProfileSource::Replay { legacy: None },
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    assert!(next.engine.general().await.unwrap().fell_back);
    next.engine.start_listeners().await;
    nothing_leaves(saved).await;
    next.engine.shutdown().await;
}
