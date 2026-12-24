use crate::service::acl::{check_install_security, AllowAce, SecurityDescriptor};
use crate::service::core::EXPECTED_CORE_SHA256;
use crate::service::firewall::{allow_core, remove_rule};
use crate::service::install_copy::{needs_copy, remove_install_dir, sync_install_dir};
use crate::service::owner::{
    is_valid_owner_sid, owner_sid_arguments, service_command, ServiceCommand,
};
use crate::service::peer::{process_sid, serve_until, sid_to_string};

use anyhow::{bail, Context, Result};
use std::ffi::{c_void, OsStr, OsString};
use std::fmt;
use std::io::Error as IoError;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use tokio::sync::watch;

use windows_sys::core::{GUID, PWSTR};
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_NO_SECURITY_ON_OBJECT,
    ERROR_SUCCESS,
};
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_System, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
};

use windows_service::{
    define_windows_service,
    service::{
        Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl,
        ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
        ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SERVICE_NAME: &str = env!("HELPER_SERVICE_NAME");
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;
const SERVICE_OPERATION_TIMEOUT: Duration = Duration::from_secs(10);
const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const SERVICE_RESTART_DELAY: Duration = Duration::from_secs(5);
const SERVICE_FAILURE_RESET_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: i32 = 1061;
const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
const ERROR_SERVICE_MARKED_FOR_DELETE: i32 = 1072;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;

// Coupled to `helperInsecureInstallDirExitCode` in `lib/core/desktop/privilege.dart`.
pub const EXIT_CODE_INSECURE_INSTALL_DIR: u8 = 78;

static OWNER_SID: OnceLock<String> = OnceLock::new();

#[derive(Debug)]
pub struct InsecureInstallDirError {
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for InsecureInstallDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the folder the helper is copied to can be modified by other accounts; \
             check its permissions and try again ({}: {})",
            self.path.display(),
            self.reason,
        )
    }
}

impl std::error::Error for InsecureInstallDirError {}

pub fn main() -> Result<()> {
    match service_command(std::env::args_os().skip(1))? {
        ServiceCommand::Run { owner_sid } => start_service(owner_sid).map_err(Into::into),
        ServiceCommand::Install { owner_pid } => install_service(owner_pid),
        ServiceCommand::Uninstall => uninstall_service(),
    }
}

fn start_service(owner_sid: String) -> windows_service::Result<()> {
    let _ = OWNER_SID.set(owner_sid);
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

pub(super) fn core_owner_sid() -> Result<&'static str, IoError> {
    OWNER_SID
        .get()
        .map(String::as_str)
        .ok_or_else(|| IoError::other("the helper service has no owner"))
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_arguments: Vec<OsString>) {
    let _ = run_windows_service();
}

fn run_windows_service() -> Result<()> {
    let owner_sid = core_owner_sid()?.to_owned();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let status_handle = service_control_handler::register(
        SERVICE_NAME,
        move |event| -> ServiceControlHandlerResult {
            match event {
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                ServiceControl::Stop => {
                    let _ = shutdown_tx.send(true);
                    ServiceControlHandlerResult::NoError
                }
                _ => ServiceControlHandlerResult::NotImplemented,
            }
        },
    )
    .context("register helper service control handler")?;

    status_handle
        .set_service_status(service_status(
            ServiceState::StartPending,
            ServiceControlAccept::empty(),
            1,
            SERVICE_OPERATION_TIMEOUT,
            0,
        ))
        .context("report helper service startup")?;

    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = status_handle.set_service_status(service_status(
                ServiceState::Stopped,
                ServiceControlAccept::empty(),
                0,
                Duration::default(),
                1,
            ));
            return Err(error).context("create helper runtime");
        }
    };

    let shutdown_status_handle = status_handle;
    let running_status_handle = status_handle;
    let service_result = runtime.block_on(serve_until(
        owner_sid,
        async move {
            if !*shutdown_rx.borrow() {
                let _ = shutdown_rx.changed().await;
            }
            let _ = shutdown_status_handle.set_service_status(service_status(
                ServiceState::StopPending,
                ServiceControlAccept::empty(),
                1,
                SERVICE_OPERATION_TIMEOUT,
                0,
            ));
        },
        move || {
            running_status_handle
                .set_service_status(service_status(
                    ServiceState::Running,
                    ServiceControlAccept::STOP,
                    0,
                    Duration::default(),
                    0,
                ))
                .context("report helper service running")
        },
    ));
    let exit_code = u32::from(service_result.is_err());
    let status_result = status_handle.set_service_status(service_status(
        ServiceState::Stopped,
        ServiceControlAccept::empty(),
        0,
        Duration::default(),
        exit_code,
    ));

    service_result.context("run helper service")?;
    status_result.context("report helper service stopped")?;
    Ok(())
}

