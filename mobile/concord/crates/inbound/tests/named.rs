#![allow(
    clippy::disallowed_methods,
    reason = "test clients dial loopback directly"
)]

mod common;

use std::io;
use std::net::{SocketAddr, TcpListener as StdListener, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use concord_common::serve::{
    InboundCx, OnUdp, Protocol, ReloadOutcome, StartedUdp, UdpEndpoint, UdpEndpointService,
    UdpReload, UdpServe,
};
use concord_common::{InboundKind, Tasks};
use concord_inbound::{
    ListenError, ListenSpec, ListenerId, Listeners, NamedListener, ProxyAuth, Service,
};
use concord_test_support::port_to_bind_later;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;

fn named(name: &str, bind: SocketAddr, service: Service) -> NamedListener {
    NamedListener {
        id: ListenerId::Named(name.into()),
        name: name.into(),
        label: format!("{name} listener"),
        binds: vec![bind],
        routing_mark: 0,
        special: None,
        service,
    }
}

fn socks() -> Service {
    Service::Socks {
        auth: ProxyAuth::Open,
        udp: false,
    }
}

async fn apply(
    listeners: &Listeners,
    named: Vec<NamedListener>,
    fake: &Arc<Fake>,
) -> Vec<ListenError> {
    listeners
        .reconcile_with(
            &ListenSpec::default(),
            named,
            fake.clone(),
            None,
            Tasks::current(Default::default(), Default::default()),
        )
        .await
}

fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[tokio::test]
async fn a_named_listener_takes_its_new_service_on_the_socket_it_kept() {
    let addr = loopback(port_to_bind_later());
    let (listeners, fake) = (Listeners::new(), Fake::echo());
    assert!(
        apply(&listeners, vec![named("side", addr, socks())], &fake)
            .await
            .is_empty()
    );
    let mut live = socks5_session(addr, "keep.test", 80).await;
    assert_eq!(&*fake.flow(0).inbound.name, "side");

    let http = Service::Http(ProxyAuth::Open);
    assert!(
        apply(&listeners, vec![named("side", addr, http)], &fake)
            .await
            .is_empty()
    );
    live.write_all(b"still").await.unwrap();
    assert_eq!(read_exact(&mut live, 5).await, b"still");
    let mut fresh = connect(addr).await;
    fresh
        .write_all(b"CONNECT next.test:80 HTTP/1.1\r\nHost: next.test:80\r\n\r\n")
        .await
        .unwrap();
    assert!(
        read_until(&mut fresh, b"\r\n\r\n")
            .await
            .starts_with(b"HTTP/1.1 200")
    );
}

#[tokio::test]
async fn a_named_port_that_could_not_bind_is_tried_again_and_its_neighbour_runs() {
    let taken = StdListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap();
    let free = loopback(port_to_bind_later());
    let (listeners, fake) = (Listeners::new(), Fake::echo());
    let wanted = || vec![named("busy", busy, socks()), named("free", free, socks())];

    let errors = apply(&listeners, wanted(), &fake).await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].id, ListenerId::Named("busy".into()));
    assert_eq!(errors[0].source.kind(), io::ErrorKind::AddrInUse);
    drop(socks5_session(free, "up.test", 80).await);

    drop(taken);
    assert!(apply(&listeners, wanted(), &fake).await.is_empty());
    drop(socks5_session(busy, "late.test", 80).await);
}

#[tokio::test]
async fn stopping_releases_every_named_port() {
    let addr = loopback(port_to_bind_later());
    let (listeners, fake) = (Listeners::new(), Fake::echo());
    assert!(
        apply(&listeners, vec![named("side", addr, socks())], &fake)
            .await
            .is_empty()
    );
    stop_listeners(&listeners).await;
    assert!(TcpStream::connect(addr).await.is_err());
    assert!(StdListener::bind(addr).is_ok(), "the port is still held");
}

#[tokio::test]
async fn a_listener_listed_twice_runs_once_and_its_port_is_still_released() {
    let addr = loopback(port_to_bind_later());
    let (listeners, fake) = (Listeners::new(), Fake::echo());
    let tunnel = |addr| NamedListener {
        id: ListenerId::Tunnel(format!("tcp,{addr},example.com:80").into()),
        ..named("", addr, socks())
    };
    for _ in 0..2 {
        let errors = apply(&listeners, vec![tunnel(addr), tunnel(addr)], &fake).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert!(TcpStream::connect(addr).await.is_ok());
    }
    stop_listeners(&listeners).await;
    assert!(StdListener::bind(addr).is_ok(), "the port is still held");
}

struct EchoEndpoint {
    tag: &'static [u8],
    key: u64,
    starts: Arc<AtomicUsize>,
}

