use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value};

use super::Secret;
use super::route::RequestRoute;
use super::transport::{Method, Response, SendError, Transport};
use crate::model::{WhitelistKind, WhitelistOutcome, WhitelistResult};
use crate::util::{self, encode_component, snippet};

const PO0_APIS: [&str; 2] = [
    "https://43.142.1.200/api/firewall",
    "https://124.221.69.228/api/firewall",
];
static PO0_ENDPOINT_INDEX: AtomicUsize = AtomicUsize::new(0);
const RETRY_DELAY: Duration = Duration::from_millis(1500);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_TIMEOUT: Duration = Duration::from_secs(5);
const ATTEMPTS: u32 = 3;
/// The request's own timeout fires first; the transport deadline only frees the worker.
const DEADLINE_SLACK: Duration = Duration::from_secs(1);

pub struct Client<'a> {
    pub transport: &'a Transport,
    pub route: RequestRoute,
}

pub struct Polled {
    pub result: WhitelistResult,
    pub added: bool,
}

impl Client<'_> {
    /// po0: a read-only query, adding only when the exit is missing, since add claims a FIFO
    /// slot and evicts the oldest entry (ADR 0004). A pinned entry sends `?slot=N` on that
    /// add (ADR 0023). ggy has no read-only form: its link adds the caller's /24 on every
    /// GET (ADR 0012). ggy ignores `slot`.
    pub fn poll(&self, secret: &Secret) -> Polled {
        let status = match secret.kind {
            WhitelistKind::Po0 => self.call_po0(
                secret,
                Method::Get,
                false,
                PO0_APIS.len() as u32,
                POLL_TIMEOUT,
            ),
            WhitelistKind::Ggy => {
                self.call_url(secret, Method::Get, &secret.request_url(), 1, POLL_TIMEOUT)
            }
        };
        if status.outcome != WhitelistOutcome::NotApplied {
            return Polled {
                result: status,
                added: false,
            };
        }
        Polled {
            result: self.whitelist(secret),
            added: true,
        }
    }

    pub fn whitelist(&self, secret: &Secret) -> WhitelistResult {
        match secret.kind {
            WhitelistKind::Po0 => {
                self.call_po0(secret, Method::Post, true, ATTEMPTS, REQUEST_TIMEOUT)
            }
            WhitelistKind::Ggy => self.call_url(
                secret,
                Method::Get,
                &secret.request_url(),
                ATTEMPTS,
                REQUEST_TIMEOUT,
            ),
        }
    }

    fn call_po0(
        &self,
        secret: &Secret,
        method: Method,
        add: bool,
        attempts: u32,
        timeout: Duration,
    ) -> WhitelistResult {
        let start = PO0_ENDPOINT_INDEX.load(Ordering::Relaxed) % PO0_APIS.len();
        let mut last_error = String::new();
        for attempt in 0..attempts {
            if attempt > 0 {
                thread::sleep(RETRY_DELAY * attempt);
            }
            let idx = (start + attempt as usize) % PO0_APIS.len();
            let url = if add {
                add_url_on(PO0_APIS[idx], secret)
            } else {
                po0_url_on(PO0_APIS[idx], &secret.value)
            };
            let route = self.route.for_url(&url);
            match self
                .transport
                .send(method, &url, &route, timeout + DEADLINE_SLACK)
            {
                Ok(response) if is_transient(&response) => {
                    last_error = format!("HTTP {}", response.status);
                }
                Ok(response) => {
                    PO0_ENDPOINT_INDEX.store(idx, Ordering::Relaxed);
                    return parse(secret, &response);
                }
                Err(SendError::Timeout) => {
                    last_error = SendError::Timeout.to_string();
                    self.transport.reset();
                }
                Err(error) => last_error = error.to_string(),
            }
        }
        result(
            WhitelistOutcome::Error,
            None,
            Some(secret.redact(&last_error)),
        )
    }

    fn call_url(
        &self,
        secret: &Secret,
        method: Method,
        url: &str,
        attempts: u32,
        timeout: Duration,
    ) -> WhitelistResult {
        let route = self.route.for_url(url);
        let mut last_error = String::new();
        for attempt in 1..=attempts {
            if attempt > 1 {
                thread::sleep(RETRY_DELAY * (attempt - 1));
            }
            match self
                .transport
                .send(method, url, &route, timeout + DEADLINE_SLACK)
            {
                Ok(response) if is_transient(&response) => {
                    last_error = format!("HTTP {}", response.status);
                }
                Ok(response) => return parse(secret, &response),
                Err(SendError::Timeout) => {
                    last_error = SendError::Timeout.to_string();
                    self.transport.reset();
                }
                Err(error) => last_error = error.to_string(),
            }
        }
        result(
            WhitelistOutcome::Error,
            None,
            Some(secret.redact(&last_error)),
        )
    }
}

