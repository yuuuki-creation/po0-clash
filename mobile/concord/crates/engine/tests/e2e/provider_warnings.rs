use concord_engine::WarningView;
use tokio::sync::Semaphore;

use super::*;

const REMOVED_KEYS: &str = "proxies:\n  - {name: n, type: vmess, server: 127.0.0.1, port: 1, \
     uuid: 6a4f3bc1-2c44-4a43-a5a3-3f1a2b0e6a11, cipher: auto, network: ws, ws-path: /p, \
     ws-headers: {Host: h.test}, dialer-prox: typo}\n";

const CURRENT_KEYS: &str = "proxies:\n  - {name: n, type: vmess, server: 127.0.0.1, port: 1, \
     uuid: 6a4f3bc1-2c44-4a43-a5a3-3f1a2b0e6a11, cipher: auto, network: ws, \
     ws-opts: {path: /p}, mekya-opts: {}, mkcp-opts: {}}\n";

/// Serves what `body` holds, each request once `answers` has a permit for it.
struct Subscription {
    addr: SocketAddr,
    body: Arc<Mutex<&'static str>>,
    answers: Arc<Semaphore>,
}

impl Subscription {
    async fn start() -> Subscription {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = Arc::new(Mutex::new(""));
        let answers = Arc::new(Semaphore::new(0));
        let (served, gate) = (body.clone(), answers.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (served, gate) = (served.clone(), gate.clone());
                tokio::spawn(async move {
                    let mut head = [0u8; 1024];
                    let _ = stream.read(&mut head).await;
                    gate.acquire().await.unwrap().forget();
                    let body = *lock(&served);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Subscription {
            addr,
            body,
            answers,
        }
    }

    fn answer(&self, body: &'static str) {
        *lock(&self.body) = body;
        self.answers.add_permits(1);
    }

    fn config(&self, extra: &str) -> String {
        format!(
            "proxy-providers:\n  sub:\n    type: http\n    url: http://{}/p.yaml\n    \
             path: providers/p.yaml\n{extra}\
             proxy-groups:\n  - {{name: G, type: select, use: [sub], proxies: [DIRECT]}}\n\
             rules:\n  - MATCH,G\n",
            self.addr
        )
    }
}

async fn inline_warnings() -> Vec<WarningView> {
    let rig = Rig::new();
    let payload = REMOVED_KEYS
        .replace("proxies:\n", "    payload:\n")
        .replace("  - ", "      - ");
    rig.apply(&format!(
        "proxy-providers:\n  sub:\n    type: inline\n{payload}\
         proxy-groups:\n  - {{name: G, type: select, use: [sub]}}\n\
         rules:\n  - MATCH,G\n"
    ))
    .await
    .unwrap();
    let warnings = rig.engine.warnings();
    rig.engine.shutdown().await;
    let found: Vec<_> = warnings
        .iter()
        .map(|w| (w.path(), w.key().unwrap_or_default()))
        .collect();
    assert_eq!(
        found,
        [
            ("proxy-providers.sub[0]", "ws-path"),
            ("proxy-providers.sub[0]", "ws-headers"),
            ("proxy-providers.sub[0]", "dialer-prox"),
        ]
    );
    warnings
}

async fn loaded(rig: &Rig) {
    assert!(wait_loaded(rig, "sub").await, "the provider did not load");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_downloaded_providers_warnings_are_those_of_the_content_it_holds() {
    let expected = inline_warnings().await;
    let sub = Subscription::start().await;
    let rig = Rig::new();
    rig.apply(&sub.config("")).await.unwrap();
    assert_eq!(rig.engine.warnings(), []);

    sub.answer(REMOVED_KEYS);
    loaded(&rig).await;
    assert_eq!(rig.engine.warnings(), expected);

    sub.answer(CURRENT_KEYS);
    rig.engine.providers().update("sub").await.unwrap();
    assert_eq!(rig.engine.warnings(), []);

    sub.answer(REMOVED_KEYS);
    rig.engine.providers().update("sub").await.unwrap();
    assert_eq!(rig.engine.warnings(), expected);

    rig.apply("rules:\n  - MATCH,DIRECT\n").await.unwrap();
    assert_eq!(rig.engine.warnings(), []);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_providers_warnings_are_those_of_the_file_it_read() {
    let expected = inline_warnings().await;
    let rig = Rig::new();
    let file = rig.home.path().join("nodes.yaml");
    std::fs::write(&file, REMOVED_KEYS).unwrap();
    rig.apply(
        "proxy-providers:\n  sub: {type: file, path: nodes.yaml}\n\
         proxy-groups:\n  - {name: G, type: select, use: [sub]}\n\
         rules:\n  - MATCH,G\n",
    )
    .await
    .unwrap();
    loaded(&rig).await;
    assert_eq!(rig.engine.warnings(), expected);

    std::fs::write(&file, CURRENT_KEYS).unwrap();
    rig.engine.providers().update("sub").await.unwrap();
    assert_eq!(rig.engine.warnings(), []);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallbacks_warnings_give_way_to_the_downloaded_contents() {
    let expected = inline_warnings().await;
    let sub = Subscription::start().await;
    let rig = Rig::new();
    let fallback = REMOVED_KEYS
        .replace("proxies:\n", "    payload:\n")
        .replace("  - ", "      - ");
    rig.apply(&sub.config(&fallback)).await.unwrap();
    assert_eq!(rig.engine.warnings(), expected);

    sub.answer(CURRENT_KEYS);
    loaded(&rig).await;
    assert_eq!(rig.engine.warnings(), []);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_takes_the_warnings_with_the_config() {
    let rig = Rig::new();
    rig.apply("inbound-tfo: true\nrules:\n  - MATCH,DIRECT\n")
        .await
        .unwrap();
    assert!(!rig.engine.warnings().is_empty());
    rig.engine.shutdown().await;
    assert_eq!(rig.engine.warnings(), []);
}
