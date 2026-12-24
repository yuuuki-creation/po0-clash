#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    reason = "the test runs a loopback server"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use concord_common::{Address, DialCx, Initiator, Outbound, Tasks};
use concord_config::proxy::ProxyKind;
use concord_config::{Capabilities, ProxyParse, parse_proxy};
use concord_tls::TrustStore;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::AnyTls;
use crate::ctx::BuildCtx;
use crate::testing::{HeldLookup, test_env};

/// A TLS server that takes every connection and reads what comes without answering.
async fn silent_server() -> (u16, Arc<AtomicUsize>) {
    let (config, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = accepted.clone();
    tokio::spawn(async move {
        while let Ok((io, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls) = acceptor.accept(io).await {
                    let mut sink = Vec::new();
                    let _ = tls.read_to_end(&mut sink).await;
                }
            });
        }
    });
    (port, accepted)
}

fn node(port: u16) -> Arc<AnyTls> {
    node_with_tasks(port, crate::testing::test_tasks())
}

fn node_with_tasks(port: u16, tasks: Tasks) -> Arc<AnyTls> {
    let proxy = json!({
        "name": "a", "type": "anytls", "server": "localhost", "port": port, "password": "pw",
        "sni": "localhost", "skip-cert-verify": true,
    });
    let ProxyParse::Ok(def) =
        parse_proxy(proxy.as_object().unwrap(), &Capabilities::full()).unwrap()
    else {
        panic!("the proxy was quarantined");
    };
    let ProxyKind::AnyTls(opts) = &def.kind else {
        unreachable!()
    };
    let mut ctx = BuildCtx::new(
        TrustStore::new(b"", Vec::new()),
        crate::testing::test_tasks(),
    );
    ctx.tasks = tasks;
    super::build_node(&def, opts, &ctx).unwrap()
}

#[tokio::test]
async fn a_session_made_across_a_reset_is_not_kept() {
    let (port, accepted) = silent_server().await;
    let outbound = node(port);
    let target = Address::new("example.test", 80);
    let held = HeldLookup::new();
    let straddling = {
        let (outbound, env, target) = (outbound.clone(), held.env(), target.clone());
        tokio::spawn(async move {
            let cx = DialCx::new(&env, Initiator::Direct, None);
            outbound.connect(&cx, &target).await.map(drop)
        })
    };
    held.entered().await;
    outbound.reset_sessions();
    held.release();
    let outcome = crate::testing::settled(straddling).await;
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    drop(outbound.connect(&cx, &target).await.unwrap());
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        2,
        "the next stream went over the session made before the reset"
    );
    assert!(outcome.is_err());
}

#[tokio::test]
async fn an_idle_session_that_ended_before_its_stream_opened_is_replaced() {
    let (port, accepted) = silent_server().await;
    let outbound = node(port);
    let target = Address::new("example.test", 80);
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let first = outbound.connect(&cx, &target).await.unwrap();
    let session = outbound.pool.single_session().unwrap();
    drop(first);
    // Cancelled without `close`: the pool still lists it, as it does between a session ending
    // and leaving the pool.
    session.die.cancel();
    let second = outbound.connect(&cx, &target).await;
    second.expect("the dial failed on the session it took from the pool");
    assert!(concord_test_support::eventually(|| accepted.load(Ordering::SeqCst) == 2).await);
}

#[tokio::test]
async fn cancelled_dial_and_session_close_release_pool_connection_and_tasks() {
    let (config, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepted_tx, mut accepted_rx) = mpsc::unbounded_channel();
    let (end_tx, mut end_rx) = mpsc::unbounded_channel();

    tokio::spawn(async move {
        let Ok((io, _)) = listener.accept().await else {
            return;
        };
        let _ = accepted_tx.send(());
        if let Ok(mut tls) = acceptor.accept(io).await {
            let mut sink = Vec::new();
            let _ = tls.read_to_end(&mut sink).await;
        }
        let _ = end_tx.send(());
    });

    let tracker = TaskTracker::new();
    let token = CancellationToken::new();
    let outbound = node_with_tasks(port, Tasks::current(tracker.clone(), token));
    let target = Address::new("example.test", 80);

    // Cancelling a dial in flight leaves zero sessions in the pool.
    let held = HeldLookup::new();
    let dial = {
        let outbound = outbound.clone();
        let env = held.env();
        let target = target.clone();
        tokio::spawn(async move {
            let cx = DialCx::new(&env, Initiator::Direct, None);
            let _ = outbound.connect(&cx, &target).await;
        })
    };
    held.entered().await;
    dial.abort();
    let _ = dial.await;
    assert_eq!(outbound.pool.session_count(), 0);

    // Closing a registered TLS session clears StreamTable and pool, drops TLS, and exits tasks.
    let env = test_env();
    let stream = {
        let cx = DialCx::new(&env, Initiator::Direct, None);
        outbound.connect(&cx, &target).await.unwrap()
    };
    tokio::time::timeout(Duration::from_secs(2), accepted_rx.recv())
        .await
        .expect("server did not accept TLS connection")
        .unwrap();
    assert_eq!(outbound.pool.session_count(), 1);
    let session = outbound
        .pool
        .single_session()
        .expect("expected single registered session");
    session.close();
    drop(stream);

    assert!(session.is_closed());
    assert_eq!(session.table_len(), 0);
    assert_eq!(outbound.pool.session_count(), 0);
    tokio::time::timeout(Duration::from_secs(2), end_rx.recv())
        .await
        .expect("server did not observe TLS disconnect after session close")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while tracker.len() > 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("read_loop/write_loop tasks leaked after session close");
    drop(outbound);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !tracker.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("cleaner task did not exit after outbound drop");
}