fn install_service(owner_pid: u32) -> Result<()> {
    let owner_sid = process_sid(owner_pid)
        .with_context(|| format!("read the account of process {owner_pid}"))?;
    if !is_valid_owner_sid(&owner_sid) {
        bail!("refusing to register the helper service for non-user account {owner_sid}");
    }
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .context("open Windows service manager")?;
    remove_existing_service(&manager)?;
    let executable_path = install_copy_of_helper(&owner_sid)?;
    verify_install_dir(&executable_path, &owner_sid)?;
    let core = executable_path.with_file_name(env!("CORE_NAME"));
    if let Err(error) = allow_core(&core, netsh) {
        eprintln!(
            "could not allow {} through Windows Firewall: {error}",
            core.display()
        );
    }

    let service_info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_NAME),
        service_type: SERVICE_TYPE,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path,
        launch_arguments: owner_sid_arguments(&owner_sid),
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };
    let service = manager
        .create_service(
            &service_info,
            ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::CHANGE_CONFIG,
        )
        .context("create helper service")?;
    service
        .update_failure_actions(crash_recovery())
        .context("configure helper service recovery")?;
    if let Err(error) = service.start::<&OsStr>(&[]) {
        if !has_error_code(&error, ERROR_SERVICE_ALREADY_RUNNING) {
            return Err(error).context("start helper service");
        }
    }
    wait_for_running(&service)
}

fn install_copy_of_helper(owner_sid: &str) -> Result<PathBuf> {
    let source_exe = std::env::current_exe().context("resolve helper executable path")?;
    let source = source_exe
        .parent()
        .context("resolve helper installation directory")?;
    let destination = installed_dir().context("locate Program Files")?;
    let helper = helper_file_name();
    if needs_copy(source, &destination) {
        std::fs::create_dir_all(&destination)
            .with_context(|| format!("create {}", destination.display()))?;
        verify_path(&destination, owner_sid)?;
        let files: Vec<&str> = [helper.as_str(), env!("CORE_NAME"), env!("CORE_LIBRARY")]
            .into_iter()
            .filter(|name| !name.is_empty())
            .collect();
        sync_install_dir(
            source,
            &destination,
            &files,
            env!("CORE_NAME"),
            EXPECTED_CORE_SHA256,
        )
        .with_context(|| format!("copy the helper to {}", destination.display()))?;
    }
    Ok(destination.join(helper))
}

fn helper_file_name() -> String {
    format!("{SERVICE_NAME}.exe")
}

fn netsh_path() -> Result<PathBuf, IoError> {
    Ok(known_folder(&FOLDERID_System)?.join("netsh.exe"))
}

fn netsh_command(arguments: &[OsString]) -> Result<Command, IoError> {
    let mut command = Command::new(netsh_path()?);
    command.args(arguments).creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

fn netsh(arguments: &[OsString]) -> std::io::Result<()> {
    let output = netsh_command(arguments)?.output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(IoError::other(format!(
        "netsh {arguments:?}: {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim()
    )))
}

fn installed_dir() -> Result<PathBuf, IoError> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join(SERVICE_NAME))
}

