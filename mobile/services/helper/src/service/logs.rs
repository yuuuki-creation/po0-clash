use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, MutexGuard};

const LOG_CAPACITY: usize = 100;

static LOGS: LazyLock<Mutex<VecDeque<String>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(LOG_CAPACITY)));

pub(super) fn lock_surviving_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn log_message(message: String) {
    let mut log_buffer = lock_surviving_poison(&LOGS);
    while log_buffer.len() >= LOG_CAPACITY {
        log_buffer.pop_front();
    }
    log_buffer.push_back(message);
}

pub(super) fn snapshot_logs() -> String {
    let log_buffer = lock_surviving_poison(&LOGS);
    log_buffer
        .iter()
        .cloned()
        .collect::<Vec<String>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_lock_still_hands_out_the_guarded_value() {
        let mutex = Mutex::new(7);
        let _ = std::panic::catch_unwind(|| {
            let _guard = mutex.lock().unwrap();
            panic!("poison the lock");
        });

        assert!(mutex.lock().is_err());
        assert_eq!(*lock_surviving_poison(&mutex), 7);
    }

    #[test]
    fn logging_survives_a_panic_that_poisoned_the_log_buffer() {
        let _ = std::panic::catch_unwind(|| {
            let _guard = LOGS.lock().unwrap();
            panic!("poison the log buffer");
        });

        log_message("helper still logs after poisoning".to_string());

        assert!(lock_surviving_poison(&LOGS)
            .iter()
            .any(|entry| entry == "helper still logs after poisoning"));
    }
}
