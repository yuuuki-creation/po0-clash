use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use concord_common::sync::lock;
use sha2::{Digest as _, Sha256};

use super::*;

const URL: &str = "http://sub.test/list";

const HTTP_PROVIDER: &str = "proxy-providers:
  p:
    type: http
    url: http://sub.test/list
    path: sub.yaml
    interval: 3600
proxy-groups:
  - {name: g, type: select, use: [p]}
";

fn list(names: &[&str]) -> String {
    let mut text = String::from("proxies:\n");
    for name in names {
        text.push_str(&format!("  - {{name: {name}, type: direct}}\n"));
    }
    text
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn record(rig: &Rig) -> PathBuf {
    rig._dir
        .path()
        .join("etag-cache")
        .join(hex(&Sha256::digest(URL)))
}

fn conditions(rig: &Rig) -> Vec<Option<String>> {
    lock(&rig.fetcher.conditions).clone()
}

const AN_HOUR_AGO: Duration = Duration::from_secs(3600);

fn age(path: &str) -> SystemTime {
    let then = SystemTime::now() - AN_HOUR_AGO;
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(then)
        .unwrap();
    then
}

fn modified(path: &str) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

#[cfg(unix)]
fn inode(path: &str) -> u64 {
    std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(path).unwrap())
}

#[tokio::test]
async fn a_304_to_the_kept_etag_sets_the_file_s_time_and_keeps_its_body() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    let path = provider.path();
    #[cfg(unix)]
    let written = inode(&path);
    let then = age(&path);
    let version = provider.version();

    rig.fetcher.queue(304, &[], "");
    provider.update().await.unwrap();
    assert_eq!(conditions(&rig), [None, Some("\"v1\"".to_string())]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), list(&["n1"]));
    assert!(modified(&path) > then);
    assert_eq!(provider.version(), version);
    #[cfg(unix)]
    assert_eq!(inode(&path), written);
}

#[tokio::test]
async fn the_etag_is_kept_privately_with_the_digest_of_its_body() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .queue(200, &[("ETag", "W/\"v1\"")], &list(&["n1"]));
    rig.out.provider("p").unwrap().update().await.unwrap();
    let kept: Value = serde_json::from_slice(&std::fs::read(record(&rig)).unwrap()).unwrap();
    assert_eq!(kept["etag"], "W/\"v1\"");
    assert_eq!(kept["sha256"], hex(&Sha256::digest(list(&["n1"]))));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(record(&rig))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    rig.fetcher.queue(200, &[], &list(&["n2"]));
    rig.out.provider("p").unwrap().update().await.unwrap();
    assert!(
        !record(&rig).exists(),
        "a body sent without an ETag keeps none"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_body_the_file_already_holds_is_not_written_again() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher.serve_with(URL, 200, &[], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    let path = provider.path();
    let written = inode(&path);
    let then = age(&path);

    provider.update().await.unwrap();
    assert_eq!(inode(&path), written);
    assert!(modified(&path) > then);
    assert_eq!(conditions(&rig), [None, None]);
}

#[tokio::test]
async fn the_etag_is_asked_for_only_while_the_file_holds_its_body() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .serve_with(URL, 200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    let path = provider.path();

    std::fs::write(&path, list(&["stale"])).unwrap();
    provider.update().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), list(&["n1"]));

    std::fs::remove_file(&path).unwrap();
    provider.update().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), list(&["n1"]));
    assert_eq!(conditions(&rig), [None, None, None]);
}

#[tokio::test]
async fn a_file_replaced_while_a_304_arrives_is_downloaded_whole() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    let path = provider.path();
    let then = age(&path);

    let held = rig.fetcher.queue_held(304);
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let pulling = provider.clone();
    let update = tokio::spawn(async move { pulling.update().await });
    held.entered.notified().await;
    std::fs::write(&path, list(&["n9"])).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(then)
        .unwrap();
    held.release.notify_one();
    update.await.unwrap().unwrap();
    assert_eq!(conditions(&rig), [None, Some("\"v1\"".to_string()), None]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), list(&["n1"]));
}

#[tokio::test]
async fn without_etag_support_nothing_is_asked_or_kept() {
    let rig = Rig::new(&format!("etag-support: false\n{HTTP_PROVIDER}"));
    rig.fetcher
        .serve_with(URL, 200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    provider.update().await.unwrap();
    assert!(!record(&rig).exists());
    assert_eq!(conditions(&rig), [None, None]);
}

#[tokio::test]
async fn a_provider_path_among_the_kept_etags_is_refused() {
    let file = HTTP_PROVIDER.replace(
        "type: http\n    url: http://sub.test/list\n",
        "type: file\n",
    );
    for path in [
        "etag-cache",
        "etag-cache/sub.yaml",
        "ETag-Cache/sub.yaml",
        "x/../etag-cache/a",
    ] {
        for yaml in [&file, HTTP_PROVIDER] {
            let yaml = yaml.replace("sub.yaml", path);
            let built = Rig::try_with(&profile(&yaml), Arc::new(SelectionStore::new()), None);
            let message = built.err().unwrap().to_string();
            assert!(
                message.contains(&format!(
                    "provider p error: the path is where the core keeps ETags: {path}"
                )),
                "{message}"
            );
        }
    }
}

#[tokio::test]
async fn a_provider_may_keep_its_body_at_a_name_beside_the_kept_etags() {
    let rig = Rig::new(&HTTP_PROVIDER.replace("sub.yaml", "cache"));
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    assert_eq!(
        std::fs::read_to_string(provider.path()).unwrap(),
        list(&["n1"])
    );
    assert!(record(&rig).exists());
}

#[tokio::test]
async fn the_gate_is_free_while_a_download_waits_on_the_network() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();

    let held = rig.fetcher.serve_held(URL, &list(&["n1"]));
    let pulling = provider.clone();
    let update = tokio::spawn(async move { pulling.update().await });
    held.entered.notified().await;
    let definition = tokio::time::timeout(Duration::from_secs(5), provider.definition("n1"))
        .await
        .expect("the gate is held across the request");
    assert!(definition.unwrap().is_some());
    held.release.notify_one();
    update.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_304_for_a_file_that_is_not_what_was_published_downloads_the_body() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    provider.side_load(list(&["n2"])).await.unwrap();
    std::fs::write(provider.path(), list(&["n1"])).unwrap();

    rig.fetcher.queue(304, &[], "");
    rig.fetcher
        .queue(200, &[("ETag", "\"v1\"")], &list(&["n1"]));
    provider.update().await.unwrap();
    assert_eq!(conditions(&rig), [None, Some("\"v1\"".to_string()), None]);
    assert_eq!(provider.nodes().len(), 1);
    assert_eq!(rig.leaf("g"), "n1");
}