fn known_folder(id: &GUID) -> Result<PathBuf, IoError> {
    let mut raw: PWSTR = null_mut();
    // SAFETY: the folder id is static and `raw` is a valid out-pointer. A string it receives is
    // NUL-terminated, read within its bounds, and freed once, after it is copied into a path.
    let status = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, null_mut(), &mut raw) };
    let folder = if status >= 0 && !raw.is_null() {
        let wide = unsafe {
            let len = (0..).take_while(|&at| *raw.add(at) != 0).count();
            std::slice::from_raw_parts(raw, len)
        };
        Ok(PathBuf::from(OsString::from_wide(wide)))
    } else {
        Err(IoError::from_raw_os_error(status))
    };
    unsafe { CoTaskMemFree(raw.cast()) };
    folder
}

fn verify_install_dir(executable_path: &Path, owner_sid: &str) -> Result<()> {
    let install_dir = executable_path
        .parent()
        .context("resolve helper installation directory")?;
    verify_path(install_dir, owner_sid)?;
    verify_path(executable_path, owner_sid)
}

fn verify_path(path: &Path, owner_sid: &str) -> Result<()> {
    let descriptor = read_security_descriptor(path)
        .with_context(|| format!("read security descriptor of {}", path.display()))?;
    if let Err(reason) = check_install_security(&descriptor, owner_sid) {
        let path = path.to_path_buf();
        return Err(InsecureInstallDirError { path, reason }.into());
    }
    Ok(())
}

struct LocalMem(*mut c_void);

impl Drop for LocalMem {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `GetNamedSecurityInfoW`; `LocalFree` accepts null.
        unsafe { LocalFree(self.0) };
    }
}

fn read_security_descriptor(path: &Path) -> Result<SecurityDescriptor> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut owner = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut buffer = null_mut();
    // SAFETY: `wide` is NUL-terminated; `owner`, `dacl` and every ACE point into
    // `buffer`, which `_buffer` frees only after they are copied out.
    unsafe {
        let status = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut buffer,
        );
        let _buffer = LocalMem(buffer);
        match status {
            ERROR_SUCCESS => {}
            ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_NO_SECURITY_ON_OBJECT => {
                return Ok(SecurityDescriptor {
                    owner: None,
                    aces: None,
                });
            }
            _ => return Err(IoError::from_raw_os_error(status as i32).into()),
        }
        let owner = if owner.is_null() {
            None
        } else {
            Some(sid_to_string(owner)?)
        };
        if dacl.is_null() {
            return Ok(SecurityDescriptor { owner, aces: None });
        }
        let mut aces = Vec::new();
        for index in 0..u32::from((*dacl).AceCount) {
            let mut ace = null_mut();
            if GetAce(dacl, index, &mut ace) == 0 {
                return Err(IoError::last_os_error().into());
            }
            let header = &*(ace as *const ACE_HEADER);
            if matches!(
                header.AceType,
                ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
            ) {
                let allow = &*(ace as *const ACCESS_ALLOWED_ACE);
                aces.push(AllowAce {
                    sid: sid_to_string(&allow.SidStart as *const u32 as *mut c_void)?,
                    mask: allow.Mask,
                    flags: header.AceFlags,
                });
            }
        }
        Ok(SecurityDescriptor {
            owner,
            aces: Some(aces),
        })
    }
}

/// The SCM side of the Linux unit's `Restart=on-failure`; a clean stop stays stopped.
fn crash_recovery() -> ServiceFailureActions {
    let restart = ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: SERVICE_RESTART_DELAY,
    };
    ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(SERVICE_FAILURE_RESET_PERIOD),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    }
}

fn uninstall_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .context("open Windows service manager")?;
    remove_existing_service(&manager)?;
    let destination = installed_dir().context("locate Program Files")?;
    if let Err(error) = remove_rule(&destination.join(env!("CORE_NAME")), netsh) {
        eprintln!("could not remove the Windows Firewall rule: {error}");
    }
    remove_install_dir(&destination)
        .with_context(|| format!("remove the helper copy in {}", destination.display()))
}

