use crate::po0::direct::{PO0_HOSTS, direct_proxy};
use crate::utils::dirs;
use anyhow::{Result, bail};
use clash_verge_logging::{Type, logging};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const PO0_PREFIX: &str = "pgnfw_";
const PO0_API_PATH: &str = "/api/firewall/";
const GGY_REQUEST: &str = "https://www.guguyun.com/f/whitelist";
const DEFAULT_PO0_INTERVAL_SECS: u32 = 5;
const GGY_INTERVAL_SECS: u32 = 11;
const GGY_TRAFFIC_INTERVAL_SECS: u32 = 60;
const GGY_TIMEOUT: Duration = Duration::from_secs(10);
const STORE_FILE: &str = "po0_whitelist.json";

const GGY_TOKEN_ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

static PO0_ENDPOINT_INDEX: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum WhitelistKind {
    Po0,
    Ggy,
    GgyQuery,
    GgyTraffic,
}

impl WhitelistKind {
    fn fixed_interval_secs(self) -> Option<u32> {
        match self {
            Self::Po0 => None,
            Self::Ggy | Self::GgyQuery => Some(GGY_INTERVAL_SECS),
            Self::GgyTraffic => Some(GGY_TRAFFIC_INTERVAL_SECS),
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TrafficUsage {
    pub unlimited: bool,
    pub used_gb: Option<f64>,
    pub total_gb: Option<f64>,
    pub remaining_gb: Option<f64>,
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
    pub traffic: Option<TrafficUsage>,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WhitelistSnapshot {
    pub enabled: bool,
    pub entries: Vec<WhitelistEntryStatus>,
}

#[derive(Debug, Clone)]
pub struct ParsedSecret {
    pub kind: WhitelistKind,
    pub value: String,
    pub slot: Option<u8>,
    pub base: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct RuntimeEntryState {
    ok: Option<bool>,
    ip: Option<String>,
    message: Option<String>,
    updated_at: Option<i64>,
    last_polled: Option<Instant>,
    last_cidr: Option<String>,
    traffic: Option<TrafficUsage>,
}

#[derive(Default)]
struct PollOutput {
    ip: Option<String>,
    message: Option<String>,
    cidr: Option<String>,
    traffic: Option<TrafficUsage>,
}

struct GgyListed {
    cidr: String,
    slot: Option<u64>,
}

struct GgyQuerySnapshot {
    count: u64,
    limit: u64,
    listed: Vec<GgyListed>,
}

impl GgyQuerySnapshot {
    fn summary(&self) -> String {
        let items: Vec<String> = self
            .listed
            .iter()
            .map(|item| match item.slot {
                Some(slot) => format!("{} (slot {slot})", item.cidr),
                None => item.cidr.clone(),
            })
            .collect();
        let usage = if self.limit > 0 {
            format!("{}/{}: ", self.count, self.limit)
        } else {
            String::new()
        };
        format!("{usage}{}", items.join(", "))
    }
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

fn is_po0_token(value: &str) -> bool {
    value.len() > PO0_PREFIX.len()
        && value.starts_with(PO0_PREFIX)
        && !value.contains(|c: char| c.is_whitespace() || ",|;、@".contains(c))
}

fn is_bare_key(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(char::is_whitespace)
        && !value.contains("://")
        && !value.contains(['?', '#', '/', '\\'])
}

fn percent_decode(text: &str) -> Option<String> {
    percent_encoding::percent_decode_str(text).decode_utf8().ok().map(String::from)
}

fn ggy_kind_for_path(path: &str) -> Option<WhitelistKind> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [_, "firewall", "whitelist"] => Some(WhitelistKind::Ggy),
        [_, "firewall", "whitelist", "query"] => Some(WhitelistKind::GgyQuery),
        [_, "traffic", "query"] => Some(WhitelistKind::GgyTraffic),
        ["f", "whitelist"] => Some(WhitelistKind::Ggy),
        _ => None,
    }
}

fn parse_ggy_url(text: &str) -> Option<ParsedSecret> {
    if text.contains(char::is_whitespace) {
        return None;
    }
    let rest = text.strip_prefix("https://")?;
    let (authority, tail) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return None;
    }
    let (path, query) = match tail.find('?') {
        Some(idx) => (&tail[..idx], &tail[idx + 1..]),
        None => (tail, ""),
    };
    let path = path.trim_end_matches('/');
    let kind = ggy_kind_for_path(path)?;
    let query = query.split('#').next().unwrap_or(query);

    let mut token = None;
    let mut slot = None;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        match name {
            "token" => token = Some(value),
            "slot" => slot = value.parse::<u8>().ok(),
            _ => {}
        }
    }

    let token = percent_decode(token?)?;
    let (key, token_slot) = match token.rsplit_once('@') {
        Some((key, suffix)) => (key, suffix.parse::<u8>().ok()),
        None => (token.as_str(), None),
    };
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }

    Some(ParsedSecret {
        kind,
        value: key.to_owned(),
        slot: slot.or(token_slot),
        base: Some(format!("https://{authority}{path}")),
    })
}

fn parse_legacy_ggy_url(text: &str) -> Option<ParsedSecret> {
    if !text.contains("guguyun.com") {
        return None;
    }
    let (_, query) = text.split_once('?')?;
    let token = query.split('&').find_map(|pair| pair.strip_prefix("token="))?;
    let key = percent_decode(token)?;
    if key.is_empty() {
        return None;
    }
    Some(ParsedSecret {
        kind: WhitelistKind::Ggy,
        value: key,
        slot: None,
        base: None,
    })
}

fn parse_po0_url(text: &str) -> Option<ParsedSecret> {
    let idx = text.find(PO0_API_PATH)?;
    let rest = &text[idx + PO0_API_PATH.len()..];
    let (path_part, query) = rest.split_once('?').unwrap_or((rest, ""));
    let key_segment = path_part.split('/').next().unwrap_or_default();
    let key = percent_decode(key_segment)?;
    if !is_po0_token(&key) {
        return None;
    }
    let slot = query.split('&').find_map(|pair| {
        pair.strip_prefix("slot=")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|&s| s <= 4)
    });
    Some(ParsedSecret {
        kind: WhitelistKind::Po0,
        value: key,
        slot,
        base: None,
    })
}

