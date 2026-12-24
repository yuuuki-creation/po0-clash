#![allow(
    unsafe_code,
    reason = "a counting allocator measures the exact heap cost of a full stored fake-ip pool"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use concord_config::net::IpCidr;
use concord_dns::FakeIpPool;

const FULL_STORED_ENTRIES: usize = 1 << 16;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: as above.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if size >= layout.size() {
            LIVE.fetch_add(size - layout.size(), Ordering::Relaxed);
        } else {
            LIVE.fetch_sub(layout.size() - size, Ordering::Relaxed);
        }
        // SAFETY: as above.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn measure_pool(label: &str, cidr: &str) -> (usize, usize, usize) {
    let before = LIVE.load(Ordering::SeqCst);
    let pool = FakeIpPool::with_size(IpCidr::parse(cidr).unwrap(), FULL_STORED_ENTRIES).unwrap();
    let mut inserted = 0usize;
    for i in 0..FULL_STORED_ENTRIES {
        let host = format!("host-{i:05}.example.test");
        let _ = pool.lookup(&host);
        inserted += 1;
    }
    let steady = LIVE.load(Ordering::SeqCst).saturating_sub(before);
    let (_, snapshot) = pool.pending().unwrap();
    let writing = LIVE.load(Ordering::SeqCst).saturating_sub(before);
    println!(
        "{label}: {inserted} lookups, steady={steady} B ({:.2} MiB, {:.1} B/entry), \
         with_the_snapshot_to_write={writing} B ({:.2} MiB), snapshot={} B",
        steady as f64 / (1024.0 * 1024.0),
        steady as f64 / inserted as f64,
        writing as f64 / (1024.0 * 1024.0),
        snapshot.len(),
    );
    drop(pool);
    (inserted, steady, writing)
}

#[test]
fn stored_fake_ip_pool_memory_is_bounded() {
    let (v4_n, v4_steady, v4_writing) = measure_pool("v4-65536", "198.18.0.1/15");
    let (v6_n, v6_steady, v6_writing) = measure_pool("v6-65536", "fdfe:dcba:9876::1/64");
    assert_eq!(v4_n, FULL_STORED_ENTRIES);
    assert_eq!(v6_n, FULL_STORED_ENTRIES);
    assert!(v4_steady < 32 * 1024 * 1024, "v4 steady={v4_steady}");
    assert!(v6_steady < 32 * 1024 * 1024, "v6 steady={v6_steady}");
    assert!(v4_writing < 40 * 1024 * 1024, "v4 writing={v4_writing}");
    assert!(v6_writing < 40 * 1024 * 1024, "v6 writing={v6_writing}");
}
