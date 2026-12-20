mod client;
mod route;
mod transport;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, RwLockWriteGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::logfile;
use crate::model::{
    WhitelistEntry, WhitelistKind, WhitelistOutcome, WhitelistResult, WhitelistState,
};
use crate::settings::{EntryRecord, WhitelistSettings};
use crate::util;
use client::Client;
pub(crate) use route::RequestRoute;
use transport::Transport;

const PO0_PREFIX: &str = "pgnfw_";
const PO0_API_PATH: &str = "/api/firewall/";
const GGY_REQUEST: &str = "https://www.guguyun.com/f/whitelist";
const PO0_INTERVAL: Duration = Duration::from_secs(5);
const GGY_INTERVAL: Duration = Duration::from_secs(11);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const DEFAULT_INTERVAL_SECS: u32 = 5;
const BAD_SLOT: &str = "slot must be 0, 1, 2, 3, or 4";

/// A po0 or ggy key. `value` is always the key alone — never a URL. `slot` is only set for po0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub kind: WhitelistKind,
    pub value: String,
    pub slot: Option<u8>,
}

impl Secret {
    pub fn new(value: &str) -> Option<Self> {
        parse_one(value.trim()).unwrap_or_default()
    }

    /// Stored rows may still hold a full URL until migration; `kind` unlocks a bare ggy key.
    pub fn from_stored(value: &str, kind: Option<WhitelistKind>) -> Option<Self> {
        let value = value.trim();
        if let Ok(Some(secret)) = parse_one(value) {
            return Some(secret);
        }
        match kind {
            Some(WhitelistKind::Ggy) if is_bare_key(value) => Some(Self {
                kind: WhitelistKind::Ggy,
                value: value.to_owned(),
                slot: None,
            }),
            Some(WhitelistKind::Po0) if is_po0_token(value) => Some(Self {
                kind: WhitelistKind::Po0,
                value: value.to_owned(),
                slot: None,
            }),
            _ => None,
        }
    }

    pub fn request_url(&self) -> String {
        match self.kind {
            WhitelistKind::Po0 => format!(
                "https://{}{PO0_API_PATH}{}",
                crate::config::PO0_HOST,
                crate::util::encode_component(&self.value)
            ),
            WhitelistKind::Ggy => ggy_request_url(&self.value),
        }
    }

    pub fn label(&self) -> String {
        let head: String = self.value.chars().take(12).collect();
        format!("{head}…")
    }

    pub fn redact(&self, text: &str) -> String {
        text.replace(&self.value, &self.label())
    }
}

pub fn ggy_request_url(key: &str) -> String {
    format!("{GGY_REQUEST}?token={}", crate::util::encode_component(key))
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
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn slot_from_query(query: &str) -> Result<Option<u8>, &'static str> {
    let mut slot = None;
    for pair in query.split('&') {
        let Some(raw) = pair.strip_prefix("slot=") else {
            continue;
        };
        let raw = raw.split('#').next().unwrap_or(raw);
        if raw.len() == 1
            && let Some(digit) = raw.as_bytes().first()
            && digit.is_ascii_digit()
        {
            let value = *digit - b'0';
            if value <= 4 {
                slot = Some(value);
                continue;
            }
        }
        return Err(BAD_SLOT);
    }
    Ok(slot)
}

fn parse_po0_url(value: &str) -> Result<Option<Secret>, &'static str> {
    if value.contains(char::is_whitespace) {
        return Ok(None);
    }
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Ok(None);
    };
    let Some(idx) = rest.find(PO0_API_PATH) else {
        return Ok(None);
    };
    let after = &rest[idx + PO0_API_PATH.len()..];
    let (path, query) = match after.split_once('?') {
        Some((path, query)) => (path, Some(query.split('#').next().unwrap_or(query))),
        None => (after.split('#').next().unwrap_or(after), None),
    };
    let token = path
        .strip_suffix("/add")
        .unwrap_or(path)
        .trim_end_matches('/');
    if token.is_empty() {
        return Ok(None);
    }
    let token = percent_decode(token).unwrap_or_else(|| token.to_owned());
    if !is_po0_token(&token) {
        return Ok(None);
    }
    Ok(Some(Secret {
        kind: WhitelistKind::Po0,
        value: token,
        slot: query.map(slot_from_query).transpose()?.flatten(),
    }))
}

