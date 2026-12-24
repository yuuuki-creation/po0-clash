use futures_util::FutureExt;

use super::*;

fn enter_now(pool: &ScriptPool) -> Option<ScriptPermit> {
    pool.enter(Duration::ZERO).now_or_never().flatten()
}

#[test]
fn defaults_follow_combo_1() {
    let limits = resolve_limits(RawLimits::default()).unwrap();
    assert_eq!(limits.max_body_size, 10 << 20);
    assert_eq!(limits.script_concurrency, 4);
    assert_eq!(limits.body_buffer, 80 << 20);
    assert_eq!(limits.script_memory, 480 << 20);
    assert_eq!(limits.certificate_cache, 1024);
    assert_eq!(limits.capture_entries, 2000);
    assert_eq!(limits.max_sessions, 0);
    assert_eq!(limits.capture_bytes, 64 << 20);
}

#[test]
fn capture_bytes_is_its_own_default_whatever_else_is_written() {
    let raw = concord_config::parse_raw_str(
        "mitm:\n  enable: true\n  limits:\n    memory-budget: 1\n    body-buffer: 8388608\n",
    )
    .unwrap();
    let section: concord_config::mitm::MitmSection =
        serde_json::from_value(serde_json::Value::Object(raw.mitm)).unwrap();
    let written = concord_config::mitm::MitmDef::read(&section).limits;

    let limits = resolve_limits(written).unwrap();
    assert_eq!(limits.body_buffer, 10 << 20);
    assert_eq!(limits.capture_bytes, 64 << 20);

    let limits = resolve_limits(RawLimits {
        capture_bytes: 1 << 20,
        ..written
    })
    .unwrap();
    assert_eq!(limits.capture_bytes, 1 << 20);
}

#[test]
fn rejects_a_script_pool_below_one_byte_a_slot_and_sizes_past_64_bits() {
    let err = resolve_limits(RawLimits {
        script_concurrency: 4,
        script_memory: 2,
        ..RawLimits::default()
    })
    .unwrap_err();
    assert!(matches!(
        err,
        LimitError::ScriptPoolTooSmall {
            script_memory: 2,
            concurrency: 4
        }
    ));

    // Each fits a 32-bit `usize`, so both widths get as far as the derived pool.
    let huge = i64::from(i32::MAX) + 1;
    let err = resolve_limits(RawLimits {
        max_body_size: huge,
        script_concurrency: huge,
        ..RawLimits::default()
    })
    .unwrap_err();
    assert!(matches!(
        err,
        LimitError::Overflow {
            field: "body-buffer"
        }
    ));
}

#[test]
fn pressure_tracks_effective_level_and_reports_body_shed_crossing() {
    let pressure = Pressure::default();
    assert_eq!(pressure.level(), PRESSURE_NONE);
    assert!(!pressure.set(PRESSURE_NO_SCRIPTS));
    assert_eq!(pressure.level(), PRESSURE_NO_SCRIPTS);
    assert!(pressure.set(PRESSURE_NO_BODIES));
    assert!(!pressure.set(PRESSURE_RELAY));
    assert_eq!(pressure.level(), PRESSURE_RELAY);
    assert!(!pressure.set(PRESSURE_NO_SCRIPTS));
    assert_eq!(pressure.level(), PRESSURE_NO_SCRIPTS);
    assert!(!pressure.set(PRESSURE_NONE));
    assert_eq!(pressure.level(), PRESSURE_NONE);
}

