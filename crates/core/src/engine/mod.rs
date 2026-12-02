mod controller;
#[cfg(target_os = "android")]
mod inproc;
mod monitor;
#[cfg(not(target_os = "android"))]
mod process;
pub mod sysdns;
pub mod sysproxy;

use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub use controller::{Controller, Endpoint};
pub use monitor::Monitor;

use crate::config::DirectListener;
use crate::error::{CoreError, Result};
use crate::logfile::LogFile;
use crate::model::{EngineState, Platform, RouteMode};
use crate::options::DEFAULT_MIXED_PORT;
use crate::util::{self, random_id, random_secret};

const READY_TIMEOUT: Duration = Duration::from_secs(45);
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fresh per start: the controller secret and the po0-direct login never outlive a session.
pub struct Runtime {
    pub home: PathBuf,
    pub controller: Controller,
    pub direct: DirectListener,
    pub mixed_port: u16,
    pub route_mode: RouteMode,
    pub tun_fd: Option<i32>,
}

fn free_port() -> io::Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

pub fn mixed_port(preferred: u16) -> u16 {
    if preferred == 0 {
        DEFAULT_MIXED_PORT
    } else {
        preferred
    }
}

fn socket_path(run_dir: &Path) -> PathBuf {
    let path = run_dir.join("ctl.sock");
    // sun_path holds 104 bytes on macOS.
    if path.as_os_str().len() < 100 {
        return path;
    }
    #[cfg(unix)]
    {
        PathBuf::from(format!("/tmp/po0clash-{}.sock", unsafe { libc::getuid() }))
    }
    #[cfg(not(unix))]
    {
        path
    }
}

impl Runtime {
    pub fn new(
        platform: Platform,
        run_dir: &Path,
        home: PathBuf,
        route_mode: RouteMode,
        tun_fd: Option<i32>,
        preferred_port: u16,
    ) -> io::Result<Self> {
        fs::create_dir_all(run_dir)?;
        fs::create_dir_all(&home)?;
        let endpoint = match platform {
            Platform::Windows => Endpoint::Pipe(format!(r"\\.\pipe\po0clash-{}", random_id())),
            Platform::MacOs | Platform::Android => Endpoint::Unix(socket_path(run_dir)),
        };
        let mixed_port = mixed_port(preferred_port);
        let port_check = TcpListener::bind(("127.0.0.1", mixed_port)).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("mixed proxy port {mixed_port}: {error}"),
            )
        })?;
        let direct_port = free_port()?;
        drop(port_check);
        Ok(Self {
            home,
            controller: Controller::new(endpoint, random_secret(32)),
            direct: DirectListener {
                port: direct_port,
                username: random_secret(12),
                password: random_secret(24),
            },
            mixed_port,
            route_mode,
            tun_fd,
        })
    }

    pub fn proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.mixed_port)
    }

    pub fn config(&self) -> PathBuf {
        self.home.join("config.yaml")
    }
}

pub enum Runner {
    #[cfg(not(target_os = "android"))]
    Process(process::Process),
    #[cfg(target_os = "android")]
    InProcess,
    #[cfg(test)]
    Controlled(Arc<AtomicBool>),
}

impl Runner {
    pub fn exited(&self) -> Option<String> {
        match self {
            #[cfg(not(target_os = "android"))]
            Self::Process(process) => process.exited(),
            #[cfg(target_os = "android")]
            Self::InProcess => None,
            #[cfg(test)]
            Self::Controlled(_) => None,
        }
    }

    pub fn stop(&self) -> Result<()> {
        match self {
            #[cfg(not(target_os = "android"))]
            Self::Process(process) => process.stop().map_err(|error| {
                CoreError::Engine(format!("cannot confirm the engine stopped: {error}"))
            }),
            #[cfg(target_os = "android")]
            Self::InProcess => {
                inproc::stop();
                Ok(())
            }
            #[cfg(test)]
            Self::Controlled(confirmed) => {
                if confirmed.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(CoreError::Engine("engine exit is unconfirmed".into()))
                }
            }
        }
    }

    /// Ends the engine the way a crash would; an engine inside the app process cannot be killed alone.
    pub fn kill(&self) -> Result<bool> {
        match self {
            #[cfg(not(target_os = "android"))]
            Self::Process(process) => {
                process.kill()?;
                Ok(true)
            }
            #[cfg(target_os = "android")]
            Self::InProcess => Ok(false),
            #[cfg(test)]
            Self::Controlled(_) => self.stop().map(|()| true),
        }
    }

    fn pid(&self) -> Option<u32> {
        match self {
            #[cfg(not(target_os = "android"))]
            Self::Process(process) => Some(process.id()),
            #[cfg(target_os = "android")]
            Self::InProcess => None,
            #[cfg(test)]
            Self::Controlled(_) => None,
        }
    }
}

