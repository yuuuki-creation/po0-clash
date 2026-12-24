//! A notification may arrive between Concord finding an operation not ready and the operation
//! seeing that answer. Each fake callback here notifies from inside the call that says so.

use std::ffi::c_void;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::Duration;

use concord_easytier_abi as abi;
use easytier_core::socket::tcp::VirtualTcpListener as _;
use easytier_core::socket::udp::VirtualUdpSocket as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::core::{Core, lock};
use crate::socket::{Listener, Tcp, Udp};

#[derive(Default)]
struct Fake {
    core: OnceLock<Weak<Core>>,
    calls: AtomicUsize,
    released: Mutex<Vec<i64>>,
    shutdown_result: Mutex<i64>,
    cancelled: Mutex<Vec<i64>>,
    read_result: Mutex<i64>,
    hold: Mutex<bool>,
    held: Condvar,
    events: Mutex<Vec<i32>>,
}

impl Fake {
    fn not_ready_once(&self, handle: i64, direction: i32) -> bool {
        if self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
            return false;
        }
        if let Some(core) = self.core.get().and_then(Weak::upgrade) {
            core.ready(handle, direction);
        }
        true
    }
}

fn fake<'a>(user: *const c_void) -> &'a Fake {
    // SAFETY: every test keeps its `Fake` alive for the whole process.
    unsafe { &*user.cast::<Fake>() }
}

const LOCAL: &str = "192.0.2.1:1000";
const PEER: &str = "192.0.2.2:2000";

fn addr(text: &str) -> abi::Addr {
    abi::Addr::new(text.parse().unwrap())
}

unsafe extern "C" fn open(
    _: *const c_void,
    _: i32,
    _: *const abi::Addr,
    local: *mut abi::Addr,
) -> i64 {
    // SAFETY: the library passes a writable address.
    unsafe { *local = addr(LOCAL) };
    7
}

unsafe extern "C" fn connected(
    user: *const c_void,
    handle: i64,
    local: *mut abi::Addr,
    peer: *mut abi::Addr,
) -> i64 {
    if fake(user).not_ready_once(handle, abi::WRITE) {
        return abi::AGAIN;
    }
    // SAFETY: the library passes writable addresses.
    unsafe { (*local, *peer) = (addr(LOCAL), addr(PEER)) };
    abi::OK
}

unsafe extern "C" fn accept(
    user: *const c_void,
    handle: i64,
    local: *mut abi::Addr,
    peer: *mut abi::Addr,
) -> i64 {
    if fake(user).not_ready_once(handle, abi::READ) {
        return abi::AGAIN;
    }
    // SAFETY: the library passes writable addresses.
    unsafe { (*local, *peer) = (addr(LOCAL), addr(PEER)) };
    9
}

unsafe extern "C" fn read(
    user: *const c_void,
    handle: i64,
    _: *mut u8,
    _: usize,
    from: *mut abi::Addr,
) -> i64 {
    let fake = fake(user);
    if fake.not_ready_once(handle, abi::READ) {
        return abi::AGAIN;
    }
    // SAFETY: the library passes a writable address.
    unsafe { *from = addr(PEER) };
    *lock(&fake.read_result)
}

unsafe extern "C" fn write(
    user: *const c_void,
    handle: i64,
    _: *const u8,
    len: usize,
    _: *const abi::Addr,
) -> i64 {
    if fake(user).not_ready_once(handle, abi::WRITE) {
        return abi::AGAIN;
    }
    i64::try_from(len.min(3)).unwrap()
}

unsafe extern "C" fn flush(user: *const c_void, handle: i64) -> i64 {
    if fake(user).not_ready_once(handle, abi::WRITE) {
        return abi::AGAIN;
    }
    abi::OK
}

unsafe extern "C" fn shutdown(user: *const c_void, handle: i64) -> i64 {
    let fake = fake(user);
    if fake.not_ready_once(handle, abi::WRITE) {
        return abi::AGAIN;
    }
    *lock(&fake.shutdown_result)
}

unsafe extern "C" fn release(user: *const c_void, handle: i64) {
    lock(&fake(user).released).push(handle);
}

