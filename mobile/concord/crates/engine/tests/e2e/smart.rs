use super::*;

#[derive(Clone)]
enum Hold {
    Delay(Duration),
    Until(tokio::sync::watch::Receiver<bool>),
}

/// A SOCKS5 server that holds its answer to the n-th CONNECT for `target` according to `holds[n]`
/// (the last one for every later connection), then relays like `upstream_socks`. Other targets,
/// such as the group's tests, are not held.
async fn held_socks(target: SocketAddr, holds: Vec<Hold>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let wanted = target.to_string();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let log = log.clone();
            let holds = holds.clone();
            let wanted = wanted.clone();
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                client.read_exact(&mut greeting).await.ok()?;
                let mut methods = vec![0u8; usize::from(greeting[1])];
                client.read_exact(&mut methods).await.ok()?;
                client.write_all(&[5, 0]).await.ok()?;
                let target = read_socks_target(&mut client).await?;
                let earlier = {
                    let mut log = lock(&log);
                    let earlier = log.iter().filter(|seen| **seen == wanted).count();
                    log.push(target.clone());
                    earlier
                };
                if target == wanted {
                    match holds.get(earlier).or(holds.last()).cloned() {
                        Some(Hold::Delay(delay)) => tokio::time::sleep(delay).await,
                        Some(Hold::Until(mut open)) => {
                            let _ = open.wait_for(|&released| released).await;
                        }
                        None => {}
                    }
                }
                let mut remote = TcpStream::connect(&target).await.ok()?;
                client
                    .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                    .await
                    .ok()?;
                tokio::io::copy_bidirectional(&mut client, &mut remote)
                    .await
                    .ok()
            });
        }
    });
    (port, seen)
}

async fn slow_socks(target: SocketAddr, delays: Vec<Duration>) -> (u16, Arc<Mutex<Vec<String>>>) {
    held_socks(target, delays.into_iter().map(Hold::Delay).collect()).await
}

/// A port nothing listens on: a dial to it is refused at once.
fn closed_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Every test of the group fails, so no member has a delay and the group's first member is the default.
fn smart_group(members: &str) -> String {
    format!(
        "proxy-groups:\n  - {{name: s, type: smart, proxies: [{members}], url: 'http://127.0.0.1:{}/', interval: 0}}\nrules:\n  - MATCH,s\n",
        closed_port()
    )
}

fn socks(name: &str, port: u16) -> String {
    format!("  - {{name: {name}, type: socks5, server: 127.0.0.1, port: {port}}}\n")
}

