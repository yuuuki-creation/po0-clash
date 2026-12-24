//! What `Tasks` and the future wrappers beside it add to a future they are given.

#![cfg(feature = "io")]
#![allow(
    unsafe_code,
    reason = "a recording global allocator wraps the system one"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use concord_common::Tasks;
use concord_common::query_trail::traced;
use concord_common::task::until_cancelled;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

struct Recording;

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Recording {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.try_with(Cell::get).unwrap_or(false) {
            let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(layout.size())));
        }
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract passes straight through to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Recording = Recording;

const HELD: usize = 8 * 1024;

async fn work() {
    let held = [0u8; HELD];
    tokio::task::yield_now().await;
    std::hint::black_box(&held);
}

/// The largest allocation of `spawn`: the task, or the box tokio puts a large future in.
fn largest(spawn: impl FnOnce()) -> usize {
    LARGEST.set(0);
    ARMED.set(true);
    spawn();
    ARMED.set(false);
    LARGEST.get()
}

#[tokio::test]
async fn a_task_holds_the_future_it_was_given_once() {
    let tasks = Tasks::new(
        TaskTracker::new(),
        CancellationToken::new(),
        Handle::current(),
    );
    let size = size_of_val(&work());
    assert!((HELD..HELD + 128).contains(&size), "{size}");
    let allocated = [
        ("spawn", largest(|| drop(tasks.spawn(work())))),
        (
            "spawn_returning",
            largest(|| drop(tasks.spawn_returning(work()))),
        ),
        ("spawn_to_end", largest(|| tasks.spawn_to_end(work()))),
        #[cfg(feature = "hyper")]
        (
            "hyper's executor",
            largest(|| hyper::rt::Executor::execute(&tasks, work())),
        ),
    ];
    for (entry, allocated) in allocated {
        assert!(
            allocated <= size + 512,
            "{entry}: {allocated} bytes for a future of {size}"
        );
    }
}

#[test]
fn a_wrapper_holds_the_future_it_was_given_once() {
    let size = size_of_val(&work());
    let cancel = CancellationToken::new();
    let wrapped = [
        (
            "until_cancelled, twice",
            size_of_val(&until_cancelled(&cancel, until_cancelled(&cancel, work()))),
        ),
        ("traced", size_of_val(&traced(work()))),
    ];
    for (wrapper, wrapped) in wrapped {
        assert!(
            wrapped <= size + 256,
            "{wrapper}: {wrapped} bytes for a future of {size}"
        );
    }
}
