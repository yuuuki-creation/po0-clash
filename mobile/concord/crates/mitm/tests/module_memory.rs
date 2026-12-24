//! A module's URL patterns cost memory only once traffic reaches them, and replacing the
//! module keeps one set alive, not one per apply.
#![allow(
    unsafe_code,
    reason = "a counting global allocator wraps the system one"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};

use async_trait::async_trait;
use concord_common::intercept::{
    ConnTag, DialFailure, InterceptFlow, Route, RuleLabel, UpstreamDialer, UpstreamRequest,
};
use concord_mitm::{Mitm, MitmEnv, RawConfig, UtcClock};
use concord_platform::HomeDir;
use concord_tls::TrustStore;
use serde_json::json;

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size().cast_signed(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size().cast_signed(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        LIVE.fetch_add(
            size.cast_signed() - layout.size().cast_signed(),
            Ordering::Relaxed,
        );
        // SAFETY: as above.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct NoDial;

#[async_trait]
impl UpstreamDialer for NoDial {
    async fn route(&self, _: &UpstreamRequest) -> Result<Route, DialFailure> {
        Err(io::Error::other("these tests send no traffic").into())
    }

    fn record_closed(
        &self,
        _: &InterceptFlow,
        _: &[Arc<str>],
        _: Option<&RuleLabel>,
    ) -> Option<Arc<ConnTag>> {
        None
    }
}

const PATTERNS: usize = 1000;

fn module(host: &str) -> RawConfig {
    let rewrites: Vec<String> = (0..PATTERNS)
        .map(|n| {
            format!(r"^https?:\/\/ads{n}\.example\.com\/(\w+\/)?banner\d+\.(jpg|png) _ reject")
        })
        .collect();
    serde_json::from_value(json!({
        "enable": true,
        "hostname": [host],
        "url-rewrite": rewrites,
    }))
    .unwrap()
}

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

#[tokio::test]
async fn adding_a_module_and_replacing_it_many_times_keeps_its_memory_bounded() {
    let home = tempfile::tempdir().unwrap();
    let mitm = Mitm::new(MitmEnv {
        home: Arc::new(HomeDir::new(home.path())),
        trust: TrustStore::new(&[], Vec::new()),
        dialer: Arc::new(NoDial),
        clock: Arc::new(UtcClock),
        runtime: None,
        events: Arc::new(concord_common::NullSink),
        tasks: concord_common::Tasks::current(Default::default(), Default::default()),
    });
    mitm.generate_certificate().unwrap();
    mitm.set_running(true);
    let before = live();

    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let apply = |raw: RawConfig| {
        let mitm = &mitm;
        let tasks = tasks.clone();
        async move {
            let def = concord_config::mitm::MitmDef::read(&raw);
            let limits = concord_mitm::resolve_limits(def.limits).unwrap();
            let prepared = mitm
                .prepare(
                    concord_mitm::PrepareTarget::from_def(
                        def,
                        limits,
                        mitm.current_trust(),
                        std::collections::HashMap::new(),
                        Default::default(),
                    ),
                    &tasks,
                )
                .await
                .unwrap();
            mitm.commit(prepared, tasks).all_errors
        }
    };
    assert!(apply(module("first.example.com")).await.is_empty());
    let added = live() - before;
    assert!(added < 4 << 20, "adding the module kept {added} bytes");

    for round in 0..8 {
        assert!(
            mitm.validate(&module("checked.example.com"))
                .issues
                .is_empty()
        );
        assert!(
            apply(module(&format!("round{round}.example.com")))
                .await
                .is_empty()
        );
    }
    let replaced = live() - before;
    assert!(
        replaced - added < 64 << 10,
        "replacing it grew {added} bytes to {replaced}"
    );
}
