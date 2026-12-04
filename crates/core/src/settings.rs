use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::app_settings::{self, AppSettings};
use crate::error::Result;
use crate::model::{Mode, ProfileKind, ProfileOverride, RouteMode, Script, Usage};
use crate::options::EngineOptions;
use crate::util;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub mode: Mode,
    pub route_mode: RouteMode,
    pub current_profile: Option<String>,
    pub profiles: Vec<ProfileRecord>,
    pub whitelist: WhitelistSettings,
    pub connected: bool,
    pub options: EngineOptions,
    #[serde(deserialize_with = "app_settings::lenient")]
    pub app: AppSettings,
    pub scripts: Vec<Script>,
    pub legacy_local_profiles_migrated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRecord {
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub update_hours: Option<u32>,
    #[serde(default)]
    pub manual_update: bool,
    #[serde(default)]
    pub selections: BTreeMap<String, String>,
    #[serde(default)]
    pub overrides: ProfileOverride,
}

impl ProfileRecord {
    pub fn new(id: String, name: String, kind: ProfileKind) -> Self {
        Self {
            id,
            name,
            kind,
            url: None,
            updated_at: Some(util::now()),
            usage: None,
            update_hours: None,
            manual_update: false,
            selections: BTreeMap::new(),
            overrides: ProfileOverride::default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WhitelistSettings {
    pub enabled: bool,
    pub entries: Vec<EntryRecord>,
}

fn default_interval_secs() -> u32 {
    5
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryRecord {
    pub id: String,
    pub name: String,
    /// Key only. Legacy rows may still hold a full URL until `normalize_settings` runs.
    pub value: String,
    pub kind: crate::model::WhitelistKind,
    /// Pinned po0 slot, 0 to 4. Empty means the FIFO area. ggy leaves this empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    /// Seconds between po0 checks. ggy ignores it and stays on the 11 second lane.
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntryRecordWire {
    id: String,
    name: String,
    value: String,
    kind: Option<crate::model::WhitelistKind>,
    #[serde(default)]
    slot: Option<u8>,
    #[serde(default = "default_interval_secs")]
    interval_secs: u32,
}

impl<'de> Deserialize<'de> for EntryRecord {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let wire = EntryRecordWire::deserialize(deserializer)?;
        let kind = wire.kind.unwrap_or_else(|| {
            crate::whitelist::Secret::new(&wire.value)
                .map(|secret| secret.kind)
                .unwrap_or(crate::model::WhitelistKind::Po0)
        });
        Ok(Self {
            id: wire.id,
            name: wire.name,
            value: wire.value,
            kind,
            slot: wire.slot,
            interval_secs: wire.interval_secs,
        })
    }
}

impl EntryRecord {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        value: impl Into<String>,
        kind: crate::model::WhitelistKind,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: value.into(),
            kind,
            slot: None,
            interval_secs: default_interval_secs(),
        }
    }
}

impl Settings {
    pub fn profile(&self, id: &str) -> Option<&ProfileRecord> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    pub fn script(&self, id: &str) -> Option<&Script> {
        self.scripts.iter().find(|script| script.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut ProfileRecord> {
        self.profiles.iter_mut().find(|profile| profile.id == id)
    }

    pub fn profile_index(&self, id: &str) -> Option<usize> {
        self.profiles.iter().position(|profile| profile.id == id)
    }

    pub fn current(&self) -> Option<&ProfileRecord> {
        self.current_profile
            .as_deref()
            .and_then(|id| self.profile(id))
    }
}

/// The only reader and writer of `settings.json`; every change is saved before it returns.
pub struct Store {
    path: PathBuf,
    data: Mutex<Settings>,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<(Self, bool)> {
        let loaded = match fs::read(&path) {
            Ok(bytes) => Some(serde_json::from_slice::<Settings>(&bytes).map_err(|_| {
                crate::CoreError::Invalid(
                    "saved settings could not be read; the original data has been kept".into(),
                )
            })?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let existed = loaded.is_some();
        let store = Self {
            path,
            data: Mutex::new(loaded.unwrap_or_default()),
        };
        Ok((store, existed))
    }

    pub fn get(&self) -> Settings {
        self.lock().clone()
    }

    pub fn read<T>(&self, f: impl FnOnce(&Settings) -> T) -> T {
        f(&self.lock())
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_vec_pretty(&*self.lock()).expect("settings serialize");
        Ok(util::write_atomic(&self.path, &json)?)
    }

    pub fn update<T>(&self, f: impl FnOnce(&mut Settings) -> Result<T>) -> Result<T> {
        let mut data = self.lock();
        let mut next = data.clone();
        let value = f(&mut next)?;
        if next != *data {
            let json = serde_json::to_vec_pretty(&next).expect("settings serialize");
            util::write_atomic(&self.path, &json)?;
            *data = next;
        }
        Ok(value)
    }

    fn lock(&self) -> MutexGuard<'_, Settings> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_reloads_changes() {
        let dir = std::env::temp_dir().join(format!("po0-settings-{}", util::random_id()));
        let path = dir.join("settings.json");
        let (store, existed) = Store::open(path.clone()).unwrap();
        assert!(!existed);
        store
            .update(|s| {
                s.mode = Mode::Global;
                s.whitelist.entries.push(EntryRecord::new(
                    "a",
                    "n",
                    "pgnfw_x",
                    crate::model::WhitelistKind::Po0,
                ));
                Ok(())
            })
            .unwrap();
        let (reopened, existed) = Store::open(path).unwrap();
        assert!(existed);
        assert_eq!(reopened.get(), store.get());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_update_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("po0-settings-{}", util::random_id()));
        let (store, _) = Store::open(dir.join("settings.json")).unwrap();
        let result: Result<()> = store.update(|s| {
            s.mode = Mode::Direct;
            Err(crate::CoreError::Invalid("no".into()))
        });
        assert!(result.is_err());
        assert_eq!(store.get().mode, Mode::Rule);
        assert!(!dir.exists());
    }

    #[test]
    fn an_entry_without_slot_or_interval_defaults() {
        let entry: EntryRecord =
            serde_json::from_str(r#"{"id":"a","name":"n","value":"pgnfw_x"}"#).unwrap();
        assert_eq!(entry.slot, None);
        assert_eq!(entry.interval_secs, 5);
        assert_eq!(entry.kind, crate::model::WhitelistKind::Po0);
        let ggy: EntryRecord = serde_json::from_str(
            r#"{"id":"b","name":"n","value":"https://www.guguyun.com/f/whitelist?token=ctecsfw_x"}"#,
        )
        .unwrap();
        assert_eq!(ggy.kind, crate::model::WhitelistKind::Ggy);
        let stored = EntryRecord {
            slot: Some(3),
            interval_secs: 90,
            ..entry
        };
        let json = serde_json::to_value(&stored).unwrap();
        assert_eq!(json["slot"], 3);
        assert_eq!(json["intervalSecs"], 90);
        assert_eq!(json["kind"], "po0");
        let plain = serde_json::to_value(EntryRecord::new(
            "a",
            "n",
            "pgnfw_x",
            crate::model::WhitelistKind::Po0,
        ))
        .unwrap();
        assert!(plain.get("slot").is_none());
        assert_eq!(plain["intervalSecs"], 5);
    }
}