pub fn parse_secret(raw: &str, hint: Option<WhitelistKind>) -> Option<ParsedSecret> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if is_po0_token(text) {
        return Some(ParsedSecret {
            kind: WhitelistKind::Po0,
            value: text.to_owned(),
            slot: None,
            base: None,
        });
    }
    if let Some(parsed) = parse_po0_url(text) {
        return Some(parsed);
    }
    if let Some(parsed) = parse_ggy_url(text) {
        return Some(parsed);
    }
    if let Some(parsed) = parse_legacy_ggy_url(text) {
        return Some(parsed);
    }
    if hint.is_some_and(|kind| kind != WhitelistKind::Po0) && is_bare_key(text) {
        return Some(ParsedSecret {
            kind: WhitelistKind::Ggy,
            value: text.to_owned(),
            slot: None,
            base: None,
        });
    }
    None
}

/// Parses one or more tokens separated by whitespace, commas, semicolons, or pipes
/// (used when migrating legacy 6.x `po0FirewallProps.tokens`).
pub fn parse_many_secrets(raw: &str, hint: Option<WhitelistKind>) -> Vec<ParsedSecret> {
    if let Some(single) = parse_secret(raw, hint) {
        return vec![single];
    }
    raw.split(|c: char| c.is_whitespace() || ",|;、".contains(c))
        .filter_map(|part| parse_secret(part, hint))
        .collect()
}

fn entry_base(entry: &WhitelistEntryRecord) -> String {
    entry
        .base
        .clone()
        .unwrap_or_else(|| GGY_REQUEST.to_owned())
}

fn entry_interval_secs(entry: &WhitelistEntryRecord) -> u32 {
    entry
        .kind
        .fixed_interval_secs()
        .unwrap_or_else(|| entry.interval_secs.max(5))
}

