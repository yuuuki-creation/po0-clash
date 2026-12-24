use crate::po0::direct::{PO0_HOSTS, direct_proxy};
use crate::utils::dirs;
use anyhow::{Result, bail};
use clash_verge_logging::{Type, logging};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const PO0_PREFIX: &str = "pgnfw_";
const PO0_API_PATH: &str = "/api/firewall/";
const GGY_REQUEST: &str = "https://www.guguyun.com/f/whitelist";
const DEFAULT_PO0_INTERVAL_SECS: u32 = 5;
const GGY_INTERVAL_SECS: u32 = 11;
const STORE_FILE: &str = "po0_whitelist.json";

static PO0_ENDPOINT_INDEX: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum WhitelistKind {
    Po0,
    Ggy,
}

#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WhitelistEntryRecord {
    pub id: String,
    pub name: String,
    pub value: String,
    pub kind: WhitelistKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u32,
}

fn default_interval_secs() -> u32 {
    DEFAULT_PO0_INTERVAL_SECS
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WhitelistStore {
    pub enabled: bool,
    pub entries: Vec<WhitelistEntryRecord>,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WhitelistEntryStatus {
    pub id: String,
    pub name: String,
    pub label: String,
    pub kind: WhitelistKind,
    pub slot: Option<u8>,
    pub interval_secs: u32,
    pub ok: Option<bool>,
    pub ip: Option<String>,
    pub message: Option<String>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WhitelistSnapshot {
    pub enabled: bool,
    pub entries: Vec<WhitelistEntryStatus>,
}

#[derive(Debug, Clone, Default)]
struct RuntimeEntryState {
    ok: Option<bool>,
    ip: Option<String>,
    message: Option<String>,
    updated_at: Option<i64>,
    last_polled: Option<std::time::Instant>,
}

pub struct WhitelistManager {
    store: RwLock<WhitelistStore>,
    runtime: RwLock<HashMap<String, RuntimeEntryState>>,
    wake: Notify,
}

static MANAGER: OnceLock<Arc<WhitelistManager>> = OnceLock::new();

pub fn manager() -> Arc<WhitelistManager> {
    MANAGER
        .get_or_init(|| {
            let store = load_store().unwrap_or_default();
            Arc::new(WhitelistManager {
                store: RwLock::new(store),
                runtime: RwLock::new(HashMap::new()),
                wake: Notify::new(),
            })
        })
        .clone()
}

pub fn start_scheduler() {
    let mgr = manager();
    tokio::spawn(async move {
        mgr.run_loop().await;
    });
}

fn store_path() -> Result<PathBuf> {
    Ok(dirs::app_home_dir()?.join(STORE_FILE))
}

fn load_store() -> Result<WhitelistStore> {
    let path = store_path()?;
    if !path.exists() {
        return Ok(WhitelistStore::default());
    }
    let raw = fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn save_store_data(store: &WhitelistStore) -> Result<()> {
    let path = store_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(store)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn parse_secret(
    raw: &str,
    hint: Option<WhitelistKind>,
) -> Option<(WhitelistKind, String, Option<u8>)> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with(PO0_PREFIX)
        && text.len() > PO0_PREFIX.len()
        && !text.contains(|c: char| c.is_whitespace() || ",|;、@".contains(c))
    {
        return Some((WhitelistKind::Po0, text.to_owned(), None));
    }
    if let Some(idx) = text.find(PO0_API_PATH) {
        let rest = &text[idx + PO0_API_PATH.len()..];
        let (path_part, query) = rest.split_once('?').unwrap_or((rest, ""));
        let key_segment = path_part.split('/').next().unwrap_or_default();
        let key = percent_encoding::percent_decode_str(key_segment)
            .decode_utf8()
            .ok()?
            .into_owned();
        if key.starts_with(PO0_PREFIX) && key.len() > PO0_PREFIX.len() {
            let slot = query.split('&').find_map(|pair| {
                pair.strip_prefix("slot=")
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|&s| s <= 4)
            });
            return Some((WhitelistKind::Po0, key, slot));
        }
    }
    if text.contains("guguyun.com")
        && let Some((_, query)) = text.split_once('?')
        && let Some(token) = query.split('&').find_map(|p| p.strip_prefix("token="))
    {
        let key = percent_encoding::percent_decode_str(token)
            .decode_utf8()
            .ok()?
            .into_owned();
        if !key.is_empty() {
            return Some((WhitelistKind::Ggy, key, None));
        }
    }
    if hint == Some(WhitelistKind::Ggy)
        && !text.contains(char::is_whitespace)
        && !text.contains("://")
        && !text.contains(['?', '#', '/', '\\'])
    {
        return Some((WhitelistKind::Ggy, text.to_owned(), None));
    }
    None
}

/// Parses one or more tokens separated by whitespace, commas, semicolons, or pipes
/// (used when migrating legacy 6.x `po0FirewallProps.tokens`).
pub fn parse_many_secrets(
    raw: &str,
    hint: Option<WhitelistKind>,
) -> Vec<(WhitelistKind, String, Option<u8>)> {
    if let Some(single) = parse_secret(raw, hint) {
        return vec![single];
    }
    raw.split(|c: char| c.is_whitespace() || ",|;、".contains(c))
        .filter_map(|part| parse_secret(part, hint))
        .collect()
}

fn mask_key(value: &str) -> String {
    let head: String = value.chars().take(12).collect();
    format!("{head}…")
}

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl WhitelistManager {
    pub fn snapshot(&self) -> WhitelistSnapshot {
        let store = self.store.read();
        let runtime = self.runtime.read();
        let entries = store
            .entries
            .iter()
            .map(|entry| {
                let state = runtime.get(&entry.id);
                WhitelistEntryStatus {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    label: mask_key(&entry.value),
                    kind: entry.kind,
                    slot: entry.slot,
                    interval_secs: if entry.kind == WhitelistKind::Ggy {
                        GGY_INTERVAL_SECS
                    } else {
                        entry.interval_secs.max(5)
                    },
                    ok: state.and_then(|s| s.ok),
                    ip: state.and_then(|s| s.ip.clone()),
                    message: state.and_then(|s| s.message.clone()),
                    updated_at: state.and_then(|s| s.updated_at),
                }
            })
            .collect();
        WhitelistSnapshot {
            enabled: store.enabled,
            entries,
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<WhitelistSnapshot> {
        {
            let mut store = self.store.write();
            store.enabled = enabled;
            save_store_data(&store)?;
        }
        self.wake.notify_one();
        Ok(self.snapshot())
    }

    pub fn add_entry(
        &self,
        name: String,
        value: String,
        kind_hint: Option<WhitelistKind>,
        slot: Option<u8>,
        interval_secs: Option<u32>,
    ) -> Result<WhitelistSnapshot> {
        let Some((kind, parsed_key, parsed_slot)) = parse_secret(&value, kind_hint) else {
            bail!("Invalid po0 token or ggy whitelist URL");
        };
        let final_slot = if kind == WhitelistKind::Po0 {
            let s = slot.or(parsed_slot);
            if s.is_some_and(|v| v > 4) {
                bail!("po0 slot must be between 0 and 4");
            }
            s
        } else {
            None
        };
        let final_interval = if kind == WhitelistKind::Ggy {
            GGY_INTERVAL_SECS
        } else {
            interval_secs.unwrap_or(DEFAULT_PO0_INTERVAL_SECS).max(5)
        };

        {
            let mut store = self.store.write();
            if store
                .entries
                .iter()
                .any(|e| e.kind == kind && e.value == parsed_key)
            {
                bail!("Whitelist entry already exists");
            }
            store.entries.push(WhitelistEntryRecord {
                id: nanoid::nanoid!(10),
                name: name.trim().to_owned(),
                value: parsed_key,
                kind,
                slot: final_slot,
                interval_secs: final_interval,
            });
            save_store_data(&store)?;
        }
        self.wake.notify_one();
        Ok(self.snapshot())
    }

    pub fn remove_entry(&self, id: &str) -> Result<WhitelistSnapshot> {
        {
            let mut store = self.store.write();
            store.entries.retain(|e| e.id != id);
            save_store_data(&store)?;
        }
        self.runtime.write().remove(id);
        Ok(self.snapshot())
    }

    pub async fn poll_now(&self) -> WhitelistSnapshot {
        let entries = self.store.read().entries.clone();
        for entry in entries {
            self.poll_entry(&entry).await;
        }
        self.snapshot()
    }

    pub fn reload_from_disk(&self) {
        if let Ok(store) = load_store() {
            *self.store.write() = store;
            self.wake.notify_one();
        }
    }

    async fn run_loop(&self) {
        loop {
            let (enabled, entries) = {
                let store = self.store.read();
                (store.enabled, store.entries.clone())
            };

            if !enabled || entries.is_empty() {
                self.wake.notified().await;
                continue;
            }

            let now = std::time::Instant::now();
            let mut next_wait = Duration::from_secs(5);

            for entry in &entries {
                let interval = Duration::from_secs(if entry.kind == WhitelistKind::Ggy {
                    GGY_INTERVAL_SECS as u64
                } else {
                    entry.interval_secs.max(5) as u64
                });
                let due = {
                    let runtime = self.runtime.read();
                    match runtime.get(&entry.id).and_then(|s| s.last_polled) {
                        None => true,
                        Some(last) => {
                            let elapsed = now.saturating_duration_since(last);
                            if elapsed >= interval {
                                true
                            } else {
                                next_wait = next_wait.min(interval.saturating_sub(elapsed));
                                false
                            }
                        }
                    }
                };
                if due {
                    self.poll_entry(entry).await;
                    next_wait = next_wait.min(interval);
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(next_wait.max(Duration::from_secs(1))) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    async fn poll_entry(&self, entry: &WhitelistEntryRecord) {
        let result = match entry.kind {
            WhitelistKind::Po0 => poll_po0(entry).await,
            WhitelistKind::Ggy => poll_ggy(entry).await,
        };
        let label = mask_key(&entry.value);
        let mut runtime = self.runtime.write();
        let state = runtime.entry(entry.id.clone()).or_default();
        state.last_polled = Some(std::time::Instant::now());
        state.updated_at = Some(now_ts());
        match result {
            Ok((ip, msg)) => {
                state.ok = Some(true);
                state.ip = ip;
                state.message = Some(msg);
            }
            Err(err) => {
                let redacted = err.to_string().replace(&entry.value, &label);
                logging!(warn, Type::Network, "po0 whitelist poll failed ({label}): {redacted}");
                state.ok = Some(false);
                state.message = Some(redacted);
            }
        }
    }
}

fn build_http_client(use_direct_proxy: bool, timeout: Duration) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    if use_direct_proxy {
        let proxy = reqwest::Proxy::all(direct_proxy().proxy_url())?;
        builder = builder.proxy(proxy);
    } else {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

/// Uses `po0-direct` whenever the core listener is up so TUN / global mode never hijacks
/// the request and whitelists a proxy node IP. Only uses a plain IPv4 socket when the core
/// listener is not running.
async fn send_direct(method: reqwest::Method, url: &str, timeout: Duration) -> Result<(u16, String)> {
    let use_listener = direct_proxy().is_listening();
    let client = build_http_client(use_listener, timeout)?;
    let resp = client.request(method, url).send().await?;
    let status = resp.status().as_u16();
    let body = resp.text().await?;
    Ok((status, body))
}

fn json_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn same_c24(a: Option<&str>, b: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    if !a.ends_with("/24") && !b.ends_with("/24") {
        return false;
    }
    let pa: Vec<&str> = a.trim_end_matches("/24").split('.').collect();
    let pb: Vec<&str> = b.trim_end_matches("/24").split('.').collect();
    pa.len() == 4 && pb.len() == 4 && pa[..3] == pb[..3]
}

enum Po0Status {
    Applied(Option<String>, String),
    Disabled(Option<String>),
    NotApplied,
}

fn parse_po0_response(status: u16, body: &str) -> Result<Po0Status> {
    if status == 403 && body.to_ascii_lowercase().contains("pinned to another slot") {
        let data = serde_json::from_str::<Value>(body).ok();
        let ip = data.as_ref().and_then(|d| json_text(d.get("currentIp")));
        let msg = data
            .as_ref()
            .and_then(|d| {
                ["message", "msg", "error"]
                    .iter()
                    .find_map(|k| json_text(d.get(*k)))
            })
            .unwrap_or_else(|| "Pinned to another slot".into());
        return Ok(Po0Status::Applied(ip, msg));
    }
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(body) else {
        bail!("HTTP {status}: {}", body.chars().take(120).collect::<String>());
    };
    let current = json_text(data.get("currentIp"));
    if !(200..300).contains(&status) {
        let msg = ["message", "msg", "error"]
            .iter()
            .find_map(|k| json_text(data.get(*k)))
            .unwrap_or_else(|| format!("HTTP {status}"));
        bail!("{msg}");
    }
    let Some(Value::Array(list)) = data.get("whitelist") else {
        bail!("Unexpected po0 response");
    };
    if data.get("enabled") == Some(&Value::Bool(false)) {
        return Ok(Po0Status::Disabled(current));
    }
    let listed = list.iter().any(|item| {
        let ip = match item {
            Value::Object(obj) => json_text(obj.get("ip")),
            other => json_text(Some(other)),
        };
        same_c24(ip.as_deref(), current.as_deref())
    });
    if listed {
        Ok(Po0Status::Applied(current, "Whitelisted".into()))
    } else {
        Ok(Po0Status::NotApplied)
    }
}

async fn call_po0(entry: &WhitelistEntryRecord, add: bool) -> Result<(u16, String)> {
    let encoded =
        percent_encoding::utf8_percent_encode(&entry.value, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let start = PO0_ENDPOINT_INDEX.load(Ordering::Relaxed) % PO0_HOSTS.len();
    let timeout = if add {
        Duration::from_secs(20)
    } else {
        Duration::from_secs(5)
    };
    let method = if add {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };
    let mut last_err = String::new();
    for attempt in 0..PO0_HOSTS.len() {
        let idx = (start + attempt) % PO0_HOSTS.len();
        let host = PO0_HOSTS[idx];
        let base = format!("https://{host}{PO0_API_PATH}{encoded}");
        let url = if add {
            match entry.slot {
                Some(slot) => format!("{base}/add?slot={slot}"),
                None => format!("{base}/add"),
            }
        } else {
            base
        };
        match send_direct(method.clone(), &url, timeout).await {
            Ok((status, _body)) if status >= 500 || status == 429 => {
                last_err = format!("HTTP {status}");
            }
            Ok(resp) => {
                PO0_ENDPOINT_INDEX.store(idx, Ordering::Relaxed);
                return Ok(resp);
            }
            Err(err) => last_err = err.to_string(),
        }
    }
    bail!("{last_err}")
}

async fn poll_po0(entry: &WhitelistEntryRecord) -> Result<(Option<String>, String)> {
    let (status, body) = call_po0(entry, false).await?;
    match parse_po0_response(status, &body)? {
        Po0Status::Applied(ip, msg) => Ok((ip, msg)),
        Po0Status::Disabled(ip) => Ok((ip, "Disabled on server".into())),
        Po0Status::NotApplied => {
            let (add_status, add_body) = call_po0(entry, true).await?;
            match parse_po0_response(add_status, &add_body)? {
                Po0Status::Applied(ip, msg) => Ok((ip, msg)),
                Po0Status::Disabled(ip) => Ok((ip, "Disabled on server".into())),
                Po0Status::NotApplied => bail!("po0 add succeeded but IP not in whitelist"),
            }
        }
    }
}

async fn poll_ggy(entry: &WhitelistEntryRecord) -> Result<(Option<String>, String)> {
    let encoded =
        percent_encoding::utf8_percent_encode(&entry.value, percent_encoding::NON_ALPHANUMERIC);
    let url = format!("{GGY_REQUEST}?token={encoded}");
    let (status, body) = send_direct(reqwest::Method::GET, &url, Duration::from_secs(10)).await?;
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&body) else {
        bail!("HTTP {status}: {}", body.chars().take(120).collect::<String>());
    };
    let data = root.get("data").and_then(Value::as_object);
    let cidr = data.and_then(|d| json_text(d.get("cidr"))).unwrap_or_default();
    let api_status = json_text(root.get("status")).unwrap_or_else(|| "200".into());
    if !(200..300).contains(&status) || api_status != "200" || cidr.is_empty() {
        let msg = json_text(root.get("msg"))
            .or_else(|| json_text(root.get("message")))
            .unwrap_or_else(|| format!("HTTP {status}"));
        bail!("{msg}");
    }
    let msg = data
        .and_then(|d| json_text(d.get("removed_cidr")))
        .filter(|r| !r.is_empty())
        .map(|r| format!("Whitelisted (evicted {r})"))
        .unwrap_or_else(|| "Whitelisted".into());
    Ok((Some(cidr), msg))
}