#[tokio::test]
async fn script_pool_enforces_bytes_concurrency_shrink_reconfigure_and_cancellation() {
    // Indivisible pool / C (5 / 3 -> slot = 1) still enforces C = 3 concurrency cap.
    let indiv = ScriptPool::new(5, 3);
    let i1 = enter_now(&indiv).unwrap();
    let i2 = enter_now(&indiv).unwrap();
    let i3 = enter_now(&indiv).unwrap();
    assert_eq!(indiv.active_count(), 3);
    assert_eq!(indiv.in_flight_bytes(), 3);
    assert!(enter_now(&indiv).is_none());
    drop((i1, i2, i3));
    assert_eq!(indiv.active_count(), 0);
    assert_eq!(indiv.in_flight_bytes(), 0);

    // Shrink with a queued waiter that gets cancelled (no partial-permit leak):
    // 64 MiB/C=2 (p1=32 MiB) -> 48 MiB/C=2 (w1 queues for 24 MiB) -> 16 MiB/C=2 -> cancel w1.
    let pool = ScriptPool::new(64 << 20, 2);
    let p1 = pool.enter(Duration::from_millis(50)).await.unwrap();
    assert_eq!(p1.memory_limit(), 32 << 20);
    pool.configure(48 << 20, 2);
    let mut w_cancel = Box::pin(pool.enter(Duration::from_secs(5)));
    assert!((&mut w_cancel).now_or_never().is_none());
    pool.configure(16 << 20, 2);
    drop(w_cancel);
    assert!(enter_now(&pool).is_none());
    assert_eq!(pool.in_flight_bytes(), 32 << 20);

    drop(p1);
    assert_eq!(pool.in_flight_bytes(), 0);
    let g2_a = pool.enter(Duration::from_millis(50)).await.unwrap();
    let g2_b = pool.enter(Duration::from_millis(50)).await.unwrap();
    assert_eq!(g2_a.memory_limit(), 8 << 20);
    assert_eq!(g2_b.memory_limit(), 8 << 20);
    assert_eq!(pool.in_flight_bytes(), 16 << 20);

    // Dual waiters + dual release wake both deterministically.
    let mut w1 = Box::pin(pool.enter(Duration::from_secs(1)));
    assert!((&mut w1).now_or_never().is_none());
    let mut w2 = Box::pin(pool.enter(Duration::from_secs(1)));
    assert!((&mut w2).now_or_never().is_none());
    drop(g2_a);
    drop(g2_b);
    let r1 = w1.await.expect("waiter 1 woken");
    let r2 = w2.await.expect("waiter 2 woken");
    assert_eq!(r1.memory_limit(), 8 << 20);
    assert_eq!(r2.memory_limit(), 8 << 20);
    drop((r1, r2));

    // Simultaneous pool + C change while old runtimes and a queued waiter are active:
    // 64 MiB/C=2 (a=32, b=32), w_grow queues, reconfigure to 48 MiB/C=4 (slot=12).
    pool.configure(64 << 20, 2);
    let old_a = enter_now(&pool).unwrap();
    let old_b = enter_now(&pool).unwrap();
    let mut w_grow = Box::pin(pool.enter(Duration::from_secs(1)));
    assert!((&mut w_grow).now_or_never().is_none());
    pool.configure(48 << 20, 4);
    assert!((&mut w_grow).now_or_never().is_none());
    drop(old_a);
    let new_1 = w_grow.await.expect("waiter woke with new 12 MiB slot");
    assert_eq!(new_1.memory_limit(), 12 << 20);
    assert_eq!(pool.in_flight_bytes(), 44 << 20);
    assert!(enter_now(&pool).is_none());
    drop(old_b);
    let new_2 = enter_now(&pool).unwrap();
    let new_3 = enter_now(&pool).unwrap();
    let new_4 = enter_now(&pool).unwrap();
    assert_eq!(pool.active_count(), 4);
    assert_eq!(pool.in_flight_bytes(), 48 << 20);
    assert!(enter_now(&pool).is_none());

    // Reconfigure (shrink then expand) before/around waiter registration wakes queued waiter.
    let mut w_expand = Box::pin(pool.enter(Duration::from_secs(1)));
    assert!((&mut w_expand).now_or_never().is_none());
    pool.configure(80 << 20, 5);
    let new_5 = w_expand.await.expect("configure immediately woke waiter");
    assert_eq!(new_5.memory_limit(), 16 << 20);
    drop((new_1, new_2, new_3, new_4, new_5));
    assert_eq!(pool.active_count(), 0);
    assert_eq!(pool.in_flight_bytes(), 0);
}

#[tokio::test]
async fn script_pool_checked_add_rejects_usize_max_overflow_and_cancel_head_advances_fifo() {
    let max_pool = ScriptPool::new(usize::MAX, 1);
    let p1 = enter_now(&max_pool).expect("single usize::MAX slot");
    assert_eq!(p1.memory_limit(), usize::MAX as u64);
    max_pool.configure(usize::MAX, 2);
    assert!(
        enter_now(&max_pool).is_none(),
        "used_bytes + slot_bytes overflow must be rejected instead of wrapping"
    );
    drop(p1);
    let a = enter_now(&max_pool).unwrap();
    let b = enter_now(&max_pool).unwrap();
    assert!(enter_now(&max_pool).is_none());
    drop((a, b));

    // Cancelling the head waiter must advance the FIFO queue to the second waiter cleanly.
    let pool = ScriptPool::new(16 << 20, 1);
    let held = enter_now(&pool).unwrap();
    let mut w1 = Box::pin(pool.enter(Duration::from_secs(5)));
    assert!((&mut w1).now_or_never().is_none());
    let mut w2 = Box::pin(pool.enter(Duration::from_secs(5)));
    assert!((&mut w2).now_or_never().is_none());
    drop(w1);
    drop(held);
    let p2 = tokio::time::timeout(Duration::from_secs(2), w2)
        .await
        .expect("second FIFO waiter woke after head cancelled")
        .expect("second FIFO waiter got permit");
    assert_eq!(p2.memory_limit(), 16 << 20);
    drop(p2);
    assert_eq!(pool.active_count(), 0);
    assert_eq!(pool.in_flight_bytes(), 0);
}