fn ggy_key_from_url(value: &str) -> Option<String> {
    if value.contains(char::is_whitespace) {
        return None;
    }
    let rest = value.strip_prefix("https://")?;
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = authority
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .to_ascii_lowercase();
    if host != "guguyun.com" && !host.ends_with(".guguyun.com") {
        return None;
    }
    let query = tail.split_once('?')?.1.split('#').next()?;
    let raw = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="))
        .filter(|token| !token.is_empty())?;
    let key = percent_decode(raw).unwrap_or_else(|| raw.to_owned());
    is_bare_key(&key).then_some(key)
}

fn parts(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || ",|;、".contains(c))
        .filter(|part| !part.is_empty())
}

/// A single `@0` to `@4` is a slot. Any other all-digit suffix is rejected. A note is dropped.
fn po0_token(part: &str) -> Result<(String, Option<u8>), &'static str> {
    let Some((head, suffix)) = part.split_once('@') else {
        return Ok((part.to_owned(), None));
    };
    if let Some(digit) = suffix.as_bytes().first()
        && suffix.len() == 1
        && digit.is_ascii_digit()
    {
        let slot = *digit - b'0';
        if slot <= 4 {
            return Ok((head.to_owned(), Some(slot)));
        }
    }
    if !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BAD_SLOT);
    }
    Ok((head.to_owned(), None))
}

fn push_unique(secrets: &mut Vec<Secret>, secret: Secret) {
    if !secrets
        .iter()
        .any(|kept| kept.kind == secret.kind && kept.value == secret.value)
    {
        secrets.push(secret);
    }
}

fn parse_one(part: &str) -> Result<Option<Secret>, &'static str> {
    if let Some(secret) = parse_po0_url(part)? {
        return Ok(Some(secret));
    }
    let po0_head = part.split_once('@').map_or(part, |(head, _)| head);
    if po0_head.starts_with(PO0_PREFIX) {
        let (value, slot) = po0_token(part)?;
        if !is_po0_token(&value) {
            return Ok(None);
        }
        return Ok(Some(Secret {
            kind: WhitelistKind::Po0,
            value,
            slot,
        }));
    }
    if let Some(key) = ggy_key_from_url(part) {
        return Ok(Some(Secret {
            kind: WhitelistKind::Ggy,
            value: key,
            slot: None,
        }));
    }
    Ok(None)
}

/// Splits pasted text into po0 / ggy keys. URLs are reduced to the key. `pgnfw_…@N` keeps slot N.
pub fn parse_secrets(text: &str) -> Result<Vec<Secret>, &'static str> {
    let mut secrets = Vec::new();
    for part in parts(text) {
        if let Some(secret) = parse_one(part)? {
            push_unique(&mut secrets, secret);
        }
    }
    Ok(secrets)
}

/// Flutter import drops every `@suffix`, including a real slot. ADR 0007 still applies there.
pub fn parse_secrets_ignoring_slots(text: &str) -> Vec<Secret> {
    let mut secrets = Vec::new();
    for part in parts(text) {
        let part = if part
            .split_once('@')
            .is_some_and(|(head, _)| head.starts_with(PO0_PREFIX))
        {
            part.split('@').next().unwrap_or(part)
        } else {
            part
        };
        if let Ok(Some(mut secret)) = parse_one(part) {
            secret.slot = None;
            push_unique(&mut secrets, secret);
        }
    }
    secrets
}

/// Rewrite stored URLs to keys and fill `kind`. Returns whether anything changed.
pub fn normalize_settings(settings: &mut WhitelistSettings) -> bool {
    let mut changed = false;
    for entry in &mut settings.entries {
        let Some(secret) = Secret::from_stored(&entry.value, Some(entry.kind)) else {
            continue;
        };
        if entry.value != secret.value || entry.kind != secret.kind {
            entry.value = secret.value;
            entry.kind = secret.kind;
            changed = true;
        }
        if secret.kind == WhitelistKind::Ggy {
            if entry.slot.take().is_some() {
                changed = true;
            }
        } else if entry.slot.is_none()
            && let Some(slot) = secret.slot
        {
            entry.slot = Some(slot);
            changed = true;
        }
    }
    changed
}

