use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use concord_common::sync::lock;
use concord_common::{EventSink, NullSink, Refresh};
use concord_config::provider::{HttpSource, RuleBehavior, RuleFormat, RuleProviderDef, RuleSource};
use concord_download::{FetchError, FetchHead, FetchRequest, Fetcher};
use concord_platform::HomeDir;
use concord_rules::RuleSetStore;
use concord_rules::geo::GeoStore;
use tokio::io::AsyncWriteExt as _;
use tokio_util::task::TaskTracker;

use super::geo::GeoUpdater;
use super::rule_providers::RuleProviders;
use crate::route::RouteCounters;

const BODY: &str = "DOMAIN,a.example\n";

type Reply = (u16, Vec<(String, String)>, &'static str);

/// Answers in turn and notes each request's `If-None-Match`.
#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Reply>>,
    conditions: Mutex<Vec<Option<String>>>,
}

impl Scripted {
    fn queue(&self, status: u16, etag: Option<&str>, body: &'static str) {
        let headers = etag.map(|etag| ("ETag".to_string(), etag.to_string()));
        lock(&self.replies).push_back((status, headers.into_iter().collect(), body));
    }
}

#[async_trait]
impl Fetcher for Scripted {
    async fn get_into(
        &self,
        request: FetchRequest,
        sink: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
    ) -> Result<FetchHead, FetchError> {
        let condition = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("if-none-match"))
            .map(|(_, value)| value.clone());
        lock(&self.conditions).push(condition);
        let (status, headers, body) = lock(&self.replies).pop_front().expect("a reply");
        sink.write_all(body.as_bytes())
            .await
            .map_err(FetchError::from_io)?;
        Ok(FetchHead { status, headers })
    }
}

fn providers(
    home: &std::path::Path,
    path: &str,
    fetcher: Arc<Scripted>,
) -> Result<RuleProviders, crate::error::RuleLoadError> {
    let sink: Arc<dyn EventSink> = Arc::new(NullSink);
    let route = Arc::new(RouteCounters::new(sink.clone()));
    let geo = GeoUpdater::new(
        Arc::new(GeoStore::new(home)),
        sink.clone(),
        route.clone(),
        TaskTracker::new(),
    );
    let defs = vec![RuleProviderDef {
        name: "rp".to_string(),
        behavior: Some(RuleBehavior::Classical),
        format: Some(RuleFormat::Text),
        interval: 3600,
        source: RuleSource::Http(HttpSource {
            url: "http://rules.test/rp.txt".to_string(),
            path: path.to_string(),
            proxy: String::new(),
            header: Default::default(),
            size_limit: 0,
        }),
        fallback: Vec::new(),
        path_in_bundle: String::new(),
        raw: Default::default(),
    }];
    let store = Arc::new(RuleSetStore::default());
    let home = Arc::new(HomeDir::new(home));
    RuleProviders::new(defs, &store, &geo, home, fetcher, sink, route)
}

#[tokio::test]
async fn a_rule_provider_answered_304_keeps_its_file_and_sets_its_time() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(Scripted::default());
    let providers = providers(dir.path(), "rules/rp.txt", fetcher.clone()).unwrap();
    let provider = providers.get("rp").unwrap();
    fetcher.queue(200, Some("\"r1\""), BODY);
    assert!(matches!(
        providers.pull(provider).await,
        Ok(Refresh::Updated)
    ));
    let path = dir.path().join("rules/rp.txt");
    #[cfg(unix)]
    let written = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&path).unwrap());
    let loaded = provider.updated_at().unwrap();
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(then)
        .unwrap();

    fetcher.queue(304, None, "");
    assert!(matches!(
        providers.pull(provider).await,
        Ok(Refresh::Unchanged)
    ));
    assert_eq!(
        *lock(&fetcher.conditions),
        [None, Some("\"r1\"".to_string())]
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), BODY);
    assert!(std::fs::metadata(&path).unwrap().modified().unwrap() > then);
    assert!(provider.updated_at().unwrap() > loaded);
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&path).unwrap()),
        written
    );
}

#[tokio::test]
async fn a_rule_provider_without_etag_support_neither_asks_nor_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(Scripted::default());
    let providers = providers(dir.path(), "rules/rp.txt", fetcher.clone())
        .unwrap()
        .with_etag_support(false);
    let provider = providers.get("rp").unwrap();
    fetcher.queue(200, Some("\"r1\""), BODY);
    fetcher.queue(200, Some("\"r1\""), BODY);
    providers.pull(provider).await.unwrap();
    providers.pull(provider).await.unwrap();
    assert_eq!(*lock(&fetcher.conditions), [None, None]);
    assert!(!dir.path().join("etag-cache").exists());
}

#[test]
fn a_rule_provider_path_among_the_kept_etags_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let refused = providers(dir.path(), "ETAG-CACHE/rp.txt", Arc::default())
        .err()
        .unwrap();
    let message = refused.to_string();
    assert_eq!(
        message,
        "rule provider rp: the path is where the core keeps ETags: ETAG-CACHE/rp.txt"
    );
}
