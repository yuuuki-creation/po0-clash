use crate::service::logs::{lock_surviving_poison, log_message};
use crate::service::protocol::StopDecision;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Error, Read, Write};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
#[cfg(windows)]
use std::os::windows::process::{ChildExt, CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{ResumeThread, CREATE_SUSPENDED};

pub(super) const EXPECTED_CORE_SHA256: &str = env!("CORE_SHA256");
const CORE_EXIT_TIMEOUT: Duration = Duration::from_millis(1500);
const CORE_GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(3000);
const CORE_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(super) static MANAGED_CORE: Mutex<CoreManager> = Mutex::new(CoreManager::new());

pub(super) struct CoreManager<P = Child, J = CoreJob> {
    shutting_down: bool,
    slot: Option<ManagedCore<P, J>>,
}

impl<P, J> CoreManager<P, J> {
    pub(super) const fn new() -> Self {
        Self {
            shutting_down: false,
            slot: None,
        }
    }
}

/// The process a [`ManagedCore`] owns; tests stand in one whose exit they hold.
pub(super) trait CoreProcess {
    fn id(&self) -> u32;
    fn try_wait(&mut self) -> Result<Option<ExitStatus>, Error>;
    fn kill(&mut self) -> Result<(), Error>;
    fn request_exit(&mut self) -> bool;
}

impl CoreProcess for Child {
    fn id(&self) -> u32 {
        Child::id(self)
    }

    fn try_wait(&mut self) -> Result<Option<ExitStatus>, Error> {
        Child::try_wait(self)
    }

    fn kill(&mut self) -> Result<(), Error> {
        Child::kill(self)
    }

    /// Only the TUN device dies with the process; SIGTERM lets the Core remove
    /// the policy routes sing-tun installed for it.
    #[cfg(target_os = "linux")]
    fn request_exit(&mut self) -> bool {
        // SAFETY: the child is unreaped, so its pid cannot have been recycled.
        unsafe { libc::kill(self.id() as libc::pid_t, libc::SIGTERM) == 0 }
    }

    #[cfg(not(target_os = "linux"))]
    fn request_exit(&mut self) -> bool {
        false
    }
}

pub(super) struct ManagedCore<P = Child, J = CoreJob> {
    pub(super) session_id: String,
    pub(super) child: P,
    _job: Option<J>,
}

#[derive(Debug)]
pub(super) enum StartFailure {
    Release(Error),
    Verification(Error),
    Launch(Error),
    Confine(Error),
}

fn retire_core<P: CoreProcess, J>(slot: &mut Option<ManagedCore<P, J>>) -> Result<(), Error> {
    if let Some(core) = slot {
        core.terminate()?;
        *slot = None;
    }
    Ok(())
}

pub(super) fn start_managed_core<P: CoreProcess, J, V>(
    manager: &Mutex<CoreManager<P, J>>,
    session_id: String,
    verify: impl FnOnce() -> Result<V, Error>,
    spawn: impl FnOnce(V) -> Result<P, Error>,
    bind: impl FnOnce(&mut P) -> Result<J, Error>,
    watch: impl FnOnce(&mut P) -> Result<(), Error>,
    deliver: impl FnOnce(&mut P) -> Result<(), Error>,
) -> Result<u32, StartFailure> {
    let mut guard = lock_surviving_poison(manager);
    if guard.shutting_down {
        return Err(StartFailure::Release(Error::other(
            "Helper is shutting down",
        )));
    }
    retire_core(&mut guard.slot).map_err(StartFailure::Release)?;
    let verified = verify().map_err(StartFailure::Verification)?;
    let child = spawn(verified).map_err(StartFailure::Launch)?;

    let core = guard.slot.insert(ManagedCore {
        session_id,
        child,
        _job: None,
    });
    match prepare_core_with(&mut core.child, bind, watch, deliver) {
        Ok(job) => {
            core._job = Some(job);
            Ok(core.child.id())
        }
        Err(error) => {
            let _ = retire_core(&mut guard.slot);
            Err(StartFailure::Confine(error))
        }
    }
}

pub(super) fn stop_managed_core<P: CoreProcess, J>(
    manager: &Mutex<CoreManager<P, J>>,
    session_id: &str,
) -> Result<StopDecision, Error> {
    let mut guard = lock_surviving_poison(manager);
    match &guard.slot {
        None => Ok(StopDecision::NotRunning),
        Some(core) if core.session_id != session_id => Ok(StopDecision::SessionMismatch),
        Some(_) => {
            retire_core(&mut guard.slot)?;
            Ok(StopDecision::Stop)
        }
    }
}

impl<P: CoreProcess, J> ManagedCore<P, J> {
    fn terminate(&mut self) -> Result<(), Error> {
        if self.child.request_exit() && self.wait_for_exit(CORE_GRACEFUL_EXIT_TIMEOUT)? {
            return Ok(());
        }
        let _ = self.child.kill();
        if self.wait_for_exit(CORE_EXIT_TIMEOUT)? {
            return Ok(());
        }
        Err(Error::other("Core did not exit after termination"))
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> Result<bool, Error> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.child.try_wait()?.is_some() {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            thread::sleep(CORE_EXIT_POLL_INTERVAL);
        }
    }
}

/// Unix needs nothing bound: the Helper's own service takes the Core down.
#[cfg(not(windows))]
pub(super) struct CoreJob;

#[cfg(not(windows))]
impl CoreJob {
    pub(super) fn bind(_: &Child) -> Result<Self, Error> {
        Ok(Self)
    }
}

/// Windows has no cgroup to take the Core down with a crashed Helper, so the
/// Core lives in a job that the kernel kills when the Helper's handle closes.
#[cfg(windows)]
pub(super) struct CoreJob(HANDLE);

// SAFETY: Windows kernel job handles are process-wide and safe to close from any thread.
#[cfg(windows)]
unsafe impl Send for CoreJob {}

#[cfg(windows)]
impl CoreJob {
    /// The child must start suspended. Success means it resumed only after joining this job.
    pub(super) fn bind(child: &Child) -> Result<Self, Error> {
        Self::bind_handles(child.as_raw_handle(), child.main_thread_handle())
    }

    fn bind_handles(process: HANDLE, main_thread: BorrowedHandle<'_>) -> Result<Self, Error> {
        // SAFETY: the process and main thread handles are borrowed from `child`.
        // Drop closes the job handle.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(Error::last_os_error());
            }
            let job = Self(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(Error::last_os_error());
            }
            if AssignProcessToJobObject(job.0, process) == 0 {
                return Err(Error::last_os_error());
            }
            match ResumeThread(main_thread.as_raw_handle()) {
                1 => Ok(job),
                u32::MAX => Err(Error::last_os_error()),
                count => Err(Error::other(format!(
                    "unexpected Core suspend count: {count}"
                ))),
            }
        }
    }
}