fn remove_existing_service(manager: &ServiceManager) -> Result<()> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(error) if has_error_code(&error, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
        Err(error) if has_error_code(&error, ERROR_SERVICE_MARKED_FOR_DELETE) => {
            return wait_for_deletion(manager)
        }
        Err(error) => return Err(error).context("open existing helper service"),
    };

    stop_service(&service)?;
    if let Err(error) = service.delete() {
        if !has_error_code(&error, ERROR_SERVICE_MARKED_FOR_DELETE)
            && !has_error_code(&error, ERROR_SERVICE_DOES_NOT_EXIST)
        {
            return Err(error).context("delete helper service");
        }
    }
    drop(service);
    wait_for_deletion(manager)
}

fn stop_service(service: &Service) -> Result<()> {
    let started_at = Instant::now();
    loop {
        let state = service
            .query_status()
            .context("query helper service before stopping")?
            .current_state;
        if state == ServiceState::Stopped {
            return Ok(());
        }
        if state != ServiceState::StopPending {
            if let Err(error) = service.stop() {
                if has_error_code(&error, ERROR_SERVICE_NOT_ACTIVE) {
                    return Ok(());
                }
                if !has_error_code(&error, ERROR_SERVICE_CANNOT_ACCEPT_CTRL) {
                    return Err(error).context("stop helper service");
                }
            }
        }
        if started_at.elapsed() >= SERVICE_OPERATION_TIMEOUT {
            bail!("timed out waiting for helper service to stop from {state:?}");
        }
        sleep(SERVICE_POLL_INTERVAL);
    }
}

fn wait_for_deletion(manager: &ServiceManager) -> Result<()> {
    let started_at = Instant::now();
    loop {
        match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
            Err(error) if has_error_code(&error, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
            Err(error) if !has_error_code(&error, ERROR_SERVICE_MARKED_FOR_DELETE) => {
                return Err(error).context("check helper service deletion")
            }
            Ok(service) => drop(service),
            Err(_) => {}
        }
        if started_at.elapsed() >= SERVICE_OPERATION_TIMEOUT {
            bail!("timed out waiting for helper service deletion");
        }
        sleep(SERVICE_POLL_INTERVAL);
    }
}

fn wait_for_running(service: &Service) -> Result<()> {
    let started_at = Instant::now();
    loop {
        let state = service
            .query_status()
            .context("query helper service after starting")?
            .current_state;
        match state {
            ServiceState::Running => return Ok(()),
            ServiceState::Stopped => bail!("helper service stopped during startup"),
            _ => {}
        }
        if started_at.elapsed() >= SERVICE_OPERATION_TIMEOUT {
            bail!("timed out waiting for helper service to run from {state:?}");
        }
        sleep(SERVICE_POLL_INTERVAL);
    }
}

fn has_error_code(error: &windows_service::Error, code: i32) -> bool {
    matches!(error, windows_service::Error::Winapi(error) if error.raw_os_error() == Some(code))
}

fn service_status(
    current_state: ServiceState,
    controls_accepted: ServiceControlAccept,
    checkpoint: u32,
    wait_hint: Duration,
    exit_code: u32,
) -> ServiceStatus {
    ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state,
        controls_accepted,
        exit_code: ServiceExitCode::Win32(exit_code),
        checkpoint,
        wait_hint,
        process_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_under_the_name_the_app_looks_for() {
        assert_eq!(SERVICE_NAME, env!("HELPER_SERVICE_NAME"));
    }

    #[test]
    fn netsh_is_the_one_in_the_system_directory() {
        let command = netsh_command(&[]).unwrap();
        let program = Path::new(command.get_program());
        assert!(program.is_absolute());
        assert_eq!(program, netsh_path().unwrap());
        assert!(program.is_file());
    }
}
