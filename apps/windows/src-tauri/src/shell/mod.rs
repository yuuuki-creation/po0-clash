mod autostart;
mod commands;
mod hotkeys;
mod loopback;
mod netwatch;
mod tray;

use std::sync::{Arc, Mutex};

use po0::{Change, Core, CoreOptions, LaunchRecovery, Listener, Platform};
use po0_core as po0;
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

/// The language chosen in the app settings, or the system's when none is: `zh`, `en`, `ja` or `ru`.
pub fn language(core: &Core) -> &'static str {
    let tag = core
        .app_settings()
        .language
        .or_else(sys_locale::get_locale)
        .unwrap_or_default()
        .to_ascii_lowercase();
    ["zh", "ja", "ru"]
        .into_iter()
        .find(|code| tag.starts_with(code))
        .unwrap_or("en")
}

/// Why the app did not connect on its own this time, until the window has shown it once.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchNotice {
    cleared: bool,
    profile_name: Option<String>,
}

pub struct Launch(pub Mutex<Option<LaunchNotice>>);

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// The page colour for the window before the interface has loaded; the interface keeps it in sync afterwards.
fn page_color(window: &tauri::WebviewWindow, settings: &po0::AppSettings) -> Color {
    let dark = match settings.theme_mode {
        po0::ThemeMode::Dark => true,
        po0::ThemeMode::Light => false,
        po0::ThemeMode::System => matches!(window.theme(), Ok(tauri::Theme::Dark)),
    };
    match (dark, settings.pure_black) {
        (true, true) => Color(0x00, 0x00, 0x00, 0xFF),
        (true, false) => Color(0x20, 0x20, 0x20, 0xFF),
        _ => Color(0xF3, 0xF3, 0xF3, 0xFF),
    }
}

struct Bridge(AppHandle);

impl Listener for Bridge {
    fn on_change(&self, change: Change) {
        let _ = self.0.emit("core-change", change);
        if matches!(change, Change::Status) {
            tray::refresh(&self.0);
        }
    }
}

fn open_core(app: &AppHandle) -> Result<Arc<Core>, String> {
    let paths = app.path();
    let data_dir = paths
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("core");
    // path_provider puts the Flutter app's support dir at %APPDATA%\<CompanyName>\<ProductName> from Runner.rc.
    let legacy = paths
        .data_dir()
        .map_err(|e| e.to_string())?
        .join("io.github.yuuukicreation")
        .join("po0-clash");
    let existing = |name: &str| Some(legacy.join(name)).filter(|p| p.is_file());
    Core::new(CoreOptions {
        data_dir,
        platform: Platform::Windows,
        mihomo_path: paths.resource_dir().ok().map(|dir| dir.join("mihomo.exe")),
        legacy_prefs: existing("shared_preferences.json"),
        legacy_database: existing("database.sqlite"),
        app_version: app.package_info().version.to_string(),
    })
    .map_err(|e| e.to_string())
}

fn fatal(message: &str) -> ! {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide("po0-clash"));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
    std::process::exit(1)
}

pub fn run() {
    let autostarted = std::env::args().any(|a| a == autostart::ARG);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_window(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::status,
            commands::start,
            commands::stop,
            commands::traffic,
            commands::traffic_overview,
            commands::traffic_history,
            commands::memory,
            commands::connections,
            commands::close_connection,
            commands::close_all_connections,
            commands::requests,
            commands::clear_requests,
            commands::logs,
            commands::clear_logs,
            commands::exit_ip,
            commands::set_mode,
            commands::set_route_mode,
            commands::profiles,
            commands::add_subscription,
            commands::update_profile,
            commands::remove_profile,
            commands::select_profile,
            commands::import_links,
            commands::import_file,
            commands::edit_profile,
            commands::preview_config,
            commands::reorder_profiles,
            commands::export_profile,
            commands::groups,
            commands::check_update,
            commands::select_node,
            commands::test_delay,
            commands::test_node_delay,
            commands::whitelist,
            commands::set_whitelist_enabled,
            commands::add_whitelist_entries,
            commands::update_whitelist_entry,
            commands::remove_whitelist_entry,
            commands::whitelist_now,
            commands::app_settings,
            commands::set_app_settings,
            commands::engine_options,
            commands::set_engine_options,
            commands::providers,
            commands::update_provider,
            commands::rules,
            commands::match_rule,
            commands::geo_files,
            commands::update_geo,
            commands::flush_dns_cache,
            commands::intranet_ip,
            commands::autostart_enabled,
            commands::set_autostart,
            commands::export_diagnostics,
            commands::backup_to_file,
            commands::restore_from_file,
            commands::check_webdav,
            commands::backup_to_webdav,
            commands::restore_from_webdav,
            commands::profile_override,
            commands::set_profile_override,
            commands::profile_groups_and_rules,
            commands::scripts,
            commands::save_script,
            commands::remove_script,
            commands::share_nodes,
            commands::rename_share_node,
            commands::remove_share_node,
            commands::licenses,
            commands::launch_notice,
            commands::loopback_apps,
            commands::set_loopback,
            commands::open_url,
            commands::hotkey_failures,
            commands::pause_hotkeys,
            commands::crash_engine,
            commands::add_test_logs,
            commands::prune_cache,
            commands::clear_data,
        ])
        .setup(move |app| {
            let handle = app.handle();
            let core = open_core(handle).unwrap_or_else(|e| fatal(&e));
            app.manage(Arc::clone(&core));
            let window = app.get_webview_window("main").expect("main window");
            let _ = window.set_background_color(Some(page_color(&window, &core.app_settings())));
            tray::create(handle)?;
            app.manage(hotkeys::Hotkeys::spawn(handle.clone()));
            hotkeys::refresh(handle);
            core.set_listener(Arc::new(Bridge(handle.clone())));
            netwatch::spawn(Arc::clone(&core));
            let check = core.launch_started(None);
            let recovered = check.recovery != LaunchRecovery::Normal;
            app.manage(Launch(Mutex::new(recovered.then(|| LaunchNotice {
                cleared: check.recovery == LaunchRecovery::ClearProfile,
                profile_name: check.profile_name,
            }))));
            let settings = core.app_settings();
            if !autostarted && !settings.silent_launch {
                show_window(handle);
            }
            let connect = !recovered
                && if autostarted {
                    core.was_connected()
                } else {
                    settings.auto_connect
                };
            if connect {
                let handle = handle.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = core.start(None) {
                        let _ = handle.emit("shell-error", e.to_string());
                    }
                    core.launch_finished();
                });
            } else {
                core.launch_finished();
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let minimize = window
                    .try_state::<Arc<Core>>()
                    .is_none_or(|core| core.app_settings().minimize_on_close);
                if minimize {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| fatal(&e.to_string()));
    app.run(|app, event| {
        if let RunEvent::Exit = event
            && let Some(core) = app.try_state::<Arc<Core>>()
        {
            core.launch_finished();
            core.shutdown();
        }
    });
}
