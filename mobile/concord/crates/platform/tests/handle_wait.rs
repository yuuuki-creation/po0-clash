#![cfg(windows)]

use std::future::poll_fn;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr::null;
use std::time::Duration;

use tokio::net::windows::handle_wait::HandleWait;
use tokio::time::timeout;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessHandleCount, SetEvent, WaitForSingleObject,
};

const LIMIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(200);

/// An auto-reset event, the kind wintun signals for reads.
struct Event(OwnedHandle);

impl Event {
    #[allow(unsafe_code, reason = "creates a Win32 event")]
    fn new() -> Self {
        // SAFETY: null attributes and name; auto-reset, not signaled.
        let raw = unsafe { CreateEventW(null(), 0, 0, null()) };
        assert!(!raw.is_null());
        // SAFETY: `raw` is a new handle that nothing else owns.
        Self(unsafe { OwnedHandle::from_raw_handle(raw.cast()) })
    }

    fn handle(&self) -> BorrowedHandle<'_> {
        self.0.as_handle()
    }

    #[allow(unsafe_code, reason = "signals the event")]
    fn set(&self) {
        // SAFETY: the handle is open.
        assert_ne!(unsafe { SetEvent(self.0.as_raw_handle().cast()) }, 0);
    }

    #[allow(unsafe_code, reason = "reads the event, consuming a signal")]
    fn take_signal(&self) -> bool {
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.0.as_raw_handle().cast(), 0) == WAIT_OBJECT_0 }
    }
}

#[allow(unsafe_code, reason = "counts this process's handles")]
fn handle_count() -> u32 {
    let mut count = 0;
    // SAFETY: the pseudo handle is always valid and `count` is writable.
    let read = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert_ne!(read, 0);
    count
}

async fn signaled(wait: &HandleWait) -> std::io::Result<()> {
    poll_fn(|cx| wait.poll_signaled(cx)).await
}

#[tokio::test]
async fn a_signal_set_before_the_wait_is_not_lost() {
    let (wait, event) = (HandleWait::new().unwrap(), Event::new());
    event.set();
    if !wait.arm(event.handle()).unwrap() {
        timeout(LIMIT, signaled(&wait))
            .await
            .expect("the signal set before the wait never arrived")
            .unwrap();
    }
}

#[tokio::test]
async fn every_signal_after_a_wait_wakes_it() {
    let (wait, event) = (HandleWait::new().unwrap(), Event::new());
    for round in 0..3 {
        assert!(!wait.arm(event.handle()).unwrap());
        let signal = async {
            tokio::time::sleep(QUIET / 4).await;
            event.set();
        };
        let (woken, ()) = timeout(LIMIT, async { tokio::join!(signaled(&wait), signal) })
            .await
            .unwrap_or_else(|_| panic!("signal {round} did not wake the wait"));
        woken.unwrap();
    }
}

#[tokio::test]
async fn a_wait_whose_signal_was_taken_stays_pending() {
    let (wait, event) = (HandleWait::new().unwrap(), Event::new());
    assert!(!wait.arm(event.handle()).unwrap());
    event.set();
    timeout(LIMIT, signaled(&wait)).await.unwrap().unwrap();
    assert!(!wait.arm(event.handle()).unwrap());
    assert!(
        timeout(QUIET, signaled(&wait)).await.is_err(),
        "ready again without a new signal"
    );
}

#[tokio::test]
async fn a_dropped_wait_leaves_the_next_signal_alone() {
    let (wait, event) = (HandleWait::new().unwrap(), Event::new());
    assert!(!wait.arm(event.handle()).unwrap());
    drop(wait);
    event.set();
    assert!(event.take_signal(), "the dropped wait consumed the signal");
}

#[tokio::test]
async fn dropping_an_armed_wait_releases_it() {
    const WAITS: u32 = 1000;
    let event = Event::new();
    let before = handle_count();
    for _ in 0..WAITS {
        let wait = HandleWait::new().unwrap();
        assert!(!wait.arm(event.handle()).unwrap());
    }
    let grown = handle_count().saturating_sub(before);
    assert!(
        grown < WAITS / 2,
        "{grown} handles outlived {WAITS} dropped waits"
    );
}

#[test]
fn a_wait_whose_runtime_is_gone_fails_and_drops_on_another() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let event = Event::new();
    let first = runtime();
    let wait = first.block_on(async {
        let wait = HandleWait::new().unwrap();
        assert!(!wait.arm(event.handle()).unwrap());
        wait
    });
    drop(first);
    runtime().block_on(async {
        timeout(LIMIT, signaled(&wait))
            .await
            .expect("a wait without its runtime hangs")
            .unwrap_err();
        drop(wait);
    });
    event.set();
    assert!(event.take_signal(), "the dropped wait consumed the signal");
}