fn chain_of(rig: &Rig) -> Vec<String> {
    rig.engine.connections()[0]
        .chains
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// How many flows to `target` a SOCKS stub carried; the group's tests through it are left out.
fn carried(seen: &Mutex<Vec<String>>, target: SocketAddr) -> usize {
    let target = target.to_string();
    lock(seen).iter().filter(|seen| **seen == target).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_smart_group_redials_its_next_member_when_the_first_refuses() {
    let echo = tcp_echo().await;
    let (up, seen) = upstream_socks().await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n{}{}{}",
        socks("dead", closed_port()),
        socks("up", up),
        smart_group("dead, up")
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut stream).await;
    assert_eq!(carried(&seen, echo), 1);
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    assert_eq!(chain_of(&rig), vec!["up", "s"]);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_member_left_gets_the_whole_dial_time() {
    let echo = tcp_echo().await;
    let (slow, seen) = slow_socks(echo, vec![Duration::ZERO, Duration::from_millis(1500)]).await;
    let rig = Rig::new();
    let config = format!("proxies:\n{}{}", socks("slow", slow), smart_group("slow"));
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let mut first = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut first).await;
    drop(first);
    let mut second = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut second).await;
    assert_eq!(
        carried(&seen, echo),
        2,
        "the slow answer must not be cut short"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_slower_than_its_budget_gives_way_to_the_next() {
    let echo = tcp_echo().await;
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    let (slow, slow_seen) = held_socks(
        echo,
        vec![Hold::Delay(Duration::ZERO), Hold::Until(release_rx)],
    )
    .await;
    let (up, up_seen) = upstream_socks().await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n{}{}{}",
        socks("slow", slow),
        socks("up", up),
        smart_group("slow, up")
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let mut first = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut first).await;
    drop(first);
    assert_eq!(carried(&slow_seen, echo), 1);
    let mut second = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut second).await;
    assert_eq!(
        carried(&up_seen, echo),
        1,
        "the redial must reach the next member while the slow member is still held"
    );
    release_tx.send_replace(true);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_smart_group_does_not_redial_another_member() {
    let echo = tcp_echo().await;
    let (up, seen) = upstream_socks().await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n{}{}{}",
        socks("up", up),
        socks("dead", closed_port()),
        smart_group("up, dead")
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    rig.engine.select("s", "dead").await.unwrap();
    assert_eq!(rig.selected("s").as_deref(), Some("dead"));
    assert!(refused(rig.mixed, echo).await);
    assert_eq!(carried(&seen, echo), 0, "the flow left the pinned member");
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_change_tests_every_member_of_a_smart_group() {
    let (server, hits) = http_server(HashMap::from([("/ok", "ok".to_string())])).await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n  - {{name: a, type: direct}}\n  - {{name: b, type: direct}}\nproxy-groups:\n  - {{name: s, type: smart, proxies: [a, b], url: 'http://{server}/ok', interval: 300, lazy: false}}\nrules:\n  - MATCH,s\n"
    );
    rig.apply(&config).await.unwrap();
    assert!(eventually(|| hits.load(Ordering::SeqCst) >= 2).await);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let before = hits.load(Ordering::SeqCst);
    rig.engine.network_changed();
    assert!(
        eventually(|| hits.load(Ordering::SeqCst) >= before + 2).await,
        "hits stayed at {}",
        hits.load(Ordering::SeqCst)
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_member_is_not_cut_short_for_an_ejected_one() {
    let echo = tcp_echo().await;
    let (slow, seen) = slow_socks(echo, vec![Duration::ZERO, Duration::from_millis(1500)]).await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n{}{}proxy-groups:\n  - {{name: s, type: smart, proxies: [dead, slow], url: 'http://127.0.0.1:{}/', interval: 0, max-failed-times: 1}}\nrules:\n  - MATCH,s\n",
        socks("dead", closed_port()),
        socks("slow", slow),
        closed_port()
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let mut first = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut first).await;
    drop(first);
    assert_eq!(carried(&seen, echo), 1);
    let mut second = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut second).await;
    assert_eq!(
        carried(&seen, echo),
        2,
        "each flow connected once through the slow member"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_smart_group_redials_up_to_five_members() {
    let echo = tcp_echo().await;
    let (up, seen) = upstream_socks().await;
    let dead = closed_port();
    let proxies = format!(
        "proxies:\n{}{}{}{}{}{}{}",
        socks("d1", dead),
        socks("d2", dead),
        socks("d3", dead),
        socks("d4", dead),
        socks("d5", dead),
        socks("up", up),
        smart_group("d1, d2, d3, d4, up")
    );
    let rig = Rig::new();
    rig.apply(&proxies).await.unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut stream).await;
    assert_eq!(carried(&seen, echo), 1);
    rig.engine.shutdown().await;

    let proxies = format!(
        "proxies:\n{}{}{}{}{}{}{}",
        socks("d1", dead),
        socks("d2", dead),
        socks("d3", dead),
        socks("d4", dead),
        socks("d5", dead),
        socks("up", up),
        smart_group("d1, d2, d3, d4, d5, up")
    );
    let rig = Rig::new();
    rig.apply(&proxies).await.unwrap();
    rig.engine.start_listeners().await;
    assert!(refused(rig.mixed, echo).await);
    assert_eq!(carried(&seen, echo), 1, "the sixth member is not tried");
    rig.engine.shutdown().await;
}

/// A SOCKS5 node on a fixed port that can be closed, refusing every connect, and opened again. A named target
/// goes to `echo` at once; an address, which is what the group's tests reach, is answered after `test_delay`.
struct Switched {
    port: u16,
    echo: SocketAddr,
    test_delay: Duration,
    serving: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Switched {
    async fn new(echo: SocketAddr, test_delay: Duration) -> Arc<Switched> {
        let node = Arc::new(Switched {
            port: closed_port(),
            echo,
            test_delay,
            serving: Mutex::new(None),
        });
        node.open().await;
        node
    }

    async fn open(&self) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, self.port))
            .await
            .unwrap();
        let (echo, test_delay) = (self.echo, self.test_delay);
        let task = tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut greeting = [0u8; 2];
                    client.read_exact(&mut greeting).await.ok()?;
                    let mut methods = vec![0u8; usize::from(greeting[1])];
                    client.read_exact(&mut methods).await.ok()?;
                    client.write_all(&[5, 0]).await.ok()?;
                    let target = read_socks_target(&mut client).await?;
                    let to = match target.parse::<SocketAddr>() {
                        Ok(addr) => {
                            tokio::time::sleep(test_delay).await;
                            addr
                        }
                        Err(_) => echo,
                    };
                    let mut remote = TcpStream::connect(to).await.ok()?;
                    client
                        .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                        .await
                        .ok()?;
                    tokio::io::copy_bidirectional(&mut client, &mut remote)
                        .await
                        .ok()
                });
            }
        });
        *lock(&self.serving) = Some(task);
    }

    async fn close(&self) {
        let task = lock(&self.serving).take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }
}

