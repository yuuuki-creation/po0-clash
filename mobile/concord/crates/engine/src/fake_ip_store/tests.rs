use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use concord_config::net::IpCidr;

use super::*;

const V4: &str = "fake-ip.cache";
const SECOND: Duration = Duration::from_secs(1);

fn pool(cidr: &str) -> FakeIpPool {
    FakeIpPool::new(IpCidr::parse(cidr).unwrap()).unwrap()
}

#[derive(Clone, Default)]
struct Disk {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    writes: Arc<AtomicUsize>,
    fail_next: Arc<AtomicBool>,
}

impl Disk {
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(io::Error::other("disk full"));
        }
        lock(&self.files).insert(name.into(), bytes.to_vec());
        Ok(())
    }

    fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    fn fail_next(&self) {
        self.fail_next.store(true, Ordering::SeqCst);
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        lock(&self.files).get(name).cloned()
    }

    fn maps(&self, name: &str, range: &str, ip: IpAddr, host: &str) -> bool {
        let restored = pool(range);
        self.read(name)
            .is_some_and(|bytes| restored.restore(&bytes))
            && restored.look_back(ip).as_deref() == Some(host)
    }
}

fn spawn_pool_saver(
    pool: Arc<FakeIpPool>,
    disk: Disk,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let store = Arc::new(FakeIpStore::default());
    let changed = {
        let pool = pool.clone();
        move || {
            let pool = pool.clone();
            async move { pool.changed().await }
        }
    };
    let save = move || {
        store.commit([(V4, &*pool)], |name, bytes| disk.write(name, bytes));
        std::future::ready(())
    };
    tokio::spawn(save_coalesced(stop, changed, save))
}

async fn settle() {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
}

async fn pass(time: Duration) {
    tokio::time::advance(time).await;
    settle().await;
}

#[test]
fn a_write_that_failed_is_made_by_the_next_commit() {
    let store = FakeIpStore::default();
    let pool = pool("198.18.0.1/16");
    let ip = pool.lookup("kept.test").unwrap();
    let disk = Disk::default();
    let write = |name: &str, bytes: &[u8]| disk.write(name, bytes);
    disk.fail_next();
    store.commit([(V4, &pool)], write);
    assert!(!disk.maps(V4, "198.18.0.1/16", ip, "kept.test"));
    store.commit([(V4, &pool)], write);
    assert!(disk.maps(V4, "198.18.0.1/16", ip, "kept.test"));
}

#[test]
fn a_snapshot_never_lands_after_a_newer_one() {
    let store = Arc::new(FakeIpStore::default());
    let pool = Arc::new(pool("198.18.0.1/16"));
    pool.lookup("first.test");
    let disk = Disk::default();
    let (entered, writing) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let slow = {
        let (store, pool, disk) = (store.clone(), pool.clone(), disk.clone());
        std::thread::spawn(move || {
            store.commit([(V4, &*pool)], |name, bytes| {
                entered.send(()).unwrap();
                released.recv().unwrap();
                disk.write(name, bytes)
            });
        })
    };
    writing.recv().unwrap();
    let newer = pool.lookup("newer.test").unwrap();
    let (done, finished) = mpsc::channel();
    let fast = {
        let (store, pool, disk) = (store.clone(), pool.clone(), disk.clone());
        std::thread::spawn(move || {
            store.commit([(V4, &*pool)], |name, bytes| disk.write(name, bytes));
            done.send(()).unwrap();
        })
    };
    // A store that lets the second commit overtake the first finishes it within this wait,
    // and the first one's older bytes then land last.
    let _ = finished.recv_timeout(Duration::from_millis(200));
    release.send(()).unwrap();
    slow.join().unwrap();
    fast.join().unwrap();
    assert!(disk.maps(V4, "198.18.0.1/16", newer, "newer.test"));
}

#[test]
fn a_config_reads_back_what_the_saving_config_holds_now() {
    let store = FakeIpStore::default();
    let old = pool("198.18.0.1/16");
    old.lookup("flushed.test");
    let disk = Disk::default();
    let write = |name: &str, bytes: &[u8]| disk.write(name, bytes);
    store.commit([(V4, &old)], write);
    old.flush();
    let new = pool("198.18.0.1/16");
    store.restore_after_saving(
        |_| commit([(V4, &old)], write),
        || {
            new.restore(&disk.read(V4).unwrap());
        },
    );
    assert!(new.is_empty(), "a flushed mapping came back from the file");
}