/// mihomo serves its controller before the providers load, so a process gets the config later by a blocking PUT.
pub fn launch(
    binary: Option<&Path>,
    runtime: &Runtime,
    rendered: &str,
    log: &Arc<LogFile>,
) -> Result<Runner> {
    let config = runtime.config();
    #[cfg(target_os = "android")]
    {
        let _ = binary;
        util::write_atomic(&config, rendered.as_bytes())?;
        inproc::start(&runtime.home, &config, log.path()).map_err(CoreError::Engine)?;
        Ok(Runner::InProcess)
    }
    #[cfg(not(target_os = "android"))]
    {
        let binary =
            binary.ok_or_else(|| CoreError::Engine("the mihomo binary is not set".into()))?;
        util::write_atomic(&config, crate::config::bootstrap(rendered)?.as_bytes())?;
        process::Process::spawn(binary, &runtime.home, &config, log)
            .map(Runner::Process)
            .map_err(|error| CoreError::Engine(format!("cannot start mihomo: {error}")))
    }
}

pub fn load(controller: &Controller, config: &Path, rendered: &str) -> Result<()> {
    util::write_atomic(config, rendered.as_bytes())?;
    let body = serde_json::json!({ "path": config.to_string_lossy() });
    controller.json_within("PUT", "/configs?force=true", Some(&body), LOAD_TIMEOUT)?;
    Ok(())
}

pub fn last_lines(log: &LogFile, count: usize) -> String {
    let text = log.read_all();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..]
        .iter()
        .map(|line| util::snippet(line))
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn wait_ready(session: &Session, rendered: &str, log: &LogFile) -> Result<()> {
    let exited = |status: String| {
        CoreError::Engine(format!("mihomo exited ({status}): {}", last_lines(log, 3)))
    };
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Some(status) = session.runner.exited() {
            return Err(exited(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CoreError::Engine(format!(
                "mihomo did not come up: {}",
                last_lines(log, 3)
            )));
        }
        if session
            .controller()
            .json_within("GET", "/version", None, remaining)
            .is_ok()
        {
            break;
        }
        thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100)),
        );
    }
    if cfg!(target_os = "android") {
        return Ok(());
    }
    load(session.controller(), &session.runtime.config(), rendered)
        .map_err(|error| session.runner.exited().map_or(error, exited))
}

pub struct Session {
    pub runtime: Runtime,
    pub runner: Runner,
    stopped: Arc<AtomicBool>,
    pub system_proxy: AtomicBool,
    pub system_dns: Mutex<Option<sysdns::Saved>>,
    pub current_node: Mutex<Option<String>>,
    pub generation: u64,
}

impl Session {
    pub fn new(runtime: Runtime, runner: Runner, generation: u64) -> Self {
        Self {
            runtime,
            runner,
            stopped: Arc::default(),
            system_proxy: AtomicBool::new(false),
            system_dns: Mutex::new(None),
            current_node: Mutex::new(None),
            generation,
        }
    }

    pub fn controller(&self) -> &Controller {
        &self.runtime.controller
    }

    pub fn watch(&self, monitor: &Arc<Monitor>) {
        monitor.watch(&self.runtime.controller, &self.stopped);
    }

    pub fn poll(&self, monitor: &Monitor) -> Result<()> {
        monitor.poll(&self.runtime.controller, &self.stopped)
    }

    pub fn current_node(&self) -> Option<String> {
        lock(&self.current_node).clone()
    }

    pub fn set_current_node(&self, node: Option<String>) {
        *lock(&self.current_node) = node;
    }

    /// Everything but the runner's own shutdown, which differs between a stop and a crash.
    pub fn release(&self, run_dir: &Path) {
        self.stopped.store(true, Ordering::SeqCst);
        if self.system_proxy.swap(false, Ordering::SeqCst) {
            sysproxy::clear(self.runtime.mixed_port);
        }
        if let Some(saved) = lock(&self.system_dns).take() {
            sysdns::restore(&saved);
        }
        clear_record(run_dir);
    }
}

