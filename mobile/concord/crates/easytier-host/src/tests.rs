//! The wrapper against a stand-in for the library, which calls back the way the library does.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::*;

static STOP_ANSWER: AtomicI64 = AtomicI64::new(abi::OK);

#[allow(clippy::disallowed_methods, reason = "poisoning is recovered here")]
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl Host for Recorder {
    fn open(&self, what: Open, addr: SocketAddr) -> Option<(i64, SocketAddr)> {
        lock(&self.0).push(format!("open {what:?} {addr}"));
        Some((5, "192.0.2.9:4000".parse().unwrap()))
    }
    fn connected(&self, _: i64) -> Io<(SocketAddr, SocketAddr)> {
        Io::Again
    }
    fn accept(&self, _: i64) -> Io<(i64, SocketAddr, SocketAddr)> {
        Io::Closed
    }
    fn read(&self, _: i64, buf: &mut [u8]) -> Io<(usize, Option<SocketAddr>)> {
        buf[..2].copy_from_slice(b"ok");
        Io::Done((2, None))
    }
    fn write(&self, _: i64, _: &[u8], _: Option<SocketAddr>) -> Io<usize> {
        panic!("a host that panics")
    }
    fn flush(&self, _: i64) -> Io<()> {
        Io::Eof
    }
    fn shutdown(&self, _: i64) -> Io<()> {
        Io::Again
    }
    fn release(&self, handle: i64) {
        lock(&self.0).push(format!("release {handle}"));
    }
    fn local_addr_for(&self, _: SocketAddr) -> Option<SocketAddr> {
        None
    }
    fn lookup(&self, _: i64, _: Lookup, _: &str) -> bool {
        false
    }
    fn cancel_lookup(&self, _: i64) {}
    fn packets(&self, packets: &[&[u8]]) -> Io<usize> {
        Io::Done(packets.len() - 1)
    }
    fn event(&self, event: Event<'_>) {
        lock(&self.0).push(format!("{event:?}"));
    }
}

unsafe extern "C" fn start(
    _: i64,
    toml: *const u8,
    toml_len: usize,
    _: *const u8,
    callbacks: *const abi::Callbacks,
    error: *mut u8,
    error_cap: usize,
    error_len: *mut usize,
) -> i64 {
    // SAFETY: the wrapper passes valid pointers, as the ABI requires.
    let (toml, c) = unsafe { (std::slice::from_raw_parts(toml, toml_len), *callbacks) };
    if toml == b"refuse" {
        let why = b"not this one";
        assert!(error_cap >= why.len());
        // SAFETY: `error` holds `error_cap` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(why.as_ptr(), error, why.len());
            *error_len = why.len();
        }
        return abi::FAILED;
    }
    let asked = abi::Addr::new("198.51.100.1:11010".parse().unwrap());
    let mut local = abi::Addr::default();
    let mut peer = abi::Addr::default();
    let mut buf = [0u8; 4];
    let data = [1u8, 2, 3];
    let pointers = [data.as_ptr(); 3];
    let lens = [3usize; 3];
    // SAFETY: each callback is called as the library calls it, with memory valid for the call.
    unsafe {
        assert_eq!(
            (c.open)(
                c.user,
                abi::TCP_LISTEN | abi::REUSE,
                &raw const asked,
                &raw mut local
            ),
            5
        );
        assert_eq!(local.get(), "192.0.2.9:4000".parse().ok());
        assert_eq!(
            (c.connected)(c.user, 5, &raw mut local, &raw mut peer),
            abi::AGAIN
        );
        assert_eq!(
            (c.accept)(c.user, 5, &raw mut local, &raw mut peer),
            abi::CLOSED
        );
        assert_eq!((c.read)(c.user, 5, buf.as_mut_ptr(), 4, &raw mut peer), 2);
        assert_eq!(&buf[..2], b"ok");
        assert_eq!(
            (c.write)(c.user, 5, data.as_ptr(), 3, &raw const asked),
            abi::FAILED
        );
        assert_eq!((c.flush)(c.user, 5), abi::EOF);
        assert_eq!((c.shutdown)(c.user, 5), abi::AGAIN);
        assert_eq!(
            (c.local_addr_for)(c.user, &raw const asked, &raw mut local),
            abi::FAILED
        );
        assert_eq!(
            (c.dns)(c.user, 1, abi::DNS_TXT, data.as_ptr(), 3),
            abi::FAILED
        );
        assert_eq!((c.packets)(c.user, pointers.as_ptr(), lens.as_ptr(), 3), 2);
        (c.event)(c.user, abi::EVENT_ADDR, [10u8, 144, 0, 7].as_ptr(), 4);
        (c.event)(c.user, abi::EVENT_ADDR, std::ptr::null(), 0);
        (c.release)(c.user, 5);
    }
    abi::OK
}

unsafe extern "C" fn stop(_: i64) -> i64 {
    STOP_ANSWER.load(Ordering::SeqCst)
}

unsafe extern "C" fn send(_: i64, _: *const *const u8, _: *const usize, _: usize) -> i64 {
    abi::AGAIN
}

unsafe extern "C" fn ready(_: i64, _: i64, _: i32) {}

unsafe extern "C" fn answer(_: i64, _: i64, _: *const u8, _: usize, _: i32) {}

fn library() -> &'static Library {
    Box::leak(Box::new(Library {
        fns: Functions {
            start,
            stop,
            send,
            ready,
            answer,
        },
        _lib: None,
    }))
}

#[test]
fn callbacks_reach_the_host_and_stopping_releases_it_only_when_the_library_confirms() {
    let library = library();
    let recorder = Arc::new(Recorder::default());

    let refused = library.instance().start("refuse", None, recorder.clone());
    assert_eq!(refused.err().unwrap().to_string(), "not this one");
    assert_eq!(Arc::strong_count(&recorder), 1);

    let unstarted = library.instance();
    let notifier = unstarted.notifier();
    let instance = unstarted.start("run", None, recorder.clone()).unwrap();
    assert_eq!(
        *lock(&recorder.0),
        [
            "open Listen { shared: true } 198.51.100.1:11010",
            "Address(Some(10.144.0.7))",
            "Address(None)",
            "release 5",
        ]
    );
    assert_eq!(notifier.send(&[b"x"]), Io::Again);
    STOP_ANSWER.store(abi::OK, Ordering::SeqCst);
    assert_eq!(instance.stop(), Ok(()));
    assert_eq!(Arc::strong_count(&recorder), 1);

    let broken = library
        .instance()
        .start("run", None, recorder.clone())
        .unwrap();
    STOP_ANSWER.store(abi::FAILED, Ordering::SeqCst);
    assert_eq!(broken.stop(), Err(Broken));
    assert_eq!(Arc::strong_count(&recorder), 2);
}