pub fn checked_slot(slot: Option<u8>) -> Result<Option<u8>, &'static str> {
    if slot.is_some_and(|slot| slot > 4) {
        Err(BAD_SLOT)
    } else {
        Ok(slot)
    }
}

pub fn clamp_interval(secs: u32) -> u32 {
    secs.clamp(1, 3600)
}

pub fn entry_interval(entry: &EntryRecord) -> Duration {
    Duration::from_secs(u64::from(clamp_interval(entry.interval_secs)))
}

pub fn next_delay(failures: u32, interval: Duration) -> Duration {
    if failures == 0 {
        return interval;
    }
    let backoff = interval * (1 << failures.min(5));
    backoff.min(interval.max(MAX_BACKOFF))
}

type RouteFn = Box<dyn Fn() -> RequestRoute + Send + Sync>;
type NotifyFn = Box<dyn Fn() + Send + Sync>;

struct Shared {
    settings: Mutex<WhitelistSettings>,
    results: Mutex<HashMap<String, WhitelistResult>>,
    results_path: PathBuf,
    active: AtomicBool,
    stopped: AtomicBool,
    transport: Transport,
    requests: RwLock<()>,
    route: RouteFn,
    notify: NotifyFn,
}

impl Shared {
    fn with_route<T>(&self, request: impl FnOnce(RequestRoute) -> T) -> T {
        let _requests = self.requests.read().unwrap_or_else(PoisonError::into_inner);
        request((self.route)())
    }
}

struct Lane {
    kind: WhitelistKind,
    interval: Duration,
    wake: Mutex<Wake>,
    signal: Condvar,
}

#[derive(Default)]
struct Wake {
    pending: bool,
    reset_failures: bool,
}

/// Keeps the current exit whitelisted for as long as the app runs, whether or not the proxy
/// is started. Each po0 entry waits its own `interval_secs` (ADR 0023). Every ggy entry waits
/// 11 s on one shared lane (ADR 0013). The two kinds use separate threads.
pub struct Whitelist {
    shared: Arc<Shared>,
    lanes: [Arc<Lane>; 2],
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Whitelist {
    /// Last results are kept in `results_path` so a restarted app shows them before its first round.
    pub fn start(
        settings: WhitelistSettings,
        results_path: PathBuf,
        route: RouteFn,
        notify: NotifyFn,
    ) -> Self {
        let results = fs::read(&results_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            results: Mutex::new(results),
            results_path,
            active: AtomicBool::new(true),
            stopped: AtomicBool::new(false),
            transport: Transport::default(),
            requests: RwLock::new(()),
            route,
            notify,
        });
        let lane = |kind, interval| {
            Arc::new(Lane {
                kind,
                interval,
                wake: Mutex::new(Wake::default()),
                signal: Condvar::new(),
            })
        };
        let lanes = [
            lane(WhitelistKind::Po0, PO0_INTERVAL),
            lane(WhitelistKind::Ggy, GGY_INTERVAL),
        ];
        for lane in &lanes {
            let (shared, lane) = (shared.clone(), lane.clone());
            thread::Builder::new()
                .name(format!("whitelist-{:?}", lane.kind).to_lowercase())
                .spawn(move || {
                    if lane.kind == WhitelistKind::Po0 {
                        run_po0(&shared, &lane);
                    } else {
                        run(&shared, &lane);
                    }
                })
                .expect("spawn whitelist thread");
        }
        Self { shared, lanes }
    }

    pub fn state(&self) -> WhitelistState {
        let settings = lock(&self.shared.settings).clone();
        let results = lock(&self.shared.results);
        WhitelistState {
            enabled: settings.enabled,
            entries: settings
                .entries
                .iter()
                .filter_map(|entry| {
                    let secret = describe(entry)?;
                    Some(WhitelistEntry {
                        id: entry.id.clone(),
                        kind: secret.kind,
                        name: entry.name.clone(),
                        label: secret.label(),
                        slot: secret.slot,
                        interval_secs: if secret.kind == WhitelistKind::Po0 {
                            clamp_interval(entry.interval_secs)
                        } else {
                            DEFAULT_INTERVAL_SECS
                        },
                        result: results.get(&entry.id).cloned(),
                    })
                })
                .collect(),
        }
    }

