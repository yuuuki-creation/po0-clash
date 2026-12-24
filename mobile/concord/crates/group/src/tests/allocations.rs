#![allow(
    unsafe_code,
    reason = "a counting global allocator wraps the system one"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use super::Rig;
use crate::{Resolved, Touch};

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn note() {
    let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
}

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn counted<T>(run: impl FnOnce() -> T) -> (usize, T) {
    let before = ALLOCS.get();
    let out = run();
    (ALLOCS.get() - before, out)
}

fn names(chain: &[std::sync::Arc<str>]) -> Vec<&str> {
    chain.iter().map(|name| &**name).collect()
}

#[tokio::test]
async fn a_route_allocates_its_two_chains_and_a_preview_nothing() {
    let rig = Rig::new(
        "proxies:
  - {name: a, type: direct}
proxy-providers:
  p:
    type: inline
    payload:
      - {name: n1, type: direct}
proxy-groups:
  - {name: inner, type: select, proxies: [a]}
  - {name: outer, type: select, proxies: [inner]}
  - {name: fed, type: select, use: [p]}
  - {name: muted, type: select, disable-udp: true, proxies: [a]}
",
    );
    let flow = Rig::flow("example.com");
    let cases: [(&str, &[&str], &[&str], bool); 4] = [
        ("a", &["a"], &[""], true),
        ("outer", &["a", "inner", "outer"], &["", "", ""], true),
        ("fed", &["n1", "fed"], &["p", ""], true),
        ("muted", &["a", "muted"], &["", ""], false),
    ];
    for (name, chain, provider_chain, carries_udp) in cases {
        let resolve = || rig.out.resolve(name, &flow, None, Touch::No);
        let preview = || rig.out.preview(name, &flow, None);
        drop((resolve(), preview()));
        let (allocated, resolved) = counted(resolve);
        let Resolved::Route {
            chain: hops,
            provider_chain: providers,
            udp,
            ..
        } = resolved
        else {
            panic!("{name}: no route");
        };
        assert_eq!(names(&hops), chain);
        assert_eq!(names(&providers), provider_chain);
        assert_eq!(udp, carries_udp, "{name}");
        assert_eq!(allocated, 2, "{name}");
        let (allocated, previewed) = counted(preview);
        let Resolved::Route {
            chain: hops,
            provider_chain: providers,
            udp: previewed_udp,
            ..
        } = previewed
        else {
            panic!("{name}: no route");
        };
        assert!(hops.is_empty() && providers.is_empty());
        assert_eq!(previewed_udp, carries_udp, "{name}");
        assert_eq!(allocated, 0, "{name}");
    }
}

#[tokio::test]
async fn a_smart_budget_needs_no_heap_for_a_routable_leaf() {
    use std::sync::Arc;
    use std::time::Duration;

    let rig = Rig::new(
        "proxy-groups:
  - {name: s, type: smart, proxies: [DIRECT, REJECT, PASS]}
",
    );
    let chain = [Arc::from("DIRECT"), Arc::from("s")];
    let flow = Rig::flow("example.com");
    rig.out
        .smart_dial_succeeded(&chain, None, Duration::from_millis(50));
    let budget = || {
        rig.out
            .smart_attempt_budget(&chain, &flow, None, &chain[..1])
    };
    assert_eq!(budget(), Some(Duration::from_secs(1)));
    assert_eq!(counted(budget), (0, Some(Duration::from_secs(1))));
}