unsafe extern "C" fn local_addr_for(
    _: *const c_void,
    _: *const abi::Addr,
    _: *mut abi::Addr,
) -> i64 {
    abi::FAILED
}

unsafe extern "C" fn dns(_: *const c_void, _: i64, _: i32, _: *const u8, _: usize) -> i64 {
    abi::OK
}

unsafe extern "C" fn dns_cancel(user: *const c_void, request: i64) {
    lock(&fake(user).cancelled).push(request);
}

unsafe extern "C" fn packets(
    _: *const c_void,
    _: *const *const u8,
    _: *const usize,
    count: usize,
) -> i64 {
    i64::try_from(count).unwrap()
}

unsafe extern "C" fn event(user: *const c_void, kind: i32, _: *const u8, _: usize) {
    let fake = fake(user);
    let mut hold = lock(&fake.hold);
    lock(&fake.events).push(kind);
    fake.held.notify_all();
    while *hold {
        hold = fake.held.wait(hold).unwrap();
    }
}

unsafe extern "C" fn log(_: i32, _: *const u8, _: usize) {}

fn callbacks(fake: &'static Fake) -> abi::Callbacks {
    abi::Callbacks {
        user: std::ptr::from_ref(fake).cast(),
        open,
        connected,
        accept,
        read,
        write,
        flush,
        shutdown,
        release,
        local_addr_for,
        dns,
        dns_cancel,
        packets,
        event,
        log,
    }
}

fn setup() -> (&'static Fake, Arc<Core>) {
    let fake: &'static Fake = Box::leak(Box::default());
    let core = Core::new(1, callbacks(fake));
    fake.core.set(Arc::downgrade(&core)).unwrap();
    (fake, core)
}

async fn within<T>(operation: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), operation)
        .await
        .expect("the notification was lost")
}

async fn tcp(fake: &Fake, core: &Arc<Core>) -> Tcp {
    let (handle, _) = core.open(abi::TCP_CONNECT, PEER.parse().unwrap()).unwrap();
    let tcp = within(Tcp::connect(handle)).await.unwrap();
    fake.calls.store(0, Ordering::SeqCst);
    tcp
}

#[tokio::test]
async fn a_read_completes_when_the_notification_beats_the_answer() {
    let (fake, core) = setup();
    let mut tcp = tcp(fake, &core).await;
    *lock(&fake.read_result) = 4;
    let mut buf = [0; 8];
    assert_eq!(within(tcp.read(&mut buf)).await.unwrap(), 4);
}

#[tokio::test]
async fn end_of_stream_reads_as_zero_bytes() {
    let (fake, core) = setup();
    let mut tcp = tcp(fake, &core).await;
    *lock(&fake.read_result) = abi::EOF;
    let mut buf = [0; 8];
    assert_eq!(within(tcp.read(&mut buf)).await.unwrap(), 0);
}

#[tokio::test]
async fn a_count_above_the_buffer_is_an_error() {
    let (fake, core) = setup();
    let mut tcp = tcp(fake, &core).await;
    *lock(&fake.read_result) = 9;
    let mut buf = [0; 8];
    assert!(within(tcp.read(&mut buf)).await.is_err());
}

#[tokio::test]
async fn a_write_completes_and_reports_a_short_count() {
    let (fake, core) = setup();
    let mut tcp = tcp(fake, &core).await;
    assert_eq!(within(tcp.write(&[0; 8])).await.unwrap(), 3);
}