async fn socks_connect_name(port: u16, host: &str) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await?;
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&7u16.to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other(format!("socks reply {}", reply[1])));
    }
    Ok(stream)
}

/// The member a flow to `host` left through, with the group's `now` read while the flow is open.
async fn exit_and_now(rig: &Rig, host: &str) -> (String, String) {
    let mut stream = socks_connect_name(rig.mixed, host).await.unwrap();
    round_trip(&mut stream).await;
    let record = rig
        .engine
        .connections()
        .into_iter()
        .find(|record| format!("{:?}", record.meta.host).contains(host))
        .expect("the flow is in the table");
    let exit = record.chains[0].to_string();
    (exit, rig.selected("g").unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn now_is_the_member_a_new_site_dials_first_while_a_redial_takes_another() {
    let echo = tcp_echo().await;
    let (server, _) = http_server(HashMap::from([("/ok", "ok".to_string())])).await;
    let first = Switched::new(echo, Duration::ZERO).await;
    // The test round a refusal starts waits on this member, so it books nothing before the five refusals.
    let second = Switched::new(echo, Duration::from_secs(2)).await;
    let rig = Rig::new();
    let url = format!("http://{server}/ok");
    let config = format!(
        "proxies:\n{}{}proxy-groups:\n  - {{name: g, type: smart, proxies: [c1, c2], url: '{url}', interval: 0}}\nrules:\n  - MATCH,g\n",
        socks("c1", first.port),
        socks("c2", second.port),
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    for name in ["c1", "c2"] {
        assert!(rig.engine.test_delay(name, &url, 5000).await.value > 0);
    }
    assert_eq!(
        exit_and_now(&rig, "warm.com").await,
        ("c1".into(), "c1".into())
    );
    first.close().await;
    for site in ["s0.com", "s1.com", "s2.com", "s3.com"] {
        assert_eq!(
            exit_and_now(&rig, site).await,
            ("c2".into(), "c1".into()),
            "{site}: the first choice refused and the redial took the other member"
        );
    }
    assert_eq!(
        exit_and_now(&rig, "s4.com").await,
        ("c2".into(), "c2".into()),
        "the fifth refusal in a row ejects the first member"
    );
    first.open().await;
    assert_eq!(
        exit_and_now(&rig, "s5.com").await,
        ("c2".into(), "c2".into())
    );
    let back = async {
        while rig.selected("g").as_deref() != Some("c1") {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), back)
        .await
        .expect("the ejection ends");
    assert_eq!(
        exit_and_now(&rig, "s6.com").await,
        ("c1".into(), "c1".into())
    );
    rig.engine.shutdown().await;
}