#[tokio::test(start_paused = true)]
async fn allocations_within_a_window_are_written_once_when_it_ends() {
    let pool = Arc::new(pool("198.18.0.1/16"));
    let disk = Disk::default();
    let stop = CancellationToken::new();
    let task = spawn_pool_saver(pool.clone(), disk.clone(), stop.clone());
    settle().await;

    let a = pool.lookup("a.test").unwrap();
    settle().await;
    pass(Duration::from_secs(5)).await;
    let b = pool.lookup("b.test").unwrap();
    pass(FLUSH_INTERVAL - Duration::from_secs(6)).await;
    let c = pool.lookup("c.test").unwrap();
    settle().await;
    assert_eq!(disk.writes(), 0);

    pass(SECOND).await;
    assert_eq!(disk.writes(), 1);
    for (ip, host) in [(a, "a.test"), (b, "b.test"), (c, "c.test")] {
        assert!(disk.maps(V4, "198.18.0.1/16", ip, host));
    }

    pass(FLUSH_INTERVAL * 3).await;
    assert_eq!(disk.writes(), 1);
    stop.cancel();
    task.await.unwrap();
    assert_eq!(disk.writes(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_change_during_an_in_flight_write_lands_in_the_next_window() {
    let store = Arc::new(FakeIpStore::default());
    let pool = Arc::new(pool("198.18.0.1/16"));
    let disk = Disk::default();
    let stop = CancellationToken::new();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gate_first = Arc::new(AtomicBool::new(true));

    let changed = {
        let pool = pool.clone();
        move || {
            let pool = pool.clone();
            async move { pool.changed().await }
        }
    };
    let save = {
        let (pool, disk) = (pool.clone(), disk.clone());
        let (entered, release) = (entered.clone(), release.clone());
        move || {
            store.commit([(V4, &*pool)], |name, bytes| disk.write(name, bytes));
            let first = gate_first.swap(false, Ordering::SeqCst);
            let (entered, release) = (entered.clone(), release.clone());
            async move {
                if first {
                    entered.notify_one();
                    release.notified().await;
                }
            }
        }
    };
    let task = tokio::spawn(save_coalesced(stop.clone(), changed, save));
    settle().await;

    let first = pool.lookup("first.test").unwrap();
    settle().await;
    tokio::time::advance(FLUSH_INTERVAL).await;
    entered.notified().await;
    let second = pool.lookup("second.test").unwrap();
    release.notify_one();
    settle().await;
    assert_eq!(disk.writes(), 1);
    assert!(disk.maps(V4, "198.18.0.1/16", first, "first.test"));
    assert!(!disk.maps(V4, "198.18.0.1/16", second, "second.test"));

    pass(FLUSH_INTERVAL - SECOND).await;
    assert_eq!(disk.writes(), 1);
    pass(SECOND).await;
    assert_eq!(disk.writes(), 2);
    assert!(disk.maps(V4, "198.18.0.1/16", second, "second.test"));

    stop.cancel();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stopping_flushes_pending_changes_immediately() {
    let pool = Arc::new(pool("198.18.0.1/16"));
    let disk = Disk::default();
    let stop = CancellationToken::new();
    let task = spawn_pool_saver(pool.clone(), disk.clone(), stop.clone());
    settle().await;

    let a = pool.lookup("a.test").unwrap();
    pass(Duration::from_secs(5)).await;
    let b = pool.lookup("b.test").unwrap();
    // A hit makes `a.test` the more recently used one, which the file has to keep.
    assert_eq!(pool.lookup("a.test"), Some(a));
    settle().await;
    assert_eq!(disk.writes(), 0);

    stop.cancel();
    task.await.unwrap();
    assert_eq!(disk.writes(), 1);
    let restored = FakeIpPool::with_size(IpCidr::parse("198.18.0.1/16").unwrap(), 2).unwrap();
    assert!(restored.restore(&disk.read(V4).unwrap()));
    restored.lookup("c.test");
    assert_eq!(restored.look_back(a).as_deref(), Some("a.test"));
    assert_eq!(restored.look_back(b), None);
}

#[tokio::test(start_paused = true)]
async fn a_failed_write_is_retried_on_the_next_change_or_stop() {
    let pool = Arc::new(pool("198.18.0.1/16"));
    let disk = Disk::default();
    let stop = CancellationToken::new();
    let task = spawn_pool_saver(pool.clone(), disk.clone(), stop.clone());
    settle().await;

    disk.fail_next();
    let first = pool.lookup("first.test").unwrap();
    settle().await;
    pass(FLUSH_INTERVAL).await;
    assert_eq!(disk.writes(), 1);
    assert!(!disk.maps(V4, "198.18.0.1/16", first, "first.test"));
    pass(FLUSH_INTERVAL * 2).await;
    assert_eq!(disk.writes(), 1);

    let second = pool.lookup("second.test").unwrap();
    settle().await;
    pass(FLUSH_INTERVAL).await;
    assert_eq!(disk.writes(), 2);
    assert!(disk.maps(V4, "198.18.0.1/16", first, "first.test"));
    assert!(disk.maps(V4, "198.18.0.1/16", second, "second.test"));

    disk.fail_next();
    let third = pool.lookup("third.test").unwrap();
    settle().await;
    pass(FLUSH_INTERVAL).await;
    assert_eq!(disk.writes(), 3);
    assert!(!disk.maps(V4, "198.18.0.1/16", third, "third.test"));

    stop.cancel();
    task.await.unwrap();
    assert_eq!(disk.writes(), 4);
    assert!(disk.maps(V4, "198.18.0.1/16", third, "third.test"));
}