    pub fn update(&self, settings: WhitelistSettings) {
        {
            let mut results = lock(&self.shared.results);
            let before = results.len();
            results.retain(|id, _| settings.entries.iter().any(|entry| &entry.id == id));
            if results.len() != before {
                save_results(&self.shared.results_path, &results);
            }
        }
        *lock(&self.shared.settings) = settings;
        self.kick(false);
    }

    pub fn now(&self) {
        self.kick(false);
    }

    pub fn network_changed(&self) {
        self.shared.transport.reset();
        self.kick(true);
    }

    pub fn set_active(&self, active: bool) {
        if self.shared.active.swap(active, Ordering::SeqCst) != active && active {
            self.kick(false);
        }
    }

    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.kick(false);
    }

    pub fn suspend_requests(&self) -> RwLockWriteGuard<'_, ()> {
        self.shared
            .requests
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn kick(&self, reset_failures: bool) {
        for lane in &self.lanes {
            let mut wake = lock(&lane.wake);
            wake.pending = true;
            wake.reset_failures |= reset_failures;
            lane.signal.notify_all();
        }
    }
}

fn describe(entry: &EntryRecord) -> Option<Secret> {
    let mut secret = Secret::from_stored(&entry.value, Some(entry.kind))?;
    if secret.kind == WhitelistKind::Po0 {
        secret.slot = entry.slot.filter(|slot| *slot <= 4).or(secret.slot);
    } else {
        secret.slot = None;
    }
    Some(secret)
}

fn entries_of(shared: &Shared, kind: WhitelistKind) -> Option<Vec<(EntryRecord, Secret)>> {
    if !shared.active.load(Ordering::SeqCst) {
        return None;
    }
    let settings = lock(&shared.settings);
    if !settings.enabled {
        return None;
    }
    let entries: Vec<_> = settings
        .entries
        .iter()
        .filter_map(|entry| {
            let secret = describe(entry)?;
            (secret.kind == kind).then(|| (entry.clone(), secret))
        })
        .collect();
    (!entries.is_empty()).then_some(entries)
}

fn poll_all(shared: &Shared, entries: &[(EntryRecord, Secret)]) -> Vec<client::Polled> {
    shared.with_route(|route| {
        if shared.stopped.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let client = Client {
            transport: &shared.transport,
            route,
        };
        thread::scope(|scope| {
            let handles: Vec<_> = entries
                .iter()
                .map(|(_, secret)| scope.spawn(|| client.poll(secret)))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("whitelist request thread"))
                .collect()
        })
    })
}

fn store_round(
    shared: &Shared,
    lane: &Lane,
    entries: &[(EntryRecord, Secret)],
    polled: &[client::Polled],
    signatures: &mut HashMap<String, String>,
) {
    let current = entries_of(shared, lane.kind).unwrap_or_default();
    {
        let mut results = lock(&shared.results);
        let mut changed = false;
        for ((entry, secret), polled) in entries.iter().zip(polled) {
            if current.iter().any(|(still, _)| still.id == entry.id) {
                let previous = results.insert(entry.id.clone(), polled.result.clone());
                changed |= previous.is_none_or(|previous| !same_outcome(&previous, &polled.result));
            }
            log_result(signatures, lane.kind, entry, secret, polled);
        }
        if changed {
            save_results(&shared.results_path, &results);
        }
    }
    (shared.notify)();
}

