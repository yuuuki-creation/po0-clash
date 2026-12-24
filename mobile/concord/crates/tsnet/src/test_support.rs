use std::ffi::{c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use concord_common::sync::lock;

use crate::rx_ring::{RawRxLayout, RawRxRing};
use crate::{
    ABI_VERSION, Callbacks, IO_READ, IO_WRITE, LIBRARY_NAME, Library, LoadError, Waker,
    kept_on_error,
};

/// Callbacks for an in-process stub `Library` that exercises real `Node::start` / `Node::drop`
/// (`cts_start`, `cts_rx_ring_acquire`, `cts_rx_ring_release`, `cts_stop`) without loading Go.
pub struct StubFfiHooks {
    pub on_start: Arc<dyn Fn(i64) + Send + Sync>,
    pub on_stop: Arc<dyn Fn(i64) + Send + Sync>,
}

static STUB_HOOKS: OnceLock<Mutex<Option<StubFfiHooks>>> = OnceLock::new();
static NEXT_STUB_HANDLE: AtomicI64 = AtomicI64::new(1);

fn hooks_slot() -> &'static Mutex<Option<StubFfiHooks>> {
    STUB_HOOKS.get_or_init(|| Mutex::new(None))
}

unsafe extern "C" fn stub_abi() -> i32 {
    ABI_VERSION
}

unsafe extern "C" fn stub_layout(out: *mut RawRxLayout) {
    // SAFETY: caller provides a valid writable `RawRxLayout` pointer.
    unsafe {
        *out = RawRxLayout::expected();
    }
}

unsafe extern "C" fn stub_start(
    _: *const c_char,
    _: usize,
    _: *const Callbacks,
    _: *mut c_char,
    _: *mut usize,
) -> i64 {
    let handle = NEXT_STUB_HANDLE.fetch_add(1, Ordering::SeqCst);
    let cb = lock(hooks_slot()).as_ref().map(|h| h.on_start.clone());
    if let Some(cb) = cb {
        cb(handle);
    }
    handle
}

unsafe extern "C" fn stub_acquire(_: i64) -> *mut RawRxRing {
    // SAFETY: all fields of `RawRxRing` are integers/atomics/raw pointers and valid when zeroed.
    let ring: RawRxRing = unsafe { std::mem::zeroed() };
    Box::into_raw(Box::new(ring))
}

