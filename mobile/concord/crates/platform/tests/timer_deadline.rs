//! The vendored tokio fires a timer once the clock reaches its deadline, and on Linux except OHOS the vendored mio waits for
//! less than a millisecond, so a wait ends just after its deadline instead of on the millisecond after it.

use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::Instant;

const WAITS: usize = 400;
/// Half the millisecond a driver that rounds deadlines up adds to every wait: such a driver cannot pass.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const BOUND: Duration = Duration::from_micros(500);
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const SUB_MS_WAIT: Duration = Duration::from_micros(100);
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const SUB_MS_WAITS: usize = 400;
/// `epoll_wait` rounds a 100 us wait up to 1 ms (>= 900 us overshoot on every timed wait).
/// Running on `current_thread` avoids cross-thread `eventfd` wakeups so a reverted driver
/// hits `epoll_wait(1)` on all 400 samples (`min >= 900 us`), while checking `min < 850 us`
/// tolerates heavy VM scheduler contention on `epoll_pwait2`.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const SUB_MS_MIN_BOUND: Duration = Duration::from_micros(850);
/// Quiet Linux aarch64 VM baseline (10x400 sleeps): median 437-532 us, p90 1.09-1.17 ms;
/// >50% headroom keeps quiet runs green while rejecting a +1 ms delivery delay (1.83/2.44 ms).
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const MT_MEDIAN_BOUND: Duration = Duration::from_micros(900);
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
const MT_P90_BOUND: Duration = Duration::from_micros(1_800);

fn waits() -> impl Iterator<Item = Duration> {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    std::iter::repeat_with(move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        Duration::from_nanos(100_000 + seed % 2_900_000)
    })
    .take(WAITS)
}

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
fn median(mut overshoot: Vec<Duration>) -> Duration {
    overshoot.sort();
    overshoot[overshoot.len() / 2]
}

#[test]
fn a_tokio_sleep_reaches_its_nanosecond_deadline_without_millisecond_rounding() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(async {
        for wait in waits() {
            let start = tokio::time::Instant::now();
            tokio::time::sleep(wait).await;
            let took = start.elapsed();
            assert_eq!(
                took, wait,
                "a {wait:?} sleep ended after {took:?} on paused time"
            );
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_tokio_sleep_never_ends_early_and_can_finish_sub_millisecond() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for wait in waits() {
            let start = Instant::now();
            tokio::time::sleep(wait).await;
            let took = start.elapsed();
            assert!(took >= wait, "a {wait:?} sleep ended after {took:?}");
        }
    });
    // Proves >= 1 sub-ms completion on Linux `current_thread`; multi-thread precision is checked below.
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        let single = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let min_overshoot = single.block_on(async {
            let mut min_overshoot = Duration::MAX;
            for _ in 0..SUB_MS_WAITS {
                let start = Instant::now();
                tokio::time::sleep(SUB_MS_WAIT).await;
                let took = start.elapsed();
                assert!(
                    took >= SUB_MS_WAIT,
                    "a {SUB_MS_WAIT:?} sleep ended after {took:?}"
                );
                min_overshoot = min_overshoot.min(took - SUB_MS_WAIT);
            }
            min_overshoot
        });
        assert!(
            min_overshoot < SUB_MS_MIN_BOUND,
            "100 us sleeps overshot their deadline by at least {min_overshoot:?} across {SUB_MS_WAITS} runs"
        );
    }
}

// This checks actual cross-thread wake and delivery latency. Scheduler contention can exceed
// the latency bound even when the timer driver is correct, so the normal test suite skips it.
// On a quiet Linux host, run:
// cargo test -p concord-platform --test timer_deadline a_multi_thread_tokio_sleep_delivers_near_its_deadline -- --ignored --exact
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
#[test]
#[ignore = "requires an exclusive or quiet Linux host; checks multi-thread timer delivery precision"]
fn a_multi_thread_tokio_sleep_delivers_near_its_deadline() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut overshoot = runtime.block_on(async {
        let mut overshoot = Vec::with_capacity(WAITS);
        for wait in waits() {
            let start = Instant::now();
            tokio::time::sleep(wait).await;
            let took = start.elapsed();
            assert!(took >= wait, "a {wait:?} sleep ended after {took:?}");
            overshoot.push(took - wait);
        }
        overshoot
    });
    overshoot.sort();
    let median = overshoot[overshoot.len() / 2];
    let p90 = overshoot[overshoot.len() * 9 / 10];
    let min = overshoot[0];
    let max = overshoot[overshoot.len() - 1];
    eprintln!("MT_PRECISION n={WAITS} min={min:?} median={median:?} p90={p90:?} max={max:?}");
    assert!(
        median < MT_MEDIAN_BOUND,
        "multi-thread sleeps overshot their deadline by {median:?} at the median (bound {MT_MEDIAN_BOUND:?})"
    );
    assert!(
        p90 < MT_P90_BOUND,
        "multi-thread sleeps overshot their deadline by {p90:?} at p90 (bound {MT_P90_BOUND:?})"
    );
}

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
#[test]
fn a_timed_poll_waits_for_less_than_a_rounded_up_millisecond() {
    let mut poll = mio::Poll::new().unwrap();
    let mut events = mio::Events::with_capacity(16);
    let mut overshoot = Vec::with_capacity(WAITS);
    for wait in waits() {
        let start = Instant::now();
        poll.poll(&mut events, Some(wait)).unwrap();
        let took = start.elapsed();
        assert!(events.is_empty());
        assert!(took >= wait, "a {wait:?} poll returned after {took:?}");
        overshoot.push(took - wait);
    }
    let median = median(overshoot);
    assert!(
        median < BOUND,
        "polls overshot their timeout by {median:?} at the median"
    );
}

#[cfg(target_env = "ohos")]
#[test]
fn a_timed_poll_returns_without_firing_early_on_ohos() {
    let mut poll = mio::Poll::new().unwrap();
    let mut events = mio::Events::with_capacity(1);
    let wait = Duration::from_micros(100);
    let start = Instant::now();
    poll.poll(&mut events, Some(wait)).unwrap();
    assert!(events.is_empty());
    assert!(start.elapsed() >= wait);
}