#[tokio::test]
async fn sid_exhaustion_retires_session_and_dials_fresh_connection() {
    use super::frame::{
        CMD_ALERT, CMD_PSH, CMD_SERVER_SETTINGS, CMD_SETTINGS, CMD_SYN, CMD_SYNACK,
        CMD_UPDATE_PADDING, CMD_WASTE, HEADER, frame,
    };
    use tokio::io::AsyncWriteExt;

    let (config, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (syn_tx, mut syn_rx) = mpsc::unbounded_channel::<(usize, u32)>();
    let (conn_closed_tx, mut conn_closed_rx) = mpsc::unbounded_channel::<(usize, Vec<u32>)>();

    let server = tokio::spawn(async move {
        let mut conn_id = 0usize;
        while let Ok((io, _)) = listener.accept().await {
            conn_id += 1;
            let id = conn_id;
            let acceptor = acceptor.clone();
            let syn_tx = syn_tx.clone();
            let conn_closed_tx = conn_closed_tx.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(io).await else {
                    return;
                };
                // AnyTLS auth header: 32B sha256(password) + 2B padding_len + padding bytes.
                let mut auth_head = [0u8; 34];
                if tls.read_exact(&mut auth_head).await.is_err() {
                    return;
                }
                let pad_len = usize::from(u16::from_be_bytes([auth_head[32], auth_head[33]]));
                let mut pad = vec![0u8; pad_len];
                if tls.read_exact(&mut pad).await.is_err() {
                    return;
                }
                let mut seen_syns = Vec::new();
                let mut hdr = [0u8; HEADER];
                while tls.read_exact(&mut hdr).await.is_ok() {
                    let cmd = hdr[0];
                    let sid = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
                    let len = usize::from(u16::from_be_bytes([hdr[5], hdr[6]]));
                    let body_len = match cmd {
                        CMD_PSH | CMD_SYNACK | CMD_WASTE | CMD_SETTINGS | CMD_ALERT
                        | CMD_UPDATE_PADDING | CMD_SERVER_SETTINGS => len,
                        _ => 0,
                    };
                    if body_len > 0 {
                        let mut body = vec![0u8; body_len];
                        if tls.read_exact(&mut body).await.is_err() {
                            break;
                        }
                    }
                    if cmd == CMD_SYN {
                        seen_syns.push(sid);
                        let _ = syn_tx.send((id, sid));
                        let _ = tls.write_all(&frame(CMD_SYNACK, sid, &[])).await;
                        let _ = tls.flush().await;
                    }
                }
                let _ = conn_closed_tx.send((id, seen_syns));
            });
        }
    });

    let tracker = TaskTracker::new();
    let token = CancellationToken::new();
    let outbound = node_with_tasks(port, Tasks::current(tracker.clone(), token));
    let env = test_env();
    let target = Address::new("example.test", 80);
    let cx = DialCx::new(&env, Initiator::Direct, None);

    // 1. Open stream 1 on connection 1 and return session 1 to idle.
    let mut s1 = outbound.connect(&cx, &target).await.unwrap();
    s1.write_all(b"x").await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), syn_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        (1, 1)
    );
    drop(s1);
    let session1 = outbound.pool.single_session().expect("session 1");
    tokio::time::timeout(Duration::from_secs(2), async {
        while outbound.pool.idle_count() != 1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();

    // 2. Move allocator near u32::MAX: issue u32::MAX - 1, then u32::MAX (last legal sid).
    session1.set_next_sid(u32::MAX - 1);
    let mut s_prev = outbound.connect(&cx, &target).await.unwrap();
    s_prev.write_all(b"x").await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), syn_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        (1, u32::MAX - 1)
    );
    drop(s_prev);
    tokio::time::timeout(Duration::from_secs(2), async {
        while outbound.pool.idle_count() != 1 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();

    let mut s_last = outbound.connect(&cx, &target).await.unwrap();
    s_last.write_all(b"x").await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), syn_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        (1, u32::MAX)
    );
    // Closing the last legal stream retires exhausted session1 instead of returning it to idle.
    drop(s_last);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !session1.is_closed() || outbound.pool.session_count() != 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("exhausted session 1 was not retired after its final stream closed");
    let (closed_id, conn1_syns) =
        tokio::time::timeout(Duration::from_secs(2), conn_closed_rx.recv())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(closed_id, 1);
    assert_eq!(
        conn1_syns,
        vec![1, u32::MAX - 1, u32::MAX],
        "connection 1 must emit no wraparound SYN after u32::MAX"
    );

    // 3. Next pooled dial follows normal pool selection and opens connection 2 with sid = 1.
    let mut s_new = outbound.connect(&cx, &target).await.unwrap();
    s_new.write_all(b"x").await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), syn_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        (2, 1)
    );
    drop(s_new);
    drop(outbound);
    server.abort();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !tracker.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("session tasks did not exit");
}
