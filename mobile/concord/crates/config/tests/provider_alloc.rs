#![allow(
    unsafe_code,
    reason = "measure allocations at the production provider selection entry point"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use concord_config::provider::ProxyProviderDef;
use concord_config::{LoadOptions, RawConfig, load_raw};
use serde_json::{Value, json};

struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: allocation and deallocation are delegated to System with unchanged arguments.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + layout.size()));
        // SAFETY: the caller satisfies GlobalAlloc's contract for this layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the block was allocated through System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn definition(provider: Value) -> ProxyProviderDef {
    let Value::Object(mapping) = provider else {
        unreachable!()
    };
    let mut raw = RawConfig::default();
    raw.proxy_providers.insert("p".into(), mapping);
    load_raw(raw, &LoadOptions::default())
        .unwrap()
        .proxy_providers
        .pop()
        .unwrap()
}

#[test]
fn selecting_proxies_copies_a_mapping_only_when_a_later_segment_emits_it_again() {
    const PAYLOAD: usize = 1 << 20;
    let node = |name: &str| json!({"name": name, "type": "direct", "extra": "x".repeat(PAYLOAD)});
    let cases = [
        ("hk`jp", json!({}), "hk", vec!["hk"], 0),
        (
            "^a$`zz",
            json!({"additional-prefix": "b-"}),
            "a",
            vec!["b-a"],
            0,
        ),
        (
            "^a$`^b-a$`zz",
            json!({"additional-prefix": "b-"}),
            "a",
            vec!["b-a", "b-b-a"],
            1,
        ),
        (
            "^a$`^b-a$`^b-b-a$",
            json!({"additional-prefix": "b-"}),
            "a",
            vec!["b-a", "b-b-a", "b-b-b-a"],
            2,
        ),
    ];
    let mut measured = Vec::new();
    let mut wanted = Vec::new();
    for (filter, override_, name, published, copies) in cases {
        let definition = definition(
            json!({"type":"file", "path":"providers.yaml", "filter":filter, "override":override_}),
        );
        let Value::Object(mapping) = node(name) else {
            unreachable!()
        };
        let proxies = vec![mapping];
        ALLOCATED.set(0);
        let selected = definition.select_proxies(proxies).unwrap();
        let bytes = ALLOCATED.get();
        let expected: Vec<Value> = published.into_iter().map(node).collect();
        let selected: Vec<Value> = selected.into_iter().map(Value::Object).collect();
        assert!(selected == expected, "{filter}: selected nodes differ");
        measured.push((filter, bytes / PAYLOAD));
        wanted.push((filter, copies));
    }
    assert_eq!(measured, wanted);
}

#[test]
fn selecting_proxies_does_not_recompile_the_definition_filters() {
    let filtered = |include: &str, exclude: &str| {
        definition(
            json!({"type":"file", "path":"providers.yaml", "filter":include, "exclude-filter":exclude}),
        )
    };
    let simple = filtered("hk", "jp");
    let complex = filtered(
        r"^(?:hk|jp|sg)\d{1,6}$",
        r"^(?:test|local|regional)\d{1,4}$",
    );
    let allocated = |definition: &ProxyProviderDef| {
        ALLOCATED.set(0);
        let error = definition.select_proxies(Vec::new()).unwrap_err();
        let bytes = ALLOCATED.get();
        assert_eq!(
            error.message(),
            "doesn't match any proxy, please check your filter"
        );
        bytes
    };
    assert_eq!(allocated(&simple), allocated(&complex));
}
