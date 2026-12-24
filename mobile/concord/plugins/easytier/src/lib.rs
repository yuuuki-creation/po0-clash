//! `libconcord_easytier`: easytier-core behind the C ABI of `concord-easytier-abi`. Concord owns
//! every socket, lookup and file; this library runs the node and asks Concord for the rest.

mod core;
mod host;
mod instance;
mod log;
mod socket;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock, PoisonError, RwLock, RwLockWriteGuard};

use concord_easytier_abi as abi;

use crate::core::Core;
use crate::instance::Instance;

struct Running {
    core: Arc<Core>,
    instance: Instance,
}

fn table() -> &'static RwLock<HashMap<i64, Arc<Running>>> {
    static TABLE: OnceLock<RwLock<HashMap<i64, Arc<Running>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

#[allow(clippy::disallowed_methods, reason = "poisoning is recovered here")]
fn find(id: i64) -> Option<Arc<Running>> {
    let table = table().read().unwrap_or_else(PoisonError::into_inner);
    table.get(&id).cloned()
}

#[allow(clippy::disallowed_methods, reason = "poisoning is recovered here")]
fn table_mut() -> RwLockWriteGuard<'static, HashMap<i64, Arc<Running>>> {
    table().write().unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .thread_name("concord-easytier")
                .enable_all()
                .build()
                .map_err(|err| format!("the EasyTier runtime could not start: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[unsafe(no_mangle)]
pub extern "C" fn cet_abi_version() -> i32 {
    abi::ABI_VERSION
}

/// # Safety
///
/// The pointers are as [`abi::StartFn`] describes them: `toml` readable for `toml_len` bytes,
/// `instance_id` null or readable for 16, `callbacks` readable, `error` writable for `error_cap`
/// and `error_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cet_start(
    id: i64,
    toml: *const u8,
    toml_len: usize,
    instance_id: *const u8,
    callbacks: *const abi::Callbacks,
    error: *mut u8,
    error_cap: usize,
    error_len: *mut usize,
) -> i64 {
    let started = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
        // SAFETY: the caller's contract, above.
        let (toml, instance_id, callbacks) = unsafe {
            (
                std::slice::from_raw_parts(toml, toml_len),
                (!instance_id.is_null()).then(|| *instance_id.cast::<[u8; 16]>()),
                *callbacks,
            )
        };
        let toml =
            std::str::from_utf8(toml).map_err(|_| "the configuration is not UTF-8".to_string())?;
        let runtime = runtime()?;
        log::install(callbacks.log);
        let core = Core::new(id, callbacks);
        let uuid = instance_id.map(uuid::Uuid::from_bytes);
        let mut table = table_mut();
        match Instance::start(core.clone(), runtime.handle(), toml, uuid) {
            Ok(instance) => {
                table.insert(core.id(), Arc::new(Running { core, instance }));
                Ok(())
            }
            Err(why) => {
                drop(table);
                core.close();
                Err(why)
            }
        }
    }));
    let why = match started {
        Ok(Ok(())) => return abi::OK,
        Ok(Err(why)) => why,
        Err(_) => "the EasyTier library panicked while starting".to_string(),
    };
    let len = why.floor_char_boundary(error_cap);
    // SAFETY: `error` is writable for `error_cap` bytes and `len` is no more; `error_len` is
    // writable.
    unsafe {
        std::ptr::copy_nonoverlapping(why.as_ptr(), error, len);
        *error_len = len;
    }
    abi::FAILED
}

#[unsafe(no_mangle)]
pub extern "C" fn cet_stop(id: i64) -> i64 {
    let stopped = catch_unwind(|| {
        let Some(running) = find(id) else {
            return abi::CLOSED;
        };
        running.instance.stop();
        running.core.close();
        let removed = table_mut().remove(&id);
        // easytier-core's guards spawn on the runtime as they drop.
        let _context = runtime().ok().map(|runtime| runtime.enter());
        drop((removed, running));
        abi::OK
    });
    stopped.unwrap_or(abi::FAILED)
}

/// # Safety
///
/// `packets` and `lens` each hold `count` entries, and entry `i` describes `lens[i]` readable
/// bytes at `packets[i]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cet_send(
    id: i64,
    packets: *const *const u8,
    lens: *const usize,
    count: usize,
) -> i64 {
    catch_unwind(|| {
        let Some(running) = find(id) else {
            return abi::CLOSED;
        };
        if count == 0 {
            return 0;
        }
        // SAFETY: the caller's contract, above.
        let (packets, lens) = unsafe {
            (
                std::slice::from_raw_parts(packets, count),
                std::slice::from_raw_parts(lens, count),
            )
        };
        running
            .instance
            .input
            .offer(packets.iter().zip(lens).map(|(data, len)| {
                // SAFETY: the caller's contract, above.
                unsafe { std::slice::from_raw_parts(*data, *len) }
            }))
    })
    .unwrap_or(abi::FAILED)
}

#[unsafe(no_mangle)]
pub extern "C" fn cet_ready(id: i64, handle: i64, direction: i32) {
    let _ = catch_unwind(|| {
        if let Some(running) = find(id) {
            running.core.ready(handle, direction);
        }
    });
}

/// # Safety
///
/// `data` is readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cet_dns_answer(
    id: i64,
    request: i64,
    data: *const u8,
    len: usize,
    failed: i32,
) {
    let _ = catch_unwind(|| {
        let Some(running) = find(id) else {
            return;
        };
        let bytes = if len == 0 {
            &[][..]
        } else {
            // SAFETY: the caller's contract, above.
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        let text =
            String::from_utf8(bytes.to_vec()).map_err(|_| "the answer is not UTF-8".to_string());
        let answer = match text {
            Ok(why) if failed != 0 => Err(why),
            other => other,
        };
        running.core.answer(request, answer);
    });
}

const _: abi::AbiVersionFn = cet_abi_version;
const _: abi::StartFn = cet_start;
const _: abi::StopFn = cet_stop;
const _: abi::SendFn = cet_send;
const _: abi::ReadyFn = cet_ready;
const _: abi::DnsAnswerFn = cet_dns_answer;
