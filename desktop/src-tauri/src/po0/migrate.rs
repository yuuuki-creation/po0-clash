use crate::config::{IProfiles, PrfItem};
use crate::po0::nodes::{
    MANUAL_NODES_UID, ensure_profile_entry, extract_links, read_links, write_links_file,
};
use crate::po0::whitelist::{
    WhitelistEntryRecord, WhitelistKind, WhitelistStore, parse_many_secrets, parse_secret,
    save_store_data,
};
use crate::utils::{dirs, help};
use anyhow::Result;
use clash_verge_logging::{Type, logging};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const MIGRATION_MARKER: &str = ".po0-migrated-v9";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NativeSettings {
    current_profile: Option<String>,
    profiles: Vec<NativeProfile>,
    whitelist: NativeWhitelist,
}

impl Default for NativeSettings {
    fn default() -> Self {
        Self {
            current_profile: None,
            profiles: Vec::new(),
            whitelist: NativeWhitelist::default(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NativeProfile {
    id: String,
    name: String,
    kind: String,
    url: Option<String>,
}

impl Default for NativeProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: "subscription".into(),
            url: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NativeWhitelist {
    enabled: bool,
    entries: Vec<NativeWhitelistEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NativeWhitelistEntry {
    id: String,
    name: String,
    value: String,
    kind: Option<WhitelistKind>,
    slot: Option<u8>,
    interval_secs: u32,
}

impl Default for NativeWhitelistEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            value: String::new(),
            kind: None,
            slot: None,
            interval_secs: 5,
        }
    }
}

/// Runs once on startup to migrate existing user data without loss:
/// Priority 1: Native 7.x-8.x (`<app_home>/core/settings.json`)
/// Priority 2: Flutter 6.x (`database.sqlite` + `shared_preferences.json` / macOS UserDefaults)
pub async fn run_once() -> Result<()> {
    let app_home = dirs::app_home_dir()?;
    let marker = app_home.join(MIGRATION_MARKER);
    if marker.exists() {
        return Ok(());
    }

    let native_dir = app_home.join("core");
    let native_settings = native_dir.join("settings.json");

    let migrated = if native_settings.is_file() {
        logging!(info, Type::Setup, "Migrating po0-clash Native 7.x/8.x data");
        migrate_from_native(&native_dir, &native_settings).await?
    } else if let Some(flutter_dir) = find_flutter_legacy_dir(&app_home) {
        logging!(
            info,
            Type::Setup,
            "Migrating po0-clash Flutter 6.x data from {}",
            flutter_dir.display()
        );
        migrate_from_flutter(&flutter_dir).await?
    } else {
        false
    };

    if migrated {
        crate::po0::whitelist::manager().reload_from_disk();
    }
    let _ = fs::write(&marker, "migrated\n");
    Ok(())
}

async fn migrate_from_native(core_dir: &Path, settings_path: &Path) -> Result<bool> {
    let raw = fs::read_to_string(settings_path)?;
    let native: NativeSettings = serde_json::from_str(&raw)?;

    let mut profiles = load_or_default_profiles().await;
    let profiles_dir = dirs::app_profiles_dir()?;
    fs::create_dir_all(&profiles_dir)?;
    let native_profiles_dir = core_dir.join("profiles");

    let mut manual_links = read_links().unwrap_or_default();
    let mut selected_uid: Option<String> = None;

    for record in &native.profiles {
        let kind_lower = record.kind.to_ascii_lowercase();
        let is_current = native.current_profile.as_deref() == Some(record.id.as_str());

        if kind_lower == "links" || kind_lower == "nodes" {
            let links_file = native_profiles_dir.join(format!("{}.links", record.id));
            if let Ok(content) = fs::read_to_string(&links_file) {
                for link in extract_links(&content) {
                    if !manual_links.contains(&link) {
                        manual_links.push(link);
                    }
                }
            }
            if is_current {
                selected_uid = Some(MANUAL_NODES_UID.to_owned());
            }
            continue;
        }

        let uid = format!("po0_{}", sanitize_id(&record.id));
        let file_name = format!("{uid}.yaml");
        let src_yaml = native_profiles_dir.join(format!("{}.yaml", record.id));
        if src_yaml.is_file() {
            let _ = fs::copy(&src_yaml, profiles_dir.join(&file_name));
        }

        let itype = if kind_lower == "subscription" && record.url.is_some() {
            "remote"
        } else {
            "local"
        };

        let items = profiles.items.get_or_insert_with(Vec::new);
        if !items.iter().any(|i| i.uid.as_deref() == Some(uid.as_str())) {
            items.push(PrfItem {
                uid: Some(uid.clone().into()),
                itype: Some(itype.into()),
                name: Some(record.name.clone().into()),
                file: Some(file_name.into()),
                url: record.url.clone().map(Into::into),
                updated: Some(chrono::Local::now().timestamp() as usize),
                ..PrfItem::default()
            });
        }
        if is_current {
            selected_uid = Some(uid);
        }
    }

    if !manual_links.is_empty() {
        write_links_file(&manual_links)?;
        ensure_profile_entry(&mut profiles, false);
    }

    if let Some(uid) = selected_uid {
        profiles.current = Some(uid.into());
    } else if profiles.current.is_none()
        && let Some(first) = profiles.items.as_ref().and_then(|v| v.first())
    {
        profiles.current = first.uid.clone();
    }

    help::save_yaml(&dirs::profiles_path()?, &profiles, Some("# po0-clash")).await?;

    let mut wl_entries = Vec::new();
    for entry in native.whitelist.entries {
        if let Some(parsed) = parse_secret(&entry.value, entry.kind) {
            let slot = match parsed.kind {
                WhitelistKind::Po0 => entry.slot.or(parsed.slot),
                WhitelistKind::Ggy => parsed.slot,
                WhitelistKind::GgyQuery | WhitelistKind::GgyTraffic => None,
            };
            wl_entries.push(WhitelistEntryRecord {
                id: if entry.id.is_empty() {
                    nanoid::nanoid!(10)
                } else {
                    entry.id
                },
                name: entry.name,
                value: parsed.value,
                kind: parsed.kind,
                slot,
                interval_secs: if entry.interval_secs == 0 {
                    5
                } else {
                    entry.interval_secs
                },
                base: parsed.base,
            });
        }
    }
    save_store_data(&WhitelistStore {
        enabled: native.whitelist.enabled,
        entries: wl_entries,
    })?;

    Ok(true)
}

fn find_flutter_legacy_dir(app_home: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(roaming) = ::dirs::data_dir() {
            let legacy = roaming.join("io.github.yuuukicreation").join("po0-clash");
            if legacy.join("database.sqlite").is_file()
                || legacy.join("shared_preferences.json").is_file()
            {
                return Some(legacy);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if app_home.join("database.sqlite").is_file()
            || app_home.join("shared_preferences.json").is_file()
        {
            return Some(app_home.to_path_buf());
        }
    }
    let _ = app_home;
    None
}

async fn migrate_from_flutter(flutter_dir: &Path) -> Result<bool> {
    let mut profiles = load_or_default_profiles().await;
    let profiles_dir = dirs::app_profiles_dir()?;
    fs::create_dir_all(&profiles_dir)?;

    let config = read_flutter_config_json(flutter_dir);
    let current_id = config.as_ref().and_then(|v| {
        v.get("currentProfileId").map(|id| match id {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    });

    let db_path = flutter_dir.join("database.sqlite");
    let mut selected_uid: Option<String> = None;

    if db_path.is_file()
        && let Ok(conn) = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        && let Ok(mut stmt) = conn
            .prepare(r#"SELECT id, label, url FROM profiles ORDER BY "order" IS NULL, "order", id"#)
        && let Ok(rows) = stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let label: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let url: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            Ok((id.to_string(), label, url))
        })
    {
        let old_profiles_dir = flutter_dir.join("profiles");
        for (id, label, url) in rows.filter_map(std::result::Result::ok) {
            let uid = format!("po0_fl_{}", sanitize_id(&id));
            let file_name = format!("{uid}.yaml");
            let src_yaml = old_profiles_dir.join(format!("{id}.yaml"));
            if src_yaml.is_file() {
                let _ = fs::copy(&src_yaml, profiles_dir.join(&file_name));
            }
            let is_remote = url.starts_with("http://") || url.starts_with("https://");
            let items = profiles.items.get_or_insert_with(Vec::new);
            if !items.iter().any(|i| i.uid.as_deref() == Some(uid.as_str())) {
                items.push(PrfItem {
                    uid: Some(uid.clone().into()),
                    itype: Some(if is_remote { "remote" } else { "local" }.into()),
                    name: Some(if label.is_empty() { id.clone() } else { label }.into()),
                    file: Some(file_name.into()),
                    url: if is_remote { Some(url.into()) } else { None },
                    updated: Some(chrono::Local::now().timestamp() as usize),
                    ..PrfItem::default()
                });
            }
            if current_id.as_deref() == Some(id.as_str()) {
                selected_uid = Some(uid);
            }
        }
    }

    if let Some(uid) = selected_uid {
        profiles.current = Some(uid.into());
    } else if profiles.current.is_none()
        && let Some(first) = profiles.items.as_ref().and_then(|v| v.first())
    {
        profiles.current = first.uid.clone();
    }
    help::save_yaml(&dirs::profiles_path()?, &profiles, Some("# po0-clash")).await?;

    if let Some(props) = config.as_ref().and_then(|v| v.get("po0FirewallProps")) {
        let enabled = props.get("enable").and_then(Value::as_bool).unwrap_or(false);
        let interval = props
            .get("pollSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .clamp(5, 3600) as u32;
        let mut entries = Vec::new();
        for (list_key, hint) in [
            ("tokenEntries", Some(WhitelistKind::Po0)),
            ("ggyEntries", Some(WhitelistKind::Ggy)),
        ] {
            for item in props
                .get(list_key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let token = item.get("token").and_then(Value::as_str).unwrap_or_default();
                let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                for parsed in parse_many_secrets(token, hint) {
                    if !entries.iter().any(|e: &WhitelistEntryRecord| {
                        e.kind == parsed.kind && e.value == parsed.value
                    }) {
                        entries.push(WhitelistEntryRecord {
                            id: nanoid::nanoid!(10),
                            name: name.to_owned(),
                            value: parsed.value,
                            kind: parsed.kind,
                            slot: parsed.slot,
                            interval_secs: interval,
                            base: parsed.base,
                        });
                    }
                }
            }
        }
        if let Some(tokens_str) = props.get("tokens").and_then(Value::as_str) {
            for parsed in parse_many_secrets(tokens_str, Some(WhitelistKind::Po0)) {
                if !entries.iter().any(|e| e.kind == parsed.kind && e.value == parsed.value) {
                    entries.push(WhitelistEntryRecord {
                        id: nanoid::nanoid!(10),
                        name: String::new(),
                        value: parsed.value,
                        kind: parsed.kind,
                        slot: parsed.slot,
                        interval_secs: interval,
                        base: parsed.base,
                    });
                }
            }
        }
        save_store_data(&WhitelistStore { enabled, entries })?;
    }

    Ok(true)
}

fn read_flutter_config_json(flutter_dir: &Path) -> Option<Value> {
    let prefs_file = flutter_dir.join("shared_preferences.json");
    if let Ok(text) = fs::read_to_string(&prefs_file)
        && let Ok(root) = serde_json::from_str::<Value>(&text)
        && let Some(raw) = root.get("flutter.config").and_then(Value::as_str)
        && let Ok(cfg) = serde_json::from_str::<Value>(raw)
    {
        return Some(cfg);
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = ::dirs::home_dir() {
            let plist = home
                .join("Library")
                .join("Preferences")
                .join(format!("{}.plist", dirs::APP_ID));
            if plist.is_file()
                && let Ok(output) = std::process::Command::new("plutil")
                    .args(["-convert", "json", "-o", "-"])
                    .arg(&plist)
                    .output()
                && output.status.success()
                && let Ok(root) = serde_json::from_slice::<Value>(&output.stdout)
                && let Some(raw) = root.get("flutter.config").and_then(Value::as_str)
                && let Ok(cfg) = serde_json::from_str::<Value>(raw)
            {
                return Some(cfg);
            }
        }
    }

    None
}

async fn load_or_default_profiles() -> IProfiles {
    match dirs::profiles_path() {
        Ok(path) if path.exists() => help::read_yaml::<IProfiles>(&path).await.unwrap_or_default(),
        _ => IProfiles::default(),
    }
}

fn sanitize_id(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect()
}