fn link_scope(base: &str) -> String {
    let Some(rest) = base.strip_prefix("https://") else {
        return base.to_owned();
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let first = path.split('/').find(|s| !s.is_empty()).unwrap_or("");
    format!("https://{authority}/{first}")
}

fn ggy_url(base: &str, key: &str, slot: Option<u8>) -> String {
    let mut url = format!(
        "{base}?token={}",
        percent_encoding::utf8_percent_encode(key, GGY_TOKEN_ESCAPE)
    );
    if let Some(slot) = slot {
        url.push_str(&format!("&slot={slot}"));
    }
    url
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
                    interval_secs: entry_interval_secs(entry),
                    ok: state.and_then(|s| s.ok),
                    ip: state.and_then(|s| s.ip.clone()),
                    message: state.and_then(|s| s.message.clone()),
                    updated_at: state.and_then(|s| s.updated_at),
                    traffic: state.and_then(|s| s.traffic.clone()),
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
        let Some(parsed) = parse_secret(&value, kind_hint) else {
            bail!("Invalid po0 token or ggy whitelist URL");
        };
        let final_slot = match parsed.kind {
            WhitelistKind::Po0 => {
                let chosen = slot.or(parsed.slot);
                if chosen.is_some_and(|v| v > 4) {
                    bail!("po0 slot must be between 0 and 4");
                }
                chosen
            }
            WhitelistKind::Ggy => parsed.slot,
            WhitelistKind::GgyQuery | WhitelistKind::GgyTraffic => None,
        };
        let final_interval = parsed
            .kind
            .fixed_interval_secs()
            .unwrap_or_else(|| interval_secs.unwrap_or(DEFAULT_PO0_INTERVAL_SECS).max(5));

        {
            let mut store = self.store.write();
            if store.entries.iter().any(|e| {
                e.kind == parsed.kind && e.value == parsed.value && e.base == parsed.base
            }) {
                bail!("Whitelist entry already exists");
            }
            store.entries.push(WhitelistEntryRecord {
                id: nanoid::nanoid!(10),
                name: name.trim().to_owned(),
                value: parsed.value,
                kind: parsed.kind,
                slot: final_slot,
                interval_secs: final_interval,
                base: parsed.base,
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

            let now = Instant::now();
            let mut next_wait = Duration::from_secs(5);

            for entry in &entries {
                if entry.kind == WhitelistKind::GgyQuery && has_paired_whitelist(&entries, entry) {
                    continue;
                }
                let interval = Duration::from_secs(entry_interval_secs(entry) as u64);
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
            WhitelistKind::Ggy => self.poll_ggy(entry).await,
            WhitelistKind::GgyQuery => poll_ggy_query(entry).await,
            WhitelistKind::GgyTraffic => poll_ggy_traffic(entry).await,
        };
        let label = mask_key(&entry.value);
        let mut runtime = self.runtime.write();
        let state = runtime.entry(entry.id.clone()).or_default();
        state.last_polled = Some(Instant::now());
        state.updated_at = Some(now_ts());
        match result {
            Ok(out) => {
                state.ok = Some(true);
                state.ip = out.ip;
                state.message = out.message;
                if out.cidr.is_some() {
                    state.last_cidr = out.cidr;
                }
                state.traffic = out.traffic;
            }
            Err(err) => {
                let redacted = err.to_string().replace(&entry.value, &label);
                logging!(warn, Type::Network, "po0 whitelist poll failed ({label}): {redacted}");
                state.ok = Some(false);
                state.message = Some(redacted);
            }
        }
    }

    async fn poll_ggy(&self, entry: &WhitelistEntryRecord) -> Result<PollOutput> {
        let base = entry_base(entry);
        let scope = link_scope(&base);
        let paired = self
            .store
            .read()
            .entries
            .iter()
            .find(|e| {
                e.kind == WhitelistKind::GgyQuery && link_scope(&entry_base(e)) == scope
            })
            .cloned();
        let remembered = self
            .runtime
            .read()
            .get(&entry.id)
            .and_then(|s| s.last_cidr.clone());

        if let Some(query) = paired {
            let outcome = fetch_ggy_query(&query).await;
            self.record_query(&query, &outcome);
            if let Ok(snapshot) = &outcome
                && !ggy_needs_write(entry.slot, remembered.as_deref(), &snapshot.listed)
            {
                return Ok(PollOutput {
                    ip: remembered,
                    message: Some("Whitelisted".into()),
                    ..Default::default()
                });
            }
        }

        let url = ggy_url(&base, &entry.value, entry.slot);
        let (status, body) = send_direct(reqwest::Method::GET, &url, GGY_TIMEOUT).await?;
        let written = parse_ggy_write(status, &body)?;
        Ok(PollOutput {
            ip: written.cidr.clone(),
            message: Some(written.message),
            cidr: written.cidr,
            ..Default::default()
        })
    }

    fn record_query(&self, query: &WhitelistEntryRecord, outcome: &Result<GgyQuerySnapshot>) {
        let label = mask_key(&query.value);
        let mut runtime = self.runtime.write();
        let state = runtime.entry(query.id.clone()).or_default();
        state.last_polled = Some(Instant::now());
        state.updated_at = Some(now_ts());
        match outcome {
            Ok(snapshot) => {
                state.ok = Some(true);
                state.message = Some(snapshot.summary());
            }
            Err(err) => {
                state.ok = Some(false);
                state.message = Some(err.to_string().replace(&query.value, &label));
            }
        }
    }
}

fn has_paired_whitelist(entries: &[WhitelistEntryRecord], query: &WhitelistEntryRecord) -> bool {
    let scope = link_scope(&entry_base(query));
    entries
        .iter()
        .any(|e| e.kind == WhitelistKind::Ggy && link_scope(&entry_base(e)) == scope)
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

async fn poll_po0(entry: &WhitelistEntryRecord) -> Result<PollOutput> {
    let (status, body) = call_po0(entry, false).await?;
    let out = match parse_po0_response(status, &body)? {
        Po0Status::Applied(ip, msg) => PollOutput {
            ip,
            message: Some(msg),
            ..Default::default()
        },
        Po0Status::Disabled(ip) => PollOutput {
            ip,
            message: Some("Disabled on server".into()),
            ..Default::default()
        },
        Po0Status::NotApplied => {
            let (add_status, add_body) = call_po0(entry, true).await?;
            match parse_po0_response(add_status, &add_body)? {
                Po0Status::Applied(ip, msg) => PollOutput {
                    ip,
                    message: Some(msg),
                    ..Default::default()
                },
                Po0Status::Disabled(ip) => PollOutput {
                    ip,
                    message: Some("Disabled on server".into()),
                    ..Default::default()
                },
                Po0Status::NotApplied => bail!("po0 add succeeded but IP not in whitelist"),
            }
        }
    };
    Ok(out)
}

fn parse_ggy_root(status: u16, body: &str) -> Result<Map<String, Value>> {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(body) else {
        bail!("HTTP {status}: {}", body.chars().take(120).collect::<String>());
    };
    let api_status = json_text(root.get("status")).unwrap_or_else(|| "200".into());
    if !(200..300).contains(&status) || api_status != "200" {
        let msg = json_text(root.get("msg"))
            .or_else(|| json_text(root.get("message")))
            .unwrap_or_else(|| format!("HTTP {status}"));
        bail!("{msg}");
    }
    Ok(root)
}

fn parse_ggy_query(status: u16, body: &str) -> Result<GgyQuerySnapshot> {
    let root = parse_ggy_root(status, body)?;
    let Some(Value::Object(data)) = root.get("data") else {
        bail!("Unexpected ggy query response");
    };
    let mut listed = Vec::new();
    if let Some(Value::Array(entries)) = data.get("entries") {
        for item in entries {
            if let Some(cidr) = item
                .get("cidr")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
            {
                listed.push(GgyListed {
                    cidr: cidr.to_owned(),
                    slot: item.get("slot").and_then(Value::as_u64),
                });
            }
        }
    } else if let Some(Value::Array(ips)) = data.get("ips") {
        for ip in ips {
            if let Some(cidr) = ip.as_str().filter(|c| !c.is_empty()) {
                listed.push(GgyListed {
                    cidr: cidr.to_owned(),
                    slot: None,
                });
            }
        }
    }
    Ok(GgyQuerySnapshot {
        count: data
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(listed.len() as u64),
        limit: data.get("limit").and_then(Value::as_u64).unwrap_or(0),
        listed,
    })
}

struct GgyWrite {
    cidr: Option<String>,
    message: String,
}

fn parse_ggy_write(status: u16, body: &str) -> Result<GgyWrite> {
    let root = parse_ggy_root(status, body)?;
    let data = root.get("data");
    let text = |name: &str| {
        data.and_then(|d| json_text(d.get(name)))
            .filter(|v| !v.is_empty())
    };
    let action = text("action");
    let settled = matches!(action.as_deref(), Some("exists" | "covered"));
    let cidr = text("cidr").or_else(|| text("matched_cidr"));
    if cidr.is_none() && !settled {
        bail!("Unexpected ggy response");
    }
    let mut message = if settled {
        "Already whitelisted".to_owned()
    } else {
        "Whitelisted".to_owned()
    };
    if let Some(removed) = text("removed_cidr") {
        message.push_str(&format!(" (evicted {removed})"));
    }
    Ok(GgyWrite { cidr, message })
}

fn parse_ggy_traffic(status: u16, body: &str) -> Result<TrafficUsage> {
    let root = parse_ggy_root(status, body)?;
    let Some(Value::Object(data)) = root.get("data") else {
        bail!("Unexpected ggy traffic response");
    };
    let gb = |name: &str, kb: &str| {
        data.get(name).and_then(Value::as_f64).or_else(|| {
            data.get(kb)
                .and_then(Value::as_f64)
                .map(|v| v / 1048576.0)
        })
    };
    Ok(TrafficUsage {
        unlimited: data
            .get("unlimited")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        used_gb: gb("used_gb", "used_transfer"),
        total_gb: gb("total_gb", "total_transfer"),
        remaining_gb: gb("remaining_gb", "remaining_transfer"),
    })
}

async fn fetch_ggy_query(entry: &WhitelistEntryRecord) -> Result<GgyQuerySnapshot> {
    let url = ggy_url(&entry_base(entry), &entry.value, None);
    let (status, body) = send_direct(reqwest::Method::GET, &url, GGY_TIMEOUT).await?;
    parse_ggy_query(status, &body)
}

async fn poll_ggy_query(entry: &WhitelistEntryRecord) -> Result<PollOutput> {
    let snapshot = fetch_ggy_query(entry).await?;
    Ok(PollOutput {
        message: Some(snapshot.summary()),
        ..Default::default()
    })
}

async fn poll_ggy_traffic(entry: &WhitelistEntryRecord) -> Result<PollOutput> {
    let url = ggy_url(&entry_base(entry), &entry.value, None);
    let (status, body) = send_direct(reqwest::Method::GET, &url, GGY_TIMEOUT).await?;
    Ok(PollOutput {
        traffic: Some(parse_ggy_traffic(status, &body)?),
        ..Default::default()
    })
}

fn parse_cidr(text: &str) -> Option<(u32, u8)> {
    let (addr, prefix) = text.split_once('/')?;
    let prefix: u8 = prefix.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let octets: Vec<u8> = addr
        .split('.')
        .map(|part| part.parse::<u8>())
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    if octets.len() != 4 {
        return None;
    }
    Some((u32::from_be_bytes([octets[0], octets[1], octets[2], octets[3]]), prefix))
}

fn cidr_covers(outer: &str, inner: &str) -> bool {
    let (Some((outer_addr, outer_prefix)), Some((inner_addr, inner_prefix))) =
        (parse_cidr(outer), parse_cidr(inner))
    else {
        return outer == inner;
    };
    if outer_prefix > inner_prefix {
        return false;
    }
    let mask = if outer_prefix == 0 {
        0
    } else {
        u32::MAX << (32 - outer_prefix)
    };
    (outer_addr & mask) == (inner_addr & mask)
}

/// A rotating entry only writes when its exit left the list; a slot entry also writes while
/// the exit sits in the rotating pool, and leaves it alone once it is pinned to any slot.
fn ggy_needs_write(slot: Option<u8>, remembered: Option<&str>, listed: &[GgyListed]) -> bool {
    let Some(remembered) = remembered else {
        return true;
    };
    let covering: Vec<&GgyListed> = listed
        .iter()
        .filter(|item| cidr_covers(&item.cidr, remembered))
        .collect();
    if covering.is_empty() {
        return true;
    }
    match slot {
        None => false,
        Some(slot) => {
            let in_own_slot = covering.iter().any(|item| item.slot == Some(slot as u64));
            let pinned = covering.iter().any(|item| item.slot.is_some());
            !(in_own_slot || pinned)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(cidr: &str, slot: Option<u64>) -> GgyListed {
        GgyListed {
            cidr: cidr.to_owned(),
            slot,
        }
    }

    #[test]
    fn parses_ggy_links_by_path() {
        let base = "https://www.guguyun.com/cany_tencentecs";
        let parsed = parse_secret(&format!("{base}/firewall/whitelist?token=ctecsfw_abc"), None)
            .expect("whitelist link");
        assert_eq!(parsed.kind, WhitelistKind::Ggy);
        assert_eq!(parsed.value, "ctecsfw_abc");
        assert_eq!(parsed.slot, None);
        assert_eq!(
            parsed.base.as_deref(),
            Some("https://www.guguyun.com/cany_tencentecs/firewall/whitelist")
        );

        let slot = parse_secret(
            &format!("{base}/firewall/whitelist?token=ctecsfw_abc@2"),
            None,
        )
        .expect("slot link");
        assert_eq!(slot.value, "ctecsfw_abc");
        assert_eq!(slot.slot, Some(2));

        let slot_param = parse_secret(
            &format!("{base}/firewall/whitelist?token=ctecsfw_abc&slot=3"),
            None,
        )
        .expect("slot param link");
        assert_eq!(slot_param.slot, Some(3));

        let query = parse_secret(
            &format!("{base}/firewall/whitelist/query?token=ctecsfw_q"),
            None,
        )
        .expect("query link");
        assert_eq!(query.kind, WhitelistKind::GgyQuery);

        let traffic =
            parse_secret(&format!("{base}/traffic/query?token=ctecstr_t"), None).expect("traffic");
        assert_eq!(traffic.kind, WhitelistKind::GgyTraffic);

        let legacy = parse_secret("https://www.guguyun.com/f/whitelist?token=abc", None)
            .expect("legacy link");
        assert_eq!(legacy.kind, WhitelistKind::Ggy);
        assert_eq!(
            legacy.base.as_deref(),
            Some("https://www.guguyun.com/f/whitelist")
        );

        let bare = parse_secret("abc", Some(WhitelistKind::Ggy)).expect("bare key");
        assert_eq!(bare.kind, WhitelistKind::Ggy);
        assert_eq!(bare.base, None);

        let unknown = parse_secret("https://www.guguyun.com/cany_tencentecs/firewall?token=abc", None)
            .expect("unknown guguyun path");
        assert_eq!(unknown.kind, WhitelistKind::Ggy);
        assert_eq!(unknown.base, None);

        assert!(parse_secret("https://example.com/ns/firewall?token=abc", None).is_none());
        assert!(parse_secret("http://example.com/ns/firewall/whitelist?token=abc", None).is_none());
    }

    #[test]
    fn keeps_po0_parsing() {
        let token = parse_secret("pgnfw_abc", None).expect("po0 token");
        assert_eq!(token.kind, WhitelistKind::Po0);
        assert_eq!(token.value, "pgnfw_abc");

        let url = parse_secret("https://124.221.69.228/api/firewall/pgnfw_abc/add?slot=1", None)
            .expect("po0 url");
        assert_eq!(url.kind, WhitelistKind::Po0);
        assert_eq!(url.value, "pgnfw_abc");
        assert_eq!(url.slot, Some(1));
    }

    #[test]
    fn builds_urls_and_scopes() {
        assert_eq!(
            ggy_url("https://h/ns/firewall/whitelist", "abc", Some(1)),
            "https://h/ns/firewall/whitelist?token=abc&slot=1"
        );
        assert_eq!(
            link_scope("https://h:8443/ns/firewall/whitelist"),
            "https://h:8443/ns"
        );
        assert_eq!(
            link_scope("https://www.guguyun.com/f/whitelist"),
            "https://www.guguyun.com/f"
        );
    }

    #[test]
    fn cidr_containment() {
        assert!(cidr_covers("198.51.100.0/24", "198.51.100.10/32"));
        assert!(cidr_covers("198.51.100.10/32", "198.51.100.10/32"));
        assert!(!cidr_covers("198.51.100.10/32", "198.51.100.0/24"));
        assert!(!cidr_covers("198.51.100.0/24", "203.0.113.10/32"));
        assert!(cidr_covers("0.0.0.0/0", "203.0.113.10/32"));
    }

    #[test]
    fn writes_only_when_the_exit_is_not_in_place() {
        let rotating = [listed("203.0.113.10/32", None)];
        assert!(ggy_needs_write(None, None, &rotating));
        assert!(!ggy_needs_write(None, Some("203.0.113.10/32"), &rotating));
        assert!(ggy_needs_write(None, Some("198.51.100.10/32"), &rotating));
        assert!(ggy_needs_write(None, Some("203.0.113.10/32"), &[]));

        let own_slot = [listed("198.51.100.0/24", Some(0))];
        assert!(!ggy_needs_write(Some(0), Some("198.51.100.0/24"), &own_slot));
        assert!(!ggy_needs_write(Some(1), Some("198.51.100.0/24"), &own_slot));
        assert!(!ggy_needs_write(Some(1), Some("198.51.100.10/32"), &own_slot));
        assert!(ggy_needs_write(Some(0), Some("198.51.100.0/24"), &rotating));
        assert!(ggy_needs_write(Some(0), Some("198.51.100.0/24"), &[]));

        let pool = [listed("198.51.100.0/24", None)];
        assert!(ggy_needs_write(Some(0), Some("198.51.100.0/24"), &pool));
        assert!(!ggy_needs_write(None, Some("198.51.100.0/24"), &pool));
    }

    #[test]
    fn parses_ggy_query_response() {
        let body = r#"{"status":200,"msg":"成功","data":{"enabled":1,"client_manage":1,"version":2,"count":2,"limit":5,
            "ips":["203.0.113.10/32","198.51.100.0/24"],
            "entries":[{"cidr":"203.0.113.10/32","mode":"fifo","slot":null,"entry_policy":"single_ip","prefix_length":32},
                       {"cidr":"198.51.100.0/24","mode":"fixed","slot":0,"entry_policy":"mobile_slot","prefix_length":24}],
            "fixed_slots":[{"slot":0,"cidr":"198.51.100.0/24"},{"slot":1,"cidr":null}]}}"#;
        let snapshot = parse_ggy_query(200, body).expect("query");
        assert_eq!(snapshot.count, 2);
        assert_eq!(snapshot.limit, 5);
        assert_eq!(snapshot.listed.len(), 2);
        assert_eq!(snapshot.listed[1].slot, Some(0));
        assert_eq!(
            snapshot.summary(),
            "2/5: 203.0.113.10/32, 198.51.100.0/24 (slot 0)"
        );

        let invalid = r#"{"status":400,"msg":"白名单查询暂不可用","data":[]}"#;
        assert!(parse_ggy_query(200, invalid).is_err());
    }

    #[test]
    fn parses_ggy_write_response() {
        let body = r#"{"status":200,"msg":"固定槽位白名单已更新","data":{"cidr":"198.51.100.0/24","action":"slot_replace",
            "mode":"fixed","slot":0,"changed":1,"matched_cidr":"","matched_slot":null,"removed_cidr":"203.0.113.55/32",
            "entry_policy":"mobile_slot","prefix_length":24}}"#;
        let written = parse_ggy_write(200, body).expect("write");
        assert_eq!(written.cidr.as_deref(), Some("198.51.100.0/24"));
        assert_eq!(written.message, "Whitelisted (evicted 203.0.113.55/32)");

        let covered = r#"{"status":200,"msg":"已覆盖","data":{"cidr":"","action":"covered","changed":0,
            "matched_cidr":"198.51.100.0/24","removed_cidr":""}}"#;
        let settled = parse_ggy_write(200, covered).expect("covered");
        assert_eq!(settled.cidr.as_deref(), Some("198.51.100.0/24"));
        assert_eq!(settled.message, "Already whitelisted");

        let empty = r#"{"status":200,"msg":"成功","data":{"cidr":"","action":"add","changed":0}}"#;
        assert!(parse_ggy_write(200, empty).is_err());
    }

    #[test]
    fn parses_ggy_traffic_response() {
        let body = r#"{"status":200,"msg":"成功","data":{"version":2,"quota_type":"display","unit":"KB","unlimited":false,
            "used_transfer":52428800,"remaining_transfer":996147200,"total_transfer":1048576000,
            "used_gb":50,"remaining_gb":950,"total_gb":1000,"queried_at":"2026-12-24T15:50:00+08:00","cached":false}}"#;
        let usage = parse_ggy_traffic(200, body).expect("traffic");
        assert!(!usage.unlimited);
        assert_eq!(usage.used_gb, Some(50.0));
        assert_eq!(usage.total_gb, Some(1000.0));
        assert_eq!(usage.remaining_gb, Some(950.0));

        let unlimited = r#"{"status":200,"msg":"成功","data":{"unlimited":true,"used_gb":12.5,
            "remaining_gb":null,"total_gb":null}}"#;
        let usage = parse_ggy_traffic(200, unlimited).expect("unlimited");
        assert!(usage.unlimited);
        assert_eq!(usage.used_gb, Some(12.5));
        assert_eq!(usage.total_gb, None);

        let kb_only = r#"{"status":200,"msg":"成功","data":{"unlimited":false,"used_transfer":1048576,
            "remaining_transfer":2097152,"total_transfer":3145728}}"#;
        let usage = parse_ggy_traffic(200, kb_only).expect("kb only");
        assert_eq!(usage.used_gb, Some(1.0));
        assert_eq!(usage.total_gb, Some(3.0));
    }
}