#[tokio::test]
async fn a_half_close_waits_for_concord_and_returns_what_it_answered() {
    let (fake, core) = setup();
    let mut tcp = tcp(fake, &core).await;
    *lock(&fake.shutdown_result) = abi::FAILED;
    assert!(within(tcp.shutdown()).await.is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    *lock(&fake.shutdown_result) = abi::OK;
    within(tcp.shutdown()).await.unwrap();
}

#[tokio::test]
async fn an_accept_completes_when_the_notification_beats_the_answer() {
    let (fake, core) = setup();
    let (handle, local) = core.open(abi::TCP_LISTEN, LOCAL.parse().unwrap()).unwrap();
    let listener = Listener { handle, local };
    let (child, peer) = within(listener.accept()).await.unwrap();
    assert_eq!(peer, PEER.parse::<SocketAddr>().unwrap());
    drop(child);
    assert_eq!(*lock(&fake.released), [9]);
}

#[tokio::test]
async fn an_empty_datagram_is_a_datagram() {
    let (_fake, core) = setup();
    let (handle, local) = core.open(abi::UDP, "0.0.0.0:0".parse().unwrap()).unwrap();
    assert_eq!(local, LOCAL.parse::<SocketAddr>().unwrap());
    let udp = Udp { handle, local };
    let mut buf = [0; 8];
    let got = within(udp.recv_from(&mut buf)).await.unwrap();
    assert_eq!(got, (0, PEER.parse().unwrap()));
}

#[tokio::test]
async fn dropping_a_connection_that_never_completed_releases_it() {
    let (fake, core) = setup();
    let (handle, _) = core.open(abi::TCP_CONNECT, PEER.parse().unwrap()).unwrap();
    drop(handle);
    assert_eq!(*lock(&fake.released), [7]);
}

#[tokio::test]
async fn a_lookup_takes_its_answer_and_an_abandoned_one_is_cancelled() {
    let (fake, core) = setup();
    let asked = tokio::spawn({
        let core = core.clone();
        async move { core.lookup(abi::DNS_TXT, "example.test").await }
    });
    tokio::task::yield_now().await;
    core.answer(1, Ok("tcp://192.0.2.9:11010".into()));
    assert_eq!(
        within(asked).await.unwrap().unwrap(),
        "tcp://192.0.2.9:11010"
    );
    assert!(lock(&fake.cancelled).is_empty());

    let abandoned = tokio::time::timeout(
        Duration::from_millis(20),
        core.lookup(abi::DNS_TXT, "example.test"),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(*lock(&fake.cancelled), [2]);
}

#[test]
fn a_stop_waits_for_the_callback_that_is_running_and_admits_no_other() {
    const ID: i64 = i64::MAX;
    const TOML: &str =
        "listeners = []\n[network_identity]\nnetwork_name = \"stop\"\nnetwork_secret = \"stop\"\n";
    let fake: &'static Fake = Box::leak(Box::default());
    let callbacks = callbacks(fake);
    let mut error = [0; 256];
    let mut error_len = 0;
    // SAFETY: every pointer is to a live value of the length passed with it.
    let started = unsafe {
        crate::cet_start(
            ID,
            TOML.as_ptr(),
            TOML.len(),
            std::ptr::null(),
            &raw const callbacks,
            error.as_mut_ptr(),
            error.len(),
            &raw mut error_len,
        )
    };
    let why = String::from_utf8_lossy(error.get(..error_len).unwrap_or_default());
    assert_eq!(started, abi::OK, "{why}");
    let core = crate::find(ID).unwrap().core.clone();
    let seen = |kind: i32| {
        let mut hold = lock(&fake.hold);
        while !lock(&fake.events).contains(&kind) {
            let (next, wait) = fake
                .held
                .wait_timeout(hold, Duration::from_secs(30))
                .unwrap();
            assert!(!wait.timed_out(), "event {kind} never arrived");
            hold = next;
        }
    };

    seen(abi::EVENT_STARTED);
    *lock(&fake.hold) = true;
    let running = std::thread::spawn({
        let core = core.clone();
        move || core.event(abi::EVENT_WRITABLE, &[])
    });
    seen(abi::EVENT_WRITABLE);
    let (stopped, answer) = std::sync::mpsc::channel();
    let stopper = std::thread::spawn(move || stopped.send(crate::cet_stop(ID)).unwrap());
    assert!(
        answer.recv_timeout(Duration::from_secs(2)).is_err(),
        "the stop answered while a callback was running"
    );
    *lock(&fake.hold) = false;
    fake.held.notify_all();
    assert_eq!(answer.recv_timeout(Duration::from_secs(10)), Ok(abi::OK));
    stopper.join().unwrap();
    running.join().unwrap();

    lock(&fake.events).clear();
    core.event(abi::EVENT_WRITABLE, &[]);
    assert!(lock(&fake.events).is_empty());
}