#[derive(Default)]
pub struct Engine {
    pub ops: Mutex<()>,
    pub monitor: Arc<Monitor>,
    state: Mutex<EngineState>,
    session: Mutex<Option<Arc<Session>>>,
    generation: AtomicU64,
}

impl Engine {
    pub fn state(&self) -> EngineState {
        lock(&self.state).clone()
    }

    pub fn set_state(&self, state: EngineState) {
        *lock(&self.state) = state;
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        lock(&self.session).clone()
    }

    pub fn install(&self, session: Arc<Session>) {
        *lock(&self.session) = Some(session);
    }

    pub fn take(&self) -> Option<Arc<Session>> {
        self.monitor.reset();
        lock(&self.session).take()
    }

    pub fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// Written while mihomo runs, so the next launch can undo what a crashed app left behind.
#[derive(Serialize, Deserialize)]
struct Record {
    pid: Option<u32>,
    endpoint: String,
    mixed_port: u16,
    system_proxy: bool,
    #[serde(default)]
    system_dns: Option<sysdns::Saved>,
}

fn record_path(run_dir: &Path) -> PathBuf {
    run_dir.join("session.json")
}

pub fn save_record(run_dir: &Path, session: &Session) {
    let record = Record {
        pid: session.runner.pid(),
        endpoint: session.runtime.controller.endpoint.describe(),
        mixed_port: session.runtime.mixed_port,
        system_proxy: session.system_proxy.load(Ordering::SeqCst),
        system_dns: lock(&session.system_dns).clone(),
    };
    if let Ok(json) = serde_json::to_vec(&record) {
        let _ = util::write_atomic(&record_path(run_dir), &json);
    }
}

pub fn clear_record(run_dir: &Path) {
    let _ = fs::remove_file(record_path(run_dir));
}

pub fn recover(run_dir: &Path) -> Result<()> {
    let Some(record) = fs::read(record_path(run_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
    else {
        return Ok(());
    };
    #[cfg(not(target_os = "android"))]
    if let Some(pid) = record.pid {
        let probe = Controller::new(Endpoint::parse(&record.endpoint), String::new());
        if controller_is_present(&probe, Duration::from_secs(1))? {
            process::kill_stale(pid);
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(CoreError::Engine(
                        "the previous engine is still running".into(),
                    ));
                }
                if !controller_is_present(&probe, remaining.min(Duration::from_millis(250)))? {
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(50)));
            }
        }
    }
    if record.system_proxy && sysproxy::points_at(record.mixed_port) {
        sysproxy::clear(record.mixed_port);
    }
    if let Some(saved) = &record.system_dns {
        sysdns::restore(saved);
    }
    clear_record(run_dir);
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn controller_is_present(controller: &Controller, timeout: Duration) -> Result<bool> {
    match controller.request_within("GET", "/version", None, timeout) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(CoreError::Engine(format!(
            "cannot check the previous engine: {error}"
        ))),
    }
}

pub fn is_privileged(binary: &Path) -> bool {
    #[cfg(target_os = "macos")]
    if process::is_tun_runner(binary) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(binary).is_ok_and(|meta| meta.uid() == 0 && meta.mode() & 0o4000 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = binary;
        false
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn recovery_keeps_the_record_until_the_old_controller_is_gone() {
        let dir = std::env::temp_dir().join(format!("po0-recovery-{}", random_id()));
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("ctl.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop_server = stopped.clone();
        let server = thread::spawn(move || {
            while !stop_server.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if let Err(error) = stream.set_read_timeout(Some(Duration::from_secs(1))) {
                            assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
                        }
                        let _ = stream.read(&mut [0; 4096]);
                        let _ = stream
                            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        let record = Record {
            pid: Some(u32::MAX),
            endpoint: socket.to_string_lossy().into_owned(),
            mixed_port: 1,
            system_proxy: false,
            system_dns: None,
        };
        let saved = serde_json::to_vec(&record).unwrap();
        fs::write(record_path(&dir), &saved).unwrap();
        assert!(recover(&dir).is_err());
        assert_eq!(fs::read(record_path(&dir)).unwrap(), saved);
        stopped.store(true, Ordering::SeqCst);
        server.join().unwrap();
        recover(&dir).unwrap();
        assert!(!record_path(&dir).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