fn po0_url_on(base: &str, token: &str) -> String {
    format!("{base}/{}", encode_component(token))
}

fn add_url_on(base: &str, secret: &Secret) -> String {
    let url = format!("{}/add", po0_url_on(base, &secret.value));
    match secret.slot {
        Some(slot) => format!("{url}?slot={slot}"),
        None => url,
    }
}

#[cfg(test)]
fn po0_url(token: &str) -> String {
    po0_url_on(PO0_APIS[0], token)
}

#[cfg(test)]
fn add_url(secret: &Secret) -> String {
    add_url_on(PO0_APIS[0], secret)
}

fn pinned_elsewhere(body: &str) -> bool {
    body.to_ascii_lowercase().contains("pinned to another slot")
}

/// The API occasionally answers a bare 400 "Error" or a 5xx that succeeds a few seconds later;
/// a JSON error body (an invalid token) is final. Retrying add is safe: a listed exit is idempotent.
fn is_transient(response: &Response) -> bool {
    let status = response.status;
    if status >= 500 || status == 429 {
        return true;
    }
    if (200..300).contains(&status) || status == 403 {
        return false;
    }
    decode_map(&response.body).is_none()
}

fn result(
    outcome: WhitelistOutcome,
    ip: Option<String>,
    message: Option<String>,
) -> WhitelistResult {
    WhitelistResult {
        outcome,
        ip,
        message,
        at: util::now(),
    }
}