fn run(shared: &Shared, lane: &Lane) {
    let mut failures = 0u32;
    let mut due = Instant::now();
    let mut signatures: HashMap<String, String> = HashMap::new();
    loop {
        {
            let mut wake = lock(&lane.wake);
            loop {
                if shared.stopped.load(Ordering::SeqCst) {
                    return;
                }
                if wake.pending {
                    wake.pending = false;
                    if std::mem::take(&mut wake.reset_failures) {
                        failures = 0;
                    }
                    due = Instant::now();
                }
                let runnable = entries_of(shared, lane.kind).is_some();
                let now = Instant::now();
                if runnable && now >= due {
                    break;
                }
                wake = if runnable {
                    lane.signal
                        .wait_timeout(wake, due - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                } else {
                    lane.signal
                        .wait(wake)
                        .unwrap_or_else(PoisonError::into_inner)
                };
            }
        }
        let Some(entries) = entries_of(shared, lane.kind) else {
            continue;
        };
        let polled = poll_all(shared, &entries);
        let failed = polled
            .iter()
            .any(|polled| polled.result.outcome == WhitelistOutcome::Error);
        failures = if failed { failures + 1 } else { 0 };
        due = Instant::now() + next_delay(failures, lane.interval);
        store_round(shared, lane, &entries, &polled, &mut signatures);
    }
}

/// Each po0 entry has its own due time and failure count. The lane wakes for the soonest one.
fn run_po0(shared: &Shared, lane: &Lane) {
    let mut failures: HashMap<String, u32> = HashMap::new();
    let mut due: HashMap<String, Instant> = HashMap::new();
    let mut signatures: HashMap<String, String> = HashMap::new();
    loop {
        let ready = {
            let mut wake = lock(&lane.wake);
            loop {
                if shared.stopped.load(Ordering::SeqCst) {
                    return;
                }
                if wake.pending {
                    wake.pending = false;
                    let reset = std::mem::take(&mut wake.reset_failures);
                    if let Some(entries) = entries_of(shared, lane.kind) {
                        let now = Instant::now();
                        for (entry, _) in &entries {
                            if reset {
                                failures.insert(entry.id.clone(), 0);
                            }
                            due.insert(entry.id.clone(), now);
                        }
                    }
                }
                let Some(entries) = entries_of(shared, lane.kind) else {
                    wake = lane
                        .signal
                        .wait(wake)
                        .unwrap_or_else(PoisonError::into_inner);
                    continue;
                };
                failures.retain(|id, _| entries.iter().any(|(entry, _)| entry.id == *id));
                due.retain(|id, _| entries.iter().any(|(entry, _)| entry.id == *id));
                let now = Instant::now();
                for (entry, _) in &entries {
                    due.entry(entry.id.clone()).or_insert(now);
                }
                let next = due.values().copied().min().unwrap_or(now);
                if now >= next {
                    break entries
                        .into_iter()
                        .filter(|(entry, _)| due.get(&entry.id).is_some_and(|at| *at <= now))
                        .collect::<Vec<_>>();
                }
                wake = lane
                    .signal
                    .wait_timeout(wake, next.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        };
        if ready.is_empty() {
            continue;
        }
        let polled = poll_all(shared, &ready);
        let now = Instant::now();
        for ((entry, _), polled) in ready.iter().zip(&polled) {
            let count = failures.get(&entry.id).copied().unwrap_or(0);
            let next_failures = if polled.result.outcome == WhitelistOutcome::Error {
                count + 1
            } else {
                0
            };
            failures.insert(entry.id.clone(), next_failures);
            due.insert(
                entry.id.clone(),
                now + next_delay(next_failures, entry_interval(entry)),
            );
        }
        store_round(shared, lane, &ready, &polled, &mut signatures);
    }
}

/// Only a change in what the entry shows is written, not every poll's timestamp.
fn same_outcome(a: &WhitelistResult, b: &WhitelistResult) -> bool {
    a.outcome == b.outcome && a.ip == b.ip && a.message == b.message
}

fn save_results(path: &Path, results: &HashMap<String, WhitelistResult>) {
    if let Ok(json) = serde_json::to_vec(results) {
        let _ = util::write_atomic(path, &json);
    }
}

fn log_result(
    signatures: &mut HashMap<String, String>,
    kind: WhitelistKind,
    entry: &EntryRecord,
    secret: &Secret,
    polled: &client::Polled,
) {
    let result = &polled.result;
    let signature = format!("{:?} {:?}", result.outcome, result.ip);
    let changed = signatures.insert(entry.id.clone(), signature.clone()) != Some(signature);
    let evicted = result.outcome == WhitelistOutcome::Applied && result.message.is_some();
    if !changed && !evicted && !polled.added {
        return;
    }
    let action = if polled.added { "whitelist" } else { "poll" };
    let detail = [result.ip.as_deref(), result.message.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let line = format!(
        "{kind:?} {action} {} {:?} {detail}",
        secret.label(),
        result.outcome
    );
    if result.outcome == WhitelistOutcome::Applied {
        logfile::info(line);
    } else {
        logfile::warn(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_tokens_and_links() {
        let po0 = Secret::new("pgnfw_abc123").unwrap();
        assert_eq!(po0.kind, WhitelistKind::Po0);
        assert_eq!(po0.label(), "pgnfw_abc123…");
        let ggy = Secret::new("https://x.guguyun.com/api/wl?a=1&token=t0ken").unwrap();
        assert_eq!(ggy.kind, WhitelistKind::Ggy);
        assert_eq!(ggy.value, "t0ken");
        let from_url =
            Secret::new("https://124.221.69.228/api/firewall/pgnfw_fromurl01/add?slot=2").unwrap();
        assert_eq!(from_url.value, "pgnfw_fromurl01");
        assert_eq!(from_url.slot, Some(2));
        assert_eq!(
            Secret::from_stored("bareggykey01", Some(WhitelistKind::Ggy))
                .unwrap()
                .value,
            "bareggykey01"
        );
        for invalid in [
            "pgnfw_",
            "pgnfw_a b",
            "http://guguyun.com/?token=x",
            "https://guguyun.com.evil.com/?token=x",
            "https://guguyun.com/?token=",
            "https://evilguguyun.com/?token=x",
            "token",
            "bareggykey01",
        ] {
            assert_eq!(Secret::new(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn splits_pasted_text() {
        let text = "pgnfw_one@note, pgnfw_two;https://guguyun.com/w?token=g、pgnfw_one\nrubbish";
        let parsed = parse_secrets(text).unwrap();
        let values: Vec<_> = parsed.iter().map(|s| s.value.as_str()).collect();
        assert_eq!(values, ["pgnfw_one", "pgnfw_two", "g"]);
        assert!(parsed.iter().all(|secret| secret.slot.is_none()));
    }

    #[test]
    fn normalizes_stored_urls_to_keys() {
        let mut settings = WhitelistSettings {
            enabled: true,
            entries: vec![
                EntryRecord {
                    kind: WhitelistKind::Po0,
                    value: "https://124.221.69.228/api/firewall/pgnfw_legacyurl".into(),
                    ..EntryRecord::new("a", "", "unused", WhitelistKind::Po0)
                },
                EntryRecord {
                    kind: WhitelistKind::Ggy,
                    value: "https://www.guguyun.com/f/whitelist?token=ctecsfw_old".into(),
                    slot: Some(1),
                    ..EntryRecord::new("b", "", "unused", WhitelistKind::Ggy)
                },
            ],
        };
        assert!(normalize_settings(&mut settings));
        assert_eq!(settings.entries[0].value, "pgnfw_legacyurl");
        assert_eq!(settings.entries[0].kind, WhitelistKind::Po0);
        assert_eq!(settings.entries[1].value, "ctecsfw_old");
        assert_eq!(settings.entries[1].slot, None);
        assert!(!normalize_settings(&mut settings));
    }

    #[test]
    fn keeps_a_slot_and_rejects_one_outside_0_to_4() {
        let parsed = parse_secrets("pgnfw_zero@0 pgnfw_four@4 pgnfw_zero@3").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].value, "pgnfw_zero");
        assert_eq!(parsed[0].slot, Some(0));
        assert_eq!(parsed[1].slot, Some(4));
        assert_eq!(parse_secrets("pgnfw_bad@5"), Err(BAD_SLOT));
        assert_eq!(parse_secrets("pgnfw_bad@12"), Err(BAD_SLOT));
        assert_eq!(parse_secrets("pgnfw_bad@00"), Err(BAD_SLOT));
        let ignored = parse_secrets_ignoring_slots("pgnfw_keep@2 pgnfw_also@9");
        assert_eq!(ignored.len(), 2);
        assert!(ignored.iter().all(|secret| secret.slot.is_none()));
        assert_eq!(ignored[0].value, "pgnfw_keep");
        assert_eq!(ignored[1].value, "pgnfw_also");
    }

    #[test]
    fn po0_interval_stays_between_one_second_and_one_hour() {
        let entry = EntryRecord::new("a", "", "pgnfw_abc", WhitelistKind::Po0);
        assert_eq!(entry.interval_secs, DEFAULT_INTERVAL_SECS);
        assert_eq!(entry_interval(&entry), Duration::from_secs(5));
        let mut fast = entry.clone();
        fast.interval_secs = 0;
        assert_eq!(entry_interval(&fast), Duration::from_secs(1));
        fast.interval_secs = 10_000;
        assert_eq!(entry_interval(&fast), Duration::from_secs(3600));
    }

    #[test]
    fn backs_off_up_to_the_cap() {
        let five = Duration::from_secs(5);
        assert_eq!(next_delay(0, five), five);
        assert_eq!(next_delay(1, five), Duration::from_secs(10));
        assert_eq!(next_delay(2, five), Duration::from_secs(20));
        assert_eq!(next_delay(9, five), MAX_BACKOFF);
        assert_eq!(
            next_delay(3, Duration::from_secs(60)),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn a_disabled_whitelist_sends_nothing_and_stops() {
        let route_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = route_calls.clone();
        let dir = std::env::temp_dir().join(format!("po0-wl-{}", util::random_id()));
        let whitelist = Whitelist::start(
            WhitelistSettings {
                enabled: false,
                entries: vec![EntryRecord::new("a", "", "pgnfw_abc", WhitelistKind::Po0)],
            },
            dir.join("whitelist.json"),
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                RequestRoute::Direct
            }),
            Box::new(|| {}),
        );
        whitelist.now();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(route_calls.load(Ordering::SeqCst), 0);
        let state = whitelist.state();
        assert!(!state.enabled);
        assert_eq!(state.entries[0].label, "pgnfw_abc…");
        whitelist.stop();
    }

    #[test]
    fn transitions_wait_for_a_request_that_already_captured_direct() {
        let current = Mutex::new("DIRECT".to_owned());
        let shared = Shared {
            settings: Mutex::default(),
            results: Mutex::default(),
            results_path: PathBuf::new(),
            active: AtomicBool::new(true),
            stopped: AtomicBool::new(false),
            transport: Transport::default(),
            requests: RwLock::new(()),
            route: Box::new(|| RequestRoute::Direct),
            notify: Box::new(|| {}),
        };
        let (captured, capture) = std::sync::mpsc::channel();
        let (finish, finished) = std::sync::mpsc::channel();
        let (transition, transitioned) = std::sync::mpsc::channel();
        let (shared, current) = (&shared, &current);
        thread::scope(|scope| {
            scope.spawn(move || {
                shared.with_route(|route| {
                    captured.send(route).unwrap();
                    finished.recv().unwrap();
                    assert_eq!(*lock(current), "DIRECT");
                });
            });
            assert!(matches!(capture.recv().unwrap(), RequestRoute::Direct));
            scope.spawn(|| {
                let _requests = shared.requests.write().unwrap();
                *lock(current) = "po0-direct".into();
                transition.send(()).unwrap();
            });
            assert!(
                transitioned
                    .recv_timeout(Duration::from_millis(50))
                    .is_err()
            );
            finish.send(()).unwrap();
            transitioned.recv_timeout(Duration::from_secs(2)).unwrap();
        });
    }

    #[test]
    fn requests_take_the_route_after_a_transition_finishes() {
        let route = Arc::new(Mutex::new(RequestRoute::Direct));
        let source = route.clone();
        let dir = std::env::temp_dir().join(format!("po0-wl-{}", util::random_id()));
        let whitelist = Whitelist::start(
            WhitelistSettings::default(),
            dir.join("results.json"),
            Box::new(move || lock(&source).clone()),
            Box::new(|| {}),
        );
        let paused = whitelist.suspend_requests();
        let (sent, received) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                whitelist
                    .shared
                    .with_route(|route| sent.send(route).unwrap())
            });
            assert!(received.recv_timeout(Duration::from_millis(50)).is_err());
            *lock(&route) = RequestRoute::Listener {
                proxy: "po0-direct".into(),
                allow_po0_fallback: false,
            };
            drop(paused);
            assert_eq!(
                received
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .for_url(""),
                "po0-direct"
            );
        });
        whitelist.stop();
    }
}