#[cfg(windows)]
impl Drop for CoreJob {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) struct VerifiedCore {
    path: PathBuf,
    directory: PathBuf,
    _handle: File,
}

impl VerifiedCore {
    pub(super) fn open() -> Result<Self, Error> {
        let path = core_path()?;
        let directory = path
            .parent()
            .ok_or_else(|| Error::other("Core executable has no parent directory"))?
            .to_path_buf();
        let handle = open_verified_core(&path, EXPECTED_CORE_SHA256)?;
        Ok(Self {
            path,
            directory,
            _handle: handle,
        })
    }

    pub(super) fn spawn(&self, address: &str) -> Result<Child, Error> {
        let mut command = Command::new(&self.path);
        command
            .current_dir(&self.directory)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .arg(address);
        #[cfg(target_os = "linux")]
        adopt_core_owner(&mut command)?;
        #[cfg(all(feature = "windows-service", target_os = "windows"))]
        home_owner::apply_home_owner_sid(&mut command, super::windows::core_owner_sid()?)?;
        spawn_core(&mut command)
    }
}

fn spawn_core(command: &mut Command) -> Result<Child, Error> {
    #[cfg(windows)]
    command.creation_flags(CREATE_SUSPENDED);
    command.spawn()
}

fn prepare_core_with<P, J>(
    child: &mut P,
    bind: impl FnOnce(&mut P) -> Result<J, Error>,
    watch: impl FnOnce(&mut P) -> Result<(), Error>,
    deliver: impl FnOnce(&mut P) -> Result<(), Error>,
) -> Result<J, Error> {
    let job = bind(child)?;
    watch(child)?;
    deliver(child)?;
    Ok(job)
}

pub(super) fn watch_output(child: &mut Child) -> Result<(), Error> {
    let Some(stderr) = child.stderr.take() else {
        return Ok(());
    };
    let pid = child.id();
    thread::Builder::new()
        .name("core-output".to_string())
        .spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(output) => log_message(output),
                    Err(_) => break,
                }
            }
            reap_exited_core(pid);
        })?;
    Ok(())
}

/// The session ID is the Core's IPC token: one line on its standard input, which
/// is then closed, so it never appears in the argument list or the environment.
pub(super) fn hand_over_session(child: &mut Child, session_id: &str) -> Result<(), Error> {
    let Some(mut stdin) = child.stdin.take() else {
        return Err(Error::other("Core has no standard input"));
    };
    writeln!(stdin, "{session_id}")
}