fn decode_map(body: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(body) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

pub fn parse(secret: &Secret, response: &Response) -> WhitelistResult {
    match secret.kind {
        WhitelistKind::Po0 => parse_po0(secret, response),
        WhitelistKind::Ggy => parse_ggy(secret, response),
    }
}

fn parse_po0(secret: &Secret, response: &Response) -> WhitelistResult {
    let status = response.status;
    if status == 403 && pinned_elsewhere(&response.body) {
        let data = decode_map(&response.body);
        let current = data.as_ref().and_then(|data| text(data.get("currentIp")));
        let message = data
            .as_ref()
            .and_then(|data| {
                ["message", "msg", "error"]
                    .iter()
                    .find_map(|name| text(data.get(*name)))
            })
            .unwrap_or_else(|| snippet(&response.body));
        return result(
            WhitelistOutcome::Applied,
            current,
            Some(secret.redact(&message)),
        );
    }
    let Some(data) = decode_map(&response.body) else {
        let message = format!("HTTP {status}: {}", snippet(&response.body));
        return result(WhitelistOutcome::Error, None, Some(secret.redact(&message)));
    };
    let current = text(data.get("currentIp"));
    if !(200..300).contains(&status) {
        let message = ["message", "msg", "error"]
            .iter()
            .find_map(|name| text(data.get(*name)))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return result(
            WhitelistOutcome::Rejected,
            current,
            Some(secret.redact(&message)),
        );
    }
    let Some(Value::Array(list)) = data.get("whitelist") else {
        let message = snippet(&response.body);
        return result(
            WhitelistOutcome::Error,
            current,
            Some(secret.redact(&message)),
        );
    };
    let listed = list.iter().any(|item| {
        let ip = match item {
            Value::Object(entry) => text(entry.get("ip")),
            other => text(Some(other)),
        };
        same_c24(ip.as_deref(), current.as_deref())
    });
    let outcome = if data.get("enabled") == Some(&Value::Bool(false)) {
        WhitelistOutcome::Disabled
    } else if listed {
        WhitelistOutcome::Applied
    } else {
        WhitelistOutcome::NotApplied
    };
    result(outcome, current, None)
}

fn parse_ggy(secret: &Secret, response: &Response) -> WhitelistResult {
    let status = response.status;
    let Some(body) = decode_map(&response.body) else {
        let message = format!("HTTP {status}: {}", snippet(&secret.redact(&response.body)));
        return result(WhitelistOutcome::Error, None, Some(message));
    };
    let data = body.get("data").and_then(Value::as_object);
    let cidr = data
        .and_then(|data| text(data.get("cidr")))
        .unwrap_or_default();
    let api_status = text(body.get("status")).unwrap_or_else(|| "200".into());
    if !(200..300).contains(&status) || api_status != "200" || cidr.is_empty() {
        let message = text(body.get("msg"))
            .or_else(|| text(body.get("message")))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return result(
            WhitelistOutcome::Rejected,
            None,
            Some(secret.redact(&message)),
        );
    }
    let removed = data
        .and_then(|data| text(data.get("removed_cidr")))
        .filter(|removed| !removed.is_empty())
        .map(|removed| format!("evicted {removed}"));
    result(WhitelistOutcome::Applied, Some(cidr), removed)
}

/// The server whitelists whole /24s and echoes entries as IPs or `x.x.x.0/24`.
pub fn same_c24(a: Option<&str>, b: Option<&str>) -> bool {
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
    let octets = |ip: &str| -> Vec<String> {
        ip.replace("/24", "")
            .split('.')
            .map(str::to_owned)
            .collect()
    };
    let (pa, pb) = (octets(a), octets(b));
    pa.len() == 4 && pb.len() == 4 && pa[..3] == pb[..3]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn po0() -> Secret {
        Secret::new("pgnfw_abcdefghijklmnop").unwrap()
    }

    fn ggy() -> Secret {
        Secret::new("https://api.guguyun.com/whitelist?token=ggysecret123456").unwrap()
    }

    fn reply(status: u16, body: &str) -> Response {
        Response {
            status,
            body: body.into(),
        }
    }

    #[test]
    fn po0_listed_exit_is_applied() {
        let body =
            r#"{"currentIp":"1.2.3.4","whitelist":[{"ip":"1.2.3.0/24","slot":1}],"limit":3}"#;
        let parsed = parse(&po0(), &reply(200, body));
        assert_eq!(parsed.outcome, WhitelistOutcome::Applied);
        assert_eq!(parsed.ip.as_deref(), Some("1.2.3.4"));
    }

    #[test]
    fn po0_missing_or_disabled() {
        let missing = r#"{"currentIp":"1.2.3.4","whitelist":["5.6.7.0/24"]}"#;
        assert_eq!(
            parse(&po0(), &reply(200, missing)).outcome,
            WhitelistOutcome::NotApplied
        );
        let disabled = r#"{"currentIp":"1.2.3.4","whitelist":[],"enabled":false}"#;
        assert_eq!(
            parse(&po0(), &reply(200, disabled)).outcome,
            WhitelistOutcome::Disabled
        );
    }

    #[test]
    fn po0_add_url_carries_a_slot() {
        let mut secret = po0();
        assert_eq!(
            add_url(&secret),
            "https://43.142.1.200/api/firewall/pgnfw_abcdefghijklmnop/add"
        );
        secret.slot = Some(0);
        assert_eq!(
            add_url(&secret),
            "https://43.142.1.200/api/firewall/pgnfw_abcdefghijklmnop/add?slot=0"
        );
        secret.slot = Some(4);
        assert!(add_url(&secret).ends_with("?slot=4"));
    }

    #[test]
    fn a_pin_conflict_counts_as_whitelisted() {
        let body = r#"{"message":"IP is already pinned to another slot","currentIp":"1.2.3.4"}"#;
        let parsed = parse(&po0(), &reply(403, body));
        assert_eq!(parsed.outcome, WhitelistOutcome::Applied);
        assert_eq!(parsed.ip.as_deref(), Some("1.2.3.4"));
        let upper = r#"{"message":"Pinned To Another Slot"}"#;
        assert_eq!(
            parse(&po0(), &reply(403, upper)).outcome,
            WhitelistOutcome::Applied
        );
        let plain = "IP is already pinned to another slot";
        assert_eq!(
            parse(&po0(), &reply(403, plain)).outcome,
            WhitelistOutcome::Applied
        );
        assert_eq!(
            parse(&po0(), &reply(403, r#"{"message":"invalid token"}"#)).outcome,
            WhitelistOutcome::Rejected
        );
    }

    #[test]
    fn po0_errors_never_echo_the_token() {
        let body = r#"{"message":"invalid token pgnfw_abcdefghijklmnop"}"#;
        let parsed = parse(&po0(), &reply(403, body));
        assert_eq!(parsed.outcome, WhitelistOutcome::Rejected);
        let message = parsed.message.unwrap();
        assert!(!message.contains("pgnfw_abcdefghijklmnop"), "{message}");
        assert!(message.contains(&po0().label()));
        assert_eq!(
            parse(&po0(), &reply(200, "oops")).outcome,
            WhitelistOutcome::Error
        );
    }

    #[test]
    fn ggy_reports_the_cidr_and_evictions() {
        let body = r#"{"status":200,"data":{"cidr":"1.2.3.0/24","removed_cidr":"9.9.9.0/24"}}"#;
        let parsed = parse(&ggy(), &reply(200, body));
        assert_eq!(parsed.outcome, WhitelistOutcome::Applied);
        assert_eq!(parsed.ip.as_deref(), Some("1.2.3.0/24"));
        assert_eq!(parsed.message.as_deref(), Some("evicted 9.9.9.0/24"));
        let quiet = r#"{"data":{"cidr":"1.2.3.0/24","removed_cidr":""}}"#;
        assert_eq!(parse(&ggy(), &reply(200, quiet)).message, None);
    }

    #[test]
    fn ggy_refusals() {
        let body = r#"{"status":"401","msg":"bad ggysecret123456"}"#;
        let parsed = parse(&ggy(), &reply(200, body));
        assert_eq!(parsed.outcome, WhitelistOutcome::Rejected);
        assert!(!parsed.message.unwrap().contains("ggysecret123456"));
    }

    #[test]
    fn transient_answers_are_retried() {
        assert!(is_transient(&reply(502, "{}")));
        assert!(is_transient(&reply(429, "{}")));
        assert!(is_transient(&reply(400, "Error")));
        assert!(!is_transient(&reply(400, r#"{"message":"bad"}"#)));
        assert!(!is_transient(&reply(403, "Forbidden")));
        assert!(!is_transient(&reply(200, "x")));
    }

    #[test]
    fn compares_by_slash_24() {
        assert!(same_c24(Some("1.2.3.4"), Some("1.2.3.0/24")));
        assert!(same_c24(Some("1.2.3.4"), Some("1.2.3.4")));
        assert!(!same_c24(Some("1.2.3.4"), Some("1.2.3.5")));
        assert!(!same_c24(Some("1.2.4.0/24"), Some("1.2.3.4")));
        assert!(!same_c24(None, Some("1.2.3.4")));
        assert!(!same_c24(Some(""), Some("")));
    }

    #[test]
    fn only_po0_falls_back_to_a_plain_socket() {
        use crate::model::{Platform, RouteMode};

        let proxy = "PROXY u:p@127.0.0.1:1";
        let route = RequestRoute::listener(proxy.into(), Platform::MacOs, RouteMode::Tun);
        assert_eq!(
            route.for_url(&po0_url("pgnfw_x")),
            format!("{proxy}; DIRECT")
        );
        assert_eq!(
            route.for_url(&po0_url_on(PO0_APIS[1], "pgnfw_x")),
            format!("{proxy}; DIRECT")
        );
        assert_eq!(route.for_url(&ggy().request_url()), proxy);
        assert_eq!(RequestRoute::Direct.for_url(&po0_url("pgnfw_x")), "DIRECT");
        assert_eq!(
            po0_url("pgnfw_a/b"),
            "https://43.142.1.200/api/firewall/pgnfw_a%2Fb"
        );
    }

    #[test]
    fn windows_tun_uses_only_the_direct_listener_for_po0() {
        use crate::model::{Platform, RouteMode};

        let proxy = "PROXY u:p@127.0.0.1:1";
        let url = po0_url("pgnfw_x");
        let tun = RequestRoute::listener(proxy.into(), Platform::Windows, RouteMode::Tun);
        assert_eq!(tun.for_url(&url), proxy);

        let system_proxy =
            RequestRoute::listener(proxy.into(), Platform::Windows, RouteMode::SystemProxy);
        assert_eq!(system_proxy.for_url(&url), format!("{proxy}; DIRECT"));
    }
}