unsafe extern "C" fn stub_release(ptr: *mut RawRxRing) {
    if !ptr.is_null() {
        // SAFETY: `ptr` came from `Box::into_raw` in `stub_acquire`.
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
}

unsafe extern "C" fn stub_space(_: i64) {}

unsafe extern "C" fn stub_send(
    _: i64,
    _: *const *const u8,
    _: *const usize,
    _: *const u16,
    _: usize,
) -> usize {
    0
}

unsafe extern "C" fn stub_query(_: i64, _: u64, _: *const u8, _: usize) -> i32 {
    0
}

unsafe extern "C" fn stub_control(_: i64, _: u64, _: *const c_char, _: usize) -> i32 {
    0
}

unsafe extern "C" fn stub_peerapi(
    _: i64,
    _: i64,
    _: *const c_char,
    _: usize,
    _: *const c_char,
    _: usize,
) -> i32 {
    -1
}

unsafe extern "C" fn stub_link(_: i64) {}

/// What `test_waker`'s conns were woken for, as `IO_READ`/`IO_WRITE` bits not yet taken.
static WOKEN: Mutex<Vec<(i64, i32)>> = Mutex::new(Vec::new());
static WOKEN_CHANGED: Condvar = Condvar::new();

unsafe extern "C" fn record_ready(conn: i64, dir: i32) {
    lock(&WOKEN).push((conn, dir));
    WOKEN_CHANGED.notify_all();
}

/// A `Waker` for `conn` as the library's would be, whose wakes `take_wakes` and `wait_wake`
/// report. Conn ids are unique in the process, so tests running at once do not see each other's.
pub fn test_waker(conn: i64) -> Waker {
    Waker::new(record_ready, conn)
}

/// The directions `conn` was woken for since last asked, as (read, write).
pub fn take_wakes(conn: i64) -> (bool, bool) {
    let mut woken = lock(&WOKEN);
    let mut dir = 0;
    woken.retain(|&(c, d)| {
        if c == conn {
            dir |= d;
        }
        c != conn
    });
    (dir & IO_READ != 0, dir & IO_WRITE != 0)
}

/// Waits up to `limit` for `conn` to be woken, as the library's caller would, and takes it.
pub fn wait_wake(conn: i64, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    let mut woken = lock(&WOKEN);
    loop {
        if woken.iter().any(|&(c, _)| c == conn) {
            woken.retain(|&(c, _)| c != conn);
            return true;
        }
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return false;
        };
        woken = WOKEN_CHANGED
            .wait_timeout(woken, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

unsafe extern "C" fn stub_stop(handle: i64) {
    let cb = lock(hooks_slot()).as_ref().map(|h| h.on_stop.clone());
    if let Some(cb) = cb {
        cb(handle);
    }
}

/// Installs `hooks` on a process-static stub `Library` for tests exercising real `Node::start`
/// and `Node::drop` across FFI boundaries.
pub fn install_stub_library(hooks: StubFfiHooks) -> Result<&'static Library, LoadError> {
    static LIB: OnceLock<&'static Library> = OnceLock::new();
    *lock(hooks_slot()) = Some(hooks);
    if let Some(lib) = LIB.get() {
        return Ok(*lib);
    }
    let bound = Library::bind_with(|name| match name {
        "cts_abi_version" => Ok(stub_abi as *const c_void),
        "cts_rx_ring_layout" => Ok(stub_layout as *const c_void),
        "cts_start" => Ok(stub_start as *const c_void),
        "cts_rx_ring_acquire" => Ok(stub_acquire as *const c_void),
        "cts_rx_ring_release" => Ok(stub_release as *const c_void),
        "cts_rx_space" => Ok(stub_space as *const c_void),
        "cts_send" => Ok(stub_send as *const c_void),
        "cts_query_dns" => Ok(stub_query as *const c_void),
        "cts_control" => Ok(stub_control as *const c_void),
        "cts_serve_peerapi" => Ok(stub_peerapi as *const c_void),
        "cts_link_changed" => Ok(stub_link as *const c_void),
        "cts_stop" => Ok(stub_stop as *const c_void),
        "cts_conn_ready" => Ok(record_ready as *const c_void),
        other => Err(LoadError::Symbol {
            name: LIBRARY_NAME.to_string(),
            symbol: other,
            cause: "unexpected symbol".to_string(),
        }),
    })?;
    let leaked: &'static Library = Box::leak(Box::new(bound.with_optional_lib(None)));
    Ok(*LIB.get_or_init(|| leaked))
}

pub fn clear_stub_library_hooks() {
    *lock(hooks_slot()) = None;
}

impl Library {
    /// Loads a freshly built test library without touching the process-wide `LOADED` singleton.
    ///
    /// # Safety
    /// `path` must point to a trusted `concord_tsnet` shared library freshly built from this
    /// repository's `crates/tsnet/go` (for example in an exclusive temporary directory) whose
    /// exported C symbols match `crates/tsnet/go/cts.h` for `ABI_VERSION`. Dynamic library
    /// loading executes native initializers before symbol lookup, and `Library::bind` verifies
    /// only `cts_abi_version` and the RX ring layout (`cts_rx_ring_layout`), not full C function
    /// signatures.
    pub unsafe fn load_test(path: &Path) -> Result<&'static Library, LoadError> {
        // SAFETY: caller upholds the trusted-artifact and `cts.h` ABI contract above; the
        // library handle is leaked so the Go runtime is never unloaded.
        let raw = unsafe { libloading::Library::new(path) }
            .map_err(|err| LoadError::Stage(err.to_string()))?;
        let (bound, raw) = kept_on_error(raw, Library::bind)?;
        Ok(Box::leak(Box::new(bound.into_library(raw.into()))))
    }

    /// Compiles `crates/tsnet/go` with `ctstest` and the shipped `omit-tags.txt` into an
    /// exclusive `tempfile::TempDir` and loads it once per process without touching the
    /// production `LOADED` singleton.
    pub fn build_and_load_ctstest() -> Result<&'static Library, &'static LoadError> {
        static CTSTEST: OnceLock<Result<&'static Library, LoadError>> = OnceLock::new();
        CTSTEST
            .get_or_init(|| {
                let go_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("go");
                let name = if cfg!(target_os = "macos") {
                    "libconcord_tsnet_ctstest.dylib"
                } else if cfg!(windows) {
                    "concord_tsnet_ctstest.dll"
                } else {
                    "libconcord_tsnet_ctstest.so"
                };
                let out_dir = tempfile::Builder::new()
                    .prefix("concord-tsnet-ctstest-")
                    .tempdir()
                    .map_err(|err| LoadError::Stage(format!("exclusive temp dir: {err}")))?;
                let out_path = out_dir.path().join(name);
                let out_str = out_path
                    .to_str()
                    .ok_or_else(|| LoadError::Stage("non-UTF-8 temp path".to_string()))?;
                let omit = std::fs::read_to_string(go_dir.join("omit-tags.txt"))
                    .map_err(|err| LoadError::Stage(format!("omit-tags.txt: {err}")))?;
                let tags = std::iter::once("ctstest")
                    .chain(omit.split_whitespace())
                    .collect::<Vec<_>>()
                    .join(" ");
                let output = std::process::Command::new("go")
                    .current_dir(&go_dir)
                    .env("CGO_ENABLED", "1")
                    .env("GOTOOLCHAIN", "local")
                    .args([
                        "build",
                        "-buildmode=c-shared",
                        "-tags",
                        &tags,
                        "-o",
                        out_str,
                        ".",
                    ])
                    .output()
                    .map_err(|err| LoadError::Stage(format!("failed to invoke `go`: {err}")))?;
                if !output.status.success() {
                    return Err(LoadError::Stage(format!(
                        "go build -buildmode=c-shared -tags ctstest failed:\nstdout: {}\nstderr: {}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr),
                    )));
                }
                // SAFETY: `out_path` lies inside an exclusive `tempfile::TempDir` we just created,
                // and was freshly compiled from this crate's `go/` package matching `go/cts.h`.
                let lib = unsafe { Library::load_test(&out_path) }?;
                #[cfg(not(unix))]
                let _ = out_dir.keep();
                Ok(lib)
            })
            .as_ref()
            .copied()
    }
}