/// The Core hands files back to its real UID only when that differs from its
/// effective one, so the child needs a setuid Core's split credentials.
#[cfg(target_os = "linux")]
fn adopt_core_owner(command: &mut Command) -> Result<(), Error> {
    use std::os::unix::process::CommandExt;

    let (uid, gid) = super::linux::core_owner()?;
    // SAFETY: async-signal-safe calls touching only this child, before exec.
    unsafe {
        command.pre_exec(move || {
            if libc::setresgid(gid, 0, 0) != 0 || libc::setresuid(uid, 0, 0) != 0 {
                return Err(Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// LocalSystem has no real/effective UID split, so the elevated Windows Core
/// reads the owning user's SID from this variable when checking home ownership.
#[cfg(any(all(feature = "windows-service", target_os = "windows"), test))]
mod home_owner {
    use std::io::Error;
    use std::process::Command;

    pub(super) const HOME_OWNER_SID_ENV: &str = "CONCORD_HOME_OWNER_SID";

    pub(super) fn apply_home_owner_sid(
        command: &mut Command,
        owner_sid: &str,
    ) -> Result<(), Error> {
        if !crate::service::owner::is_valid_owner_sid(owner_sid) {
            return Err(Error::other("Core owner SID is invalid or disallowed"));
        }
        command.env(HOME_OWNER_SID_ENV, owner_sid);
        Ok(())
    }
}

fn core_path() -> Result<PathBuf, Error> {
    let helper_path = std::env::current_exe()?;
    let directory = helper_path
        .parent()
        .ok_or_else(|| Error::other("helper executable has no parent directory"))?;
    Ok(directory.join(env!("CORE_NAME")))
}

fn open_core(path: &Path) -> Result<File, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.share_mode(FILE_SHARE_READ);
    options.open(path)
}

fn sha256_file(file: &mut File) -> Result<String, Error> {
    let mut hasher = Sha256::new();
    let mut buffer = [0; 4096];

    loop {
        let bytes_read = file.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }

    Ok(format!("{:x}", hasher.finalize()))
}

fn open_verified_core(path: &Path, expected_sha256: &str) -> Result<File, Error> {
    if expected_sha256.is_empty() {
        return Err(Error::other("expected Core SHA256 is empty"));
    }
    let mut core_file = open_core(path)?;
    if sha256_file(&mut core_file)? != expected_sha256 {
        return Err(Error::other("Core executable SHA256 mismatch"));
    }
    Ok(core_file)
}

pub(super) fn probe_helper_path() -> Result<PathBuf, Error> {
    open_core(&core_path()?)?;
    std::env::current_exe()
}

/// A Core whose app went away exits on its own, and stays a zombie until it is
/// waited on; without this nothing waits before the next start or stop.
fn reap_exited_core(pid: u32) {
    let deadline = Instant::now() + CORE_EXIT_TIMEOUT;
    loop {
        {
            let mut guard = lock_surviving_poison(&MANAGED_CORE);
            let Some(core) = &mut guard.slot else {
                return;
            };
            if core.child.id() != pid {
                return;
            }
            match core.child.try_wait() {
                Ok(Some(status)) => {
                    log_message(format!("Core exited on its own: {status}"));
                    guard.slot = None;
                    return;
                }
                Ok(None) => {}
                Err(_) => return,
            }
        }
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(CORE_EXIT_POLL_INTERVAL);
    }
}

pub(super) fn shutdown_managed_core<P: CoreProcess, J>(
    manager: &Mutex<CoreManager<P, J>>,
) -> Result<(), Error> {
    let mut guard = lock_surviving_poison(manager);
    guard.shutting_down = true;
    retire_core(&mut guard.slot)
}

pub(super) fn ensure_core_sha256_configured() -> anyhow::Result<()> {
    if EXPECTED_CORE_SHA256.is_empty() {
        anyhow::bail!("expected Core SHA256 is empty");
    }
    Ok(())
}

pub(super) fn release_managed_core_on_shutdown() {
    if let Err(error) = shutdown_managed_core(&MANAGED_CORE) {
        log_message(format!(
            "Helper could not stop the managed Core on shutdown: {error}"
        ));
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use super::*;

    static PROCESS_STATE: Mutex<()> = Mutex::new(());

    pub(in crate::service) fn lock_process_state() -> std::sync::MutexGuard<'static, ()> {
        PROCESS_STATE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(in crate::service) fn spawn_placeholder_core() -> Child {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd");
            command.args(["/c", "exit"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("true");
        spawn_fixture(&mut command)
    }

    pub(in crate::service) fn spawn_running_core() -> Child {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("sleep");
            command.arg("60");
            command
        };
        spawn_fixture(&mut command)
    }

    fn spawn_fixture(command: &mut Command) -> Child {
        command.stdout(Stdio::null()).stderr(Stdio::null());
        spawn_core(command).expect("spawn Core")
    }

    pub(in crate::service) fn managed(session_id: &str, child: Child) -> ManagedCore {
        let job = CoreJob::bind(&child).expect("bind CoreJob");
        ManagedCore {
            session_id: session_id.to_string(),
            child,
            _job: Some(job),
        }
    }

    pub(in crate::service) fn install_core(session_id: &str, child: Child) -> u32 {
        let pid = child.id();
        let mut guard = lock_surviving_poison(&MANAGED_CORE);
        guard.shutting_down = false;
        retire_core(&mut guard.slot).unwrap();
        guard.slot = Some(managed(session_id, child));
        pid
    }

    pub(in crate::service) fn adopt_core(session_id: &str) -> u32 {
        install_core(session_id, spawn_running_core())
    }

    pub(in crate::service) fn is_idle<P, J>(manager: &Mutex<CoreManager<P, J>>) -> bool {
        lock_surviving_poison(manager).slot.is_none()
    }

    pub(in crate::service) fn running_session<P, J>(
        manager: &Mutex<CoreManager<P, J>>,
    ) -> Option<String> {
        lock_surviving_poison(manager)
            .slot
            .as_ref()
            .map(|core| core.session_id.clone())
    }

    pub(in crate::service) fn running_child_is_alive(manager: &Mutex<CoreManager>) -> bool {
        lock_surviving_poison(manager)
            .slot
            .as_mut()
            .is_some_and(|core| core.child.try_wait().unwrap().is_none())
    }

    pub(in crate::service) fn reset_global_core() {
        let mut guard = lock_surviving_poison(&MANAGED_CORE);
        retire_core(&mut guard.slot).unwrap();
        guard.shutting_down = false;
    }
}

#[cfg(test)]
mod tests {
    use super::home_owner::{apply_home_owner_sid, HOME_OWNER_SID_ENV};
    use super::test_support::{
        adopt_core, install_core, is_idle, lock_process_state, managed, reset_global_core,
        running_child_is_alive, running_session, spawn_placeholder_core, spawn_running_core,
    };
    use super::*;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    const SESSION_A: &str = "0123456789abcdef0123456789abcdef";
    const SESSION_B: &str = "fedcba9876543210fedcba9876543210";

    #[derive(Clone)]
    struct HeldCore {
        exited: Arc<AtomicBool>,
        kills: Arc<AtomicUsize>,
    }

    impl HeldCore {
        fn new(exited: bool) -> (Self, Arc<AtomicBool>, Arc<AtomicUsize>) {
            let exited = Arc::new(AtomicBool::new(exited));
            let kills = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    exited: exited.clone(),
                    kills: kills.clone(),
                },
                exited,
                kills,
            )
        }
    }

    impl CoreProcess for HeldCore {
        fn id(&self) -> u32 {
            42
        }

        fn try_wait(&mut self) -> Result<Option<ExitStatus>, Error> {
            Ok(self.exited.load(Ordering::SeqCst).then(ExitStatus::default))
        }

        fn kill(&mut self) -> Result<(), Error> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn request_exit(&mut self) -> bool {
            false
        }
    }

    struct TrackedJob(Arc<AtomicBool>);

    impl Drop for TrackedJob {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(unix)]
    fn is_pid_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[cfg(unix)]
    fn spawn_closed_stdin_core() -> Child {
        let mut child = Command::new("sh")
            .args(["-c", "exec 0<&-; echo ready; exec sleep 60"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn closed-stdin shell core");
        let mut ready = String::new();
        BufReader::new(child.stdout.take().expect("piped stdout"))
            .read_line(&mut ready)
            .expect("read readiness");
        assert_eq!(ready, "ready\n");
        child
    }

    #[cfg(unix)]
    struct HeldChild {
        child: Child,
        allow_exit: Arc<AtomicBool>,
    }

    #[cfg(unix)]
    impl CoreProcess for HeldChild {
        fn id(&self) -> u32 {
            self.child.id()
        }

        fn try_wait(&mut self) -> Result<Option<ExitStatus>, Error> {
            if !self.allow_exit.load(Ordering::SeqCst) {
                return Ok(None);
            }
            self.child.try_wait()
        }

        fn kill(&mut self) -> Result<(), Error> {
            self.child.kill()
        }

        fn request_exit(&mut self) -> bool {
            false
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_core_that_cannot_be_confined_is_stopped_before_it_is_given_up() {
        let _state = lock_process_state();
        let manager: Mutex<CoreManager<Child, CoreJob>> = Mutex::new(CoreManager::new());
        let mut pid = None;

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| {
                let child = spawn_running_core();
                pid = Some(child.id());
                Ok(child)
            },
            |_| Err(Error::other("no job")),
            |_| Ok(()),
            |_| Ok(()),
        );

        assert!(matches!(started, Err(StartFailure::Confine(_))));
        assert!(is_idle(&manager));
        assert!(
            !is_pid_alive(pid.unwrap()),
            "the unconfined Core must have exited and been reaped"
        );
    }

    #[test]
    fn an_unconfined_core_whose_exit_is_unconfirmed_holds_the_slot_until_its_stop() {
        let manager: Mutex<CoreManager<HeldCore, TrackedJob>> = Mutex::new(CoreManager::new());
        let (core, exited, _) = HeldCore::new(false);

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| Ok(core),
            |_| Err(Error::other("no job")),
            |_| unreachable!("watch must not run after bind fails"),
            |_| unreachable!("deliver must not run after bind fails"),
        );
        assert!(matches!(started, Err(StartFailure::Confine(_))));
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));

        let stopped = stop_managed_core(&manager, SESSION_B).unwrap();
        assert_eq!(stopped, StopDecision::SessionMismatch);
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));

        let mut verified = false;
        let mut spawned = false;
        let restarted = start_managed_core(
            &manager,
            SESSION_B.to_string(),
            || {
                verified = true;
                Ok::<_, Error>(())
            },
            |()| {
                spawned = true;
                Ok(HeldCore::new(true).0)
            },
            |_| Ok(TrackedJob(Arc::new(AtomicBool::new(false)))),
            |_| Ok(()),
            |_| Ok(()),
        );
        assert!(matches!(restarted, Err(StartFailure::Release(_))));
        assert!(!verified && !spawned);
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));

        exited.store(true, Ordering::SeqCst);
        let stopped = stop_managed_core(&manager, SESSION_A).unwrap();
        assert_eq!(stopped, StopDecision::Stop);
        assert!(is_idle(&manager));
    }

    #[test]
    fn shutdown_keeps_an_unconfirmed_core_and_rejects_new_starts() {
        let manager: Mutex<CoreManager<HeldCore, TrackedJob>> = Mutex::new(CoreManager::new());
        let (core, exited, kills) = HeldCore::new(false);
        let job_dropped = Arc::new(AtomicBool::new(false));

        start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok(()),
            |()| Ok(core),
            |_| Ok(TrackedJob(job_dropped.clone())),
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();

        assert!(shutdown_managed_core(&manager).is_err());
        assert_eq!(kills.load(Ordering::SeqCst), 1);
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));
        assert!(!job_dropped.load(Ordering::SeqCst));

        exited.store(true, Ordering::SeqCst);
        assert_eq!(
            stop_managed_core(&manager, SESSION_A).unwrap(),
            StopDecision::Stop
        );
        assert!(is_idle(&manager));
        assert!(job_dropped.load(Ordering::SeqCst));

        let rejected = start_managed_core(
            &manager,
            SESSION_B.to_string(),
            || -> Result<(), Error> { panic!("shutdown must reject start before verification") },
            |()| panic!("shutdown must prevent spawn"),
            |_| unreachable!(),
            |_| unreachable!(),
            |_| unreachable!(),
        );
        assert!(matches!(rejected, Err(StartFailure::Release(_))));
        assert!(is_idle(&manager));
    }

    #[test]
    fn start_releases_existing_core_before_verification() {
        let manager: Mutex<CoreManager<HeldCore, TrackedJob>> = Mutex::new(CoreManager::new());
        let (old, _, old_kills) = HeldCore::new(true);
        start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| Ok(old),
            |_| Ok(TrackedJob(Arc::new(AtomicBool::new(false)))),
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();

        let mut old_killed_before_verify = false;
        let result = start_managed_core(
            &manager,
            SESSION_B.to_string(),
            || {
                old_killed_before_verify = old_kills.load(Ordering::SeqCst) >= 1;
                Err::<(), _>(Error::other("bad hash"))
            },
            |()| unreachable!("verify failed"),
            |_| unreachable!(),
            |_| unreachable!(),
            |_| unreachable!(),
        );
        assert!(matches!(result, Err(StartFailure::Verification(_))));
        assert!(old_killed_before_verify);
        assert!(is_idle(&manager));
    }

    #[test]
    fn prepare_core_binds_before_watching_and_handing_over_session() {
        let manager: Mutex<CoreManager<HeldCore, TrackedJob>> = Mutex::new(CoreManager::new());
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let job_dropped = Arc::new(AtomicBool::new(false));
        let o1 = order.clone();
        let o2 = order.clone();
        let o3 = order.clone();
        let dropped = job_dropped.clone();

        start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| Ok(HeldCore::new(true).0),
            |_| {
                o1.lock().unwrap().push("bind");
                Ok(TrackedJob(dropped.clone()))
            },
            |_| {
                o2.lock().unwrap().push("watch");
                Ok(())
            },
            |_| {
                o3.lock().unwrap().push("deliver");
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(*order.lock().unwrap(), vec!["bind", "watch", "deliver"]);
        assert!(!job_dropped.load(Ordering::SeqCst));
        stop_managed_core(&manager, SESSION_A).unwrap();
        assert!(job_dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn delivery_failure_after_bind_drops_job_and_keeps_unconfirmed_core_in_slot() {
        let manager: Mutex<CoreManager<HeldCore, TrackedJob>> = Mutex::new(CoreManager::new());
        let (core, exited, kills) = HeldCore::new(false);
        let job_dropped = Arc::new(AtomicBool::new(false));
        let dropped = job_dropped.clone();

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| Ok(core),
            |_| Ok(TrackedJob(dropped.clone())),
            |_| Ok(()),
            |_| Err(Error::from(ErrorKind::BrokenPipe)),
        );

        assert!(matches!(started, Err(StartFailure::Confine(_))));
        assert!(job_dropped.load(Ordering::SeqCst));
        assert!(kills.load(Ordering::SeqCst) >= 1);
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));
        assert_eq!(
            stop_managed_core(&manager, SESSION_B).unwrap(),
            StopDecision::SessionMismatch
        );

        exited.store(true, Ordering::SeqCst);
        assert_eq!(
            stop_managed_core(&manager, SESSION_A).unwrap(),
            StopDecision::Stop
        );
        assert!(is_idle(&manager));
    }

    #[cfg(unix)]
    #[test]
    fn real_broken_pipe_delivery_failure_stops_live_core_and_leaves_slot_empty() {
        let _state = lock_process_state();
        let manager: Mutex<CoreManager<Child, CoreJob>> = Mutex::new(CoreManager::new());
        let mut pid = None;

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| {
                let child = spawn_closed_stdin_core();
                pid = Some(child.id());
                Ok(child)
            },
            |child| CoreJob::bind(child),
            watch_output,
            |child| hand_over_session(child, SESSION_A),
        );

        let Err(StartFailure::Confine(error)) = started else {
            panic!("closed stdin pipe must fail confinement");
        };
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        assert!(is_idle(&manager));
        assert!(!is_pid_alive(pid.unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn real_broken_pipe_with_unconfirmed_exit_holds_slot_until_stop() {
        let _state = lock_process_state();
        let manager: Mutex<CoreManager<HeldChild, CoreJob>> = Mutex::new(CoreManager::new());
        let allow_exit = Arc::new(AtomicBool::new(false));
        let mut pid = None;

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| {
                let child = spawn_closed_stdin_core();
                pid = Some(child.id());
                Ok(HeldChild {
                    child,
                    allow_exit: allow_exit.clone(),
                })
            },
            |held| CoreJob::bind(&held.child),
            |held| watch_output(&mut held.child),
            |held| hand_over_session(&mut held.child, SESSION_A),
        );

        let Err(StartFailure::Confine(error)) = started else {
            panic!("closed stdin pipe must fail confinement");
        };
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        assert_eq!(running_session(&manager).as_deref(), Some(SESSION_A));

        allow_exit.store(true, Ordering::SeqCst);
        assert_eq!(
            stop_managed_core(&manager, SESSION_A).unwrap(),
            StopDecision::Stop
        );
        assert!(is_idle(&manager));
        assert!(!is_pid_alive(pid.unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn a_core_that_cannot_take_its_session_is_stopped_before_it_is_given_up() {
        let _state = lock_process_state();
        let manager: Mutex<CoreManager<Child, CoreJob>> = Mutex::new(CoreManager::new());
        let mut pid = None;

        let started = start_managed_core(
            &manager,
            SESSION_A.to_string(),
            || Ok::<_, Error>(()),
            |()| {
                let child = spawn_running_core();
                pid = Some(child.id());
                Ok(child)
            },
            |child| CoreJob::bind(child),
            watch_output,
            |child| hand_over_session(child, SESSION_A),
        );

        assert!(matches!(started, Err(StartFailure::Confine(_))));
        assert!(is_idle(&manager));
        assert!(
            !is_pid_alive(pid.unwrap()),
            "a Core without its session must have been reaped"
        );
    }

    #[test]
    fn a_core_that_exits_on_its_own_is_reaped() {
        let _state = lock_process_state();
        let pid = install_core(SESSION_A, spawn_placeholder_core());

        reap_exited_core(pid);

        assert!(is_idle(&MANAGED_CORE));
    }

    #[test]
    fn reaping_leaves_a_running_or_newer_core_owned() {
        let _state = lock_process_state();
        let first_pid = install_core(SESSION_A, spawn_placeholder_core());

        reap_exited_core(first_pid + 99);
        assert!(!is_idle(&MANAGED_CORE));

        // Reuse the exact same session_id with a different PID: old reaper must not reap it.
        let second_pid = adopt_core(SESSION_A);
        assert_ne!(first_pid, second_pid);
        reap_exited_core(first_pid);
        assert!(running_child_is_alive(&MANAGED_CORE));

        reap_exited_core(second_pid);
        assert!(running_child_is_alive(&MANAGED_CORE));
        reset_global_core();
    }

    #[cfg(target_os = "linux")]
    fn spawn_shell_core_once_ready(script: &str) -> Child {
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn shell core");
        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().expect("piped stdout"))
            .read_line(&mut ready)
            .expect("read readiness");
        assert_eq!(ready, "ready\n");
        child
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn terminate_lets_the_core_exit_on_its_own_before_killing_it() {
        use std::os::unix::process::ExitStatusExt;

        let mut core = managed(
            SESSION_A,
            spawn_shell_core_once_ready(
                "trap 'exit 0' TERM; echo ready; while :; do sleep 0.05; done",
            ),
        );

        core.terminate().unwrap();

        let status = core.child.try_wait().unwrap().expect("Core exited");
        assert_eq!(status.code(), Some(0));
        assert_eq!(status.signal(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn terminate_kills_a_core_that_ignores_the_exit_request() {
        use std::os::unix::process::ExitStatusExt;

        let mut core = managed(
            SESSION_A,
            spawn_shell_core_once_ready("trap '' TERM; echo ready; exec sleep 30"),
        );

        core.terminate().unwrap();

        let status = core.child.try_wait().unwrap().expect("Core exited");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[cfg(windows)]
    #[test]
    fn closing_the_job_takes_the_core_down_with_the_helper() {
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::SuspendThread;

        let mut child = spawn_running_core();
        let job = CoreJob::bind(&child).unwrap();
        let mut member = 0;
        let queried = unsafe { IsProcessInJob(child.as_raw_handle(), job.0, &mut member) };
        if queried == 0 || member == 0 {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("Core did not join the Helper's job");
        }
        unsafe {
            let thread = child.main_thread_handle().as_raw_handle();
            assert_eq!(SuspendThread(thread), 0);
            assert_eq!(ResumeThread(thread), 1);
        }
        drop(job);

        let deadline = Instant::now() + CORE_EXIT_TIMEOUT;
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "Core outlived its job");
            thread::sleep(CORE_EXIT_POLL_INTERVAL);
        }
    }

    #[cfg(windows)]
    fn expect_confinement_failure(bind: impl FnOnce(&Child) -> Result<CoreJob, Error>) -> Error {
        use std::os::windows::io::AsHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

        let manager = Mutex::new(CoreManager::new());
        let child = spawn_running_core();
        let process = child.as_handle().try_clone_to_owned().unwrap();
        let mut watched = false;
        let result = start_managed_core(
            &manager,
            SESSION_A.to_owned(),
            || Ok(()),
            |()| Ok(child),
            |child| bind(child),
            |_| {
                watched = true;
                Ok(())
            },
            |_| Ok(()),
        );
        let state = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) };
        if state != WAIT_OBJECT_0 {
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            panic!("failed launch left the Core alive");
        }
        assert!(!watched);
        assert!(is_idle(&manager));
        let Err(StartFailure::Confine(error)) = result else {
            panic!("expected confinement failure, got {result:?}");
        };
        error
    }

    #[cfg(windows)]
    #[test]
    fn failed_assignment_keeps_the_core_suspended_until_termination() {
        use windows_sys::Win32::System::Threading::SuspendThread;

        let mut count = None;
        let error = expect_confinement_failure(|child| {
            let thread = child.main_thread_handle();
            let result = CoreJob::bind_handles(std::ptr::null_mut(), thread);
            count = Some(unsafe { SuspendThread(thread.as_raw_handle()) });
            result
        });
        assert_eq!(error.raw_os_error(), Some(6));
        assert_eq!(count, Some(1));
    }

    #[cfg(windows)]
    #[test]
    fn a_core_still_suspended_after_resume_is_terminated() {
        use windows_sys::Win32::System::Threading::SuspendThread;

        let mut initial = None;
        let error = expect_confinement_failure(|child| {
            initial = Some(unsafe { SuspendThread(child.main_thread_handle().as_raw_handle()) });
            CoreJob::bind(child)
        });
        assert_eq!(initial, Some(1));
        assert_eq!(error.to_string(), "unexpected Core suspend count: 2");
    }

    #[cfg(windows)]
    #[test]
    fn assign_job_failure_returns_error_and_closes_job_handle() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

        const CHILD_ENV: &str = "FLCLASH_HELPER_HANDLE_LEAK_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().expect("test binary path"))
                .args([
                    "--exact",
                    "service::core::tests::assign_job_failure_returns_error_and_closes_job_handle",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .expect("run isolated handle-leak check");
            assert!(
                output.status.success(),
                "isolated handle-leak check failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        }

        let count_handles = || -> u32 {
            let mut count = 0u32;
            let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
            assert_ne!(ok, 0);
            count
        };

        let mut child = spawn_running_core();
        let fail = || CoreJob::bind_handles(std::ptr::null_mut(), child.main_thread_handle());
        let first_err = fail()
            .err()
            .expect("null process handle must fail AssignProcessToJobObject");
        assert_eq!(first_err.raw_os_error(), Some(6));

        let before = count_handles();
        for _ in 0..64 {
            let err = fail()
                .err()
                .expect("null process handle must fail AssignProcessToJobObject");
            assert_eq!(err.raw_os_error(), Some(6));
        }
        let after = count_handles();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(
            after, before,
            "failed CoreJob::bind_handles leaked handles: before={before} after={after}"
        );
    }

    #[test]
    fn terminate_confirms_the_exit_of_a_running_core() {
        let manager = Mutex::new(CoreManager::new());
        lock_surviving_poison(&manager).slot = Some(managed(SESSION_A, spawn_running_core()));

        assert_eq!(
            stop_managed_core(&manager, SESSION_A).unwrap(),
            StopDecision::Stop
        );
        assert!(is_idle(&manager));
        assert_eq!(
            stop_managed_core(&manager, SESSION_A).unwrap(),
            StopDecision::NotRunning
        );
    }

    #[test]
    fn verifies_core_sha256_in_all_build_modes() {
        let path =
            std::env::temp_dir().join(format!("flclash-helper-core-sha256-{}", std::process::id()));
        let mut file = File::create(&path).unwrap();
        file.write_all(b"test").unwrap();
        drop(file);

        assert!(open_verified_core(
            &path,
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        )
        .is_ok());
        assert_eq!(
            open_verified_core(&path, "invalid")
                .unwrap_err()
                .to_string(),
            "Core executable SHA256 mismatch"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn core_path_is_fixed_beside_the_helper() {
        assert_eq!(
            core_path().unwrap().file_name().unwrap(),
            std::ffi::OsStr::new(env!("CORE_NAME"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_session_reaches_the_core_on_standard_input_only() {
        let session = "0123456789abcdef0123456789abcdef";
        let mut child = Command::new("sh")
            .args(["-c", r#"IFS= read -r line; printf '%s|%s' "$line" "$#""#])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn shell core");

        hand_over_session(&mut child, session).unwrap();

        let mut output = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        child.wait().unwrap();
        assert_eq!(output, format!("{session}|0"));
    }

    #[test]
    fn a_core_without_standard_input_is_not_given_the_session() {
        let mut child = spawn_placeholder_core();
        #[cfg(windows)]
        let _job = CoreJob::bind(&child).unwrap();

        assert!(hand_over_session(&mut child, "0123456789abcdef0123456789abcdef").is_err());
        child.wait().unwrap();
    }

    #[test]
    fn apply_home_owner_sid_passes_owner_sid_to_child_environment() {
        for owner_sid in [
            "S-1-5-21-1004336348-1177238915-682003330-1001",
            "S-1-12-1-1234567890-1234567890-1234567890-1234567890",
        ] {
            #[cfg(windows)]
            let seed_keys = [HOME_OWNER_SID_ENV, "CoNcOrD_HoMe_OwNeR_SiD"];
            #[cfg(not(windows))]
            let seed_keys = [HOME_OWNER_SID_ENV];

            for seed_key in seed_keys {
                #[cfg(windows)]
                let mut command = {
                    let mut command = Command::new("cmd");
                    command.args(["/c", "set CONCORD_HOME_OWNER_SID"]);
                    command
                };
                #[cfg(not(windows))]
                let mut command = {
                    let mut command = Command::new("sh");
                    command.args([
                        "-c",
                        r#"printf '%s=%s' CONCORD_HOME_OWNER_SID "$CONCORD_HOME_OWNER_SID""#,
                    ]);
                    command
                };
                command.env(seed_key, "S-1-5-18");
                apply_home_owner_sid(&mut command, owner_sid).unwrap();

                let output = command.output().expect("spawn child printing owner SID");
                assert!(output.status.success(), "child failed: {output:?}");
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert_eq!(
                    stdout.trim().to_ascii_uppercase(),
                    format!("{HOME_OWNER_SID_ENV}={owner_sid}")
                );
            }
        }
    }

    #[test]
    fn apply_home_owner_sid_rejects_empty_malformed_and_service_sids() {
        for invalid in [
            "",
            "alice",
            "S-1-5",
            "S-1-5-21-99999999999-1-2-1001",
            "S-1-5-21-1-2-3",
            "S-1-5-21-1-2-3-1001-5",
            "S-1-12-1-1-2-3",
            "S-1-5-18",
            "S-1-5-19",
            "S-1-5-20",
            "s-1-5-18",
            "S-1-5-6",
            "S-1-5-11",
            "S-1-1-0",
            "S-1-5-32-544",
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
            "S-1-5-82-1",
            "S-1-5-83-1-2",
            "S-1-5-90-0-1",
            "S-1-5-96-0-1",
            "S-1-5-21-1-2-3-1001 ",
        ] {
            let mut command = Command::new("true");
            assert!(
                apply_home_owner_sid(&mut command, invalid).is_err(),
                "{invalid:?}"
            );
        }
    }
}