impl UdpEndpoint for EchoEndpoint {
    fn start(
        self: Arc<Self>,
        socket: StdUdpSocket,
        cx: Arc<InboundCx>,
    ) -> io::Result<StartedUdp<UdpReload<Self>>> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        socket.set_nonblocking(true)?;
        let socket = UdpSocket::from_std(socket)?;
        let key = self.key;
        let (tx, mut rx) = watch::channel((self, cx));
        let reload: UdpReload<Self> = Box::new(move |next, cx| {
            if next.key != key || tx.send((next, cx)).is_err() {
                return ReloadOutcome::Rebind;
            }
            ReloadOutcome::Applied
        });
        let fut = Box::pin(async move {
            let (mut serving, mut cx) = rx.borrow_and_update().clone();
            let mut buf = [0u8; 64];
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        (serving, cx) = rx.borrow_and_update().clone();
                    }
                    got = socket.recv_from(&mut buf) => {
                        let Ok((n, from)) = got else { return; };
                        let mut reply = serving.tag.to_vec();
                        reply.push(b':');
                        reply.extend_from_slice(cx.name.as_bytes());
                        reply.push(b':');
                        reply.extend_from_slice(&buf[..n]);
                        let _ = socket.send_to(&reply, from).await;
                    }
                }
            }
        });
        Ok((reload, UdpServe::in_task(fut)))
    }
}

struct AltEndpoint {
    starts: Arc<AtomicUsize>,
}

impl UdpEndpoint for AltEndpoint {
    fn start(
        self: Arc<Self>,
        socket: StdUdpSocket,
        _cx: Arc<InboundCx>,
    ) -> io::Result<StartedUdp<UdpReload<Self>>> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        socket.set_nonblocking(true)?;
        let socket = UdpSocket::from_std(socket)?;
        let (tx, mut rx) = watch::channel(());
        let reload: UdpReload<Self> = Box::new(move |_, _| {
            let _ = &tx;
            ReloadOutcome::Applied
        });
        let fut = Box::pin(async move {
            let mut buf = [0u8; 64];
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    got = socket.recv_from(&mut buf) => {
                        let Ok((n, from)) = got else { return; };
                        let mut reply = b"alt:".to_vec();
                        reply.extend_from_slice(&buf[..n]);
                        let _ = socket.send_to(&reply, from).await;
                    }
                }
            }
        });
        Ok((reload, UdpServe::in_task(fut)))
    }
}

fn endpoint_service(tag: &'static [u8], key: u64, starts: &Arc<AtomicUsize>) -> Service {
    Service::Protocol(Protocol {
        kind: InboundKind::Hysteria2,
        stream: None,
        udp: Some(OnUdp::Endpoint(UdpEndpointService::new(EchoEndpoint {
            tag,
            key,
            starts: starts.clone(),
        }))),
    })
}

fn alt_endpoint_service(starts: &Arc<AtomicUsize>) -> Service {
    Service::Protocol(Protocol {
        kind: InboundKind::Hysteria2,
        stream: None,
        udp: Some(OnUdp::Endpoint(UdpEndpointService::new(AltEndpoint {
            starts: starts.clone(),
        }))),
    })
}

async fn udp_roundtrip(addr: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client.send_to(payload, addr).await.unwrap();
    let mut buf = [0u8; 64];
    let (n, _) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.recv_from(&mut buf),
    )
    .await
    .expect("UDP echo timed out")
    .unwrap();
    buf[..n].to_vec()
}

#[tokio::test]
async fn an_endpoint_keeps_its_socket_on_compatible_reload_rebinds_on_change_and_releases_on_stop()
{
    let addr = loopback(port_to_bind_later());
    let starts = Arc::new(AtomicUsize::new(0));
    let alt_starts = Arc::new(AtomicUsize::new(0));
    let (listeners, fake) = (Listeners::new(), Fake::echo());

    assert!(
        apply(
            &listeners,
            vec![named("ep", addr, endpoint_service(b"v1", 1, &starts))],
            &fake,
        )
        .await
        .is_empty()
    );
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    assert_eq!(udp_roundtrip(addr, b"hi").await, b"v1:ep:hi");

    // Compatible reload updates service state in place without rebinding the UDP socket.
    assert!(
        apply(
            &listeners,
            vec![named("ep", addr, endpoint_service(b"v2", 1, &starts))],
            &fake,
        )
        .await
        .is_empty()
    );
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    assert_eq!(udp_roundtrip(addr, b"ok").await, b"v2:ep:ok");

    // Incompatible socket key stops the old endpoint and binds the same port anew.
    assert!(
        apply(
            &listeners,
            vec![named("ep", addr, endpoint_service(b"v3", 2, &starts))],
            &fake,
        )
        .await
        .is_empty()
    );
    assert_eq!(starts.load(Ordering::Relaxed), 2);
    assert_eq!(udp_roundtrip(addr, b"rebound").await, b"v3:ep:rebound");

    // Different endpoint type returns Rebind from the type-erased handle and rebinds cleanly.
    assert!(
        apply(
            &listeners,
            vec![named("ep", addr, alt_endpoint_service(&alt_starts))],
            &fake,
        )
        .await
        .is_empty()
    );
    assert_eq!(alt_starts.load(Ordering::Relaxed), 1);
    assert_eq!(udp_roundtrip(addr, b"swap").await, b"alt:swap");

    stop_listeners(&listeners).await;
    assert!(
        StdUdpSocket::bind(addr).is_ok(),
        "the UDP port is still held"
    );
}
