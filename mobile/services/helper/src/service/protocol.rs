use http::uri::Authority;
use serde::{Deserialize, Serialize};

#[cfg(not(target_os = "linux"))]
const CORE_PIPE_PREFIX: &str = r"\\.\pipe\Po0ClashCore_";
#[cfg(target_os = "linux")]
const CORE_SOCKET_SUFFIX: &str = ".sock";

pub(super) const PROTOCOL_VERSION_HEADER: &str = "x-flclash-helper-protocol";
#[cfg(windows)]
pub(super) const PROTOCOL_VERSION: &str = "10";
#[cfg(not(windows))]
pub(super) const PROTOCOL_VERSION: &str = "7";
pub(super) const MAX_REQUEST_BODY_BYTES: u64 = 4096;

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct StartParams {
    pub address: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct StopParams {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PingParams {
    pub(super) core_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StartResponse {
    pub(super) session_id: String,
    pub(super) pid: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StopResponse {
    pub(super) session_id: String,
    pub(super) stopped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ErrorDetails {
    pub(super) os_error: i32,
}

#[derive(Serialize)]
pub(super) struct ErrorResponse {
    pub(super) code: &'static str,
    pub(super) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) details: Option<ErrorDetails>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StopDecision {
    NotRunning,
    Stop,
    SessionMismatch,
}

pub(super) fn is_allowed_host(host: Option<&str>) -> bool {
    host.is_none_or(|host| {
        host.parse::<Authority>().is_ok_and(|authority| {
            ["127.0.0.1", "localhost", env!("HELPER_SERVICE_NAME")]
                .iter()
                .any(|allowed| authority.host().eq_ignore_ascii_case(allowed))
        })
    })
}

pub(super) fn parse_ping_query(query: Option<&str>) -> Option<PingParams> {
    let query = query?;
    if query.is_empty() || query.contains('&') {
        return None;
    }
    let (key, value) = query.split_once('=')?;
    if key != "coreSha256" {
        return None;
    }
    let core_sha256 = percent_decode_form_value(value)?;
    Some(PingParams { core_sha256 })
}

fn percent_decode_form_value(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                if index + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_nibble(bytes[index + 1])?;
                let lo = hex_nibble(bytes[index + 2])?;
                decoded.push((hi << 4) | lo);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn is_allowed_core_address(address: &str) -> bool {
    let Some(suffix) = address.strip_prefix(CORE_PIPE_PREFIX) else {
        return false;
    };
    is_valid_session_id(suffix)
}

#[cfg(target_os = "linux")]
pub(super) fn is_allowed_core_address(address: &str) -> bool {
    let Some(name) = address.strip_suffix(CORE_SOCKET_SUFFIX) else {
        return false;
    };
    let Some((directory, id)) = name.rsplit_once('/') else {
        return false;
    };
    is_valid_session_id(id) && is_core_socket_directory(directory)
}

/// The app's private runtime directory, or the temp directory it falls back to
/// without one; `ensure_owner_socket` checks who owns what it finds there.
#[cfg(target_os = "linux")]
fn is_core_socket_directory(directory: &str) -> bool {
    if directory == "/tmp/po0-clash" {
        return true;
    }
    let Some(user) = directory
        .strip_prefix("/run/user/")
        .and_then(|rest| rest.strip_suffix("/po0-clash"))
    else {
        return false;
    };
    !user.is_empty() && user.len() <= 10 && user.bytes().all(|byte| byte.is_ascii_digit())
}

pub(super) fn is_valid_session_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_uses_lowercase_session_ownership() {
        assert_eq!(PROTOCOL_VERSION, if cfg!(windows) { "10" } else { "7" });
        assert!(is_valid_session_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_session_id("ABCDEF0123456789abcdef0123456789"));
        assert!(!is_valid_session_id("0123456789abcdef"));
    }

    #[test]
    fn ping_query_requires_only_core_sha256() {
        assert_eq!(
            parse_ping_query(Some("coreSha256=abc123")),
            Some(PingParams {
                core_sha256: "abc123".to_string()
            })
        );
        assert_eq!(
            parse_ping_query(Some("coreSha256=")),
            Some(PingParams {
                core_sha256: String::new()
            })
        );
        assert_eq!(parse_ping_query(None), None);
        assert_eq!(parse_ping_query(Some("")), None);
        assert_eq!(parse_ping_query(Some("coreSha256=abc&extra=1")), None);
        assert_eq!(parse_ping_query(Some("other=abc")), None);
        assert_eq!(parse_ping_query(Some("coreSha256=%ZZ")), None);
    }

    #[test]
    fn allowed_host_accepts_only_local_authorities() {
        assert!(is_allowed_host(None));
        assert!(is_allowed_host(Some("127.0.0.1:47890")));
        assert!(is_allowed_host(Some("localhost:47890")));
        assert!(is_allowed_host(Some(env!("HELPER_SERVICE_NAME"))));
        assert!(!is_allowed_host(Some("attacker.test:47890")));
        assert!(!is_allowed_host(Some("127.0.0.1.evil.test")));
        assert!(!is_allowed_host(Some("[invalid")));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn only_accepts_random_core_pipe_namespace() {
        assert!(is_allowed_core_address(
            r"\\.\pipe\Po0ClashCore_0123456789abcdef0123456789abcdef"
        ));
        assert!(!is_allowed_core_address(r"\\.\pipe\Po0ClashCore"));
        assert!(!is_allowed_core_address(
            r"\\.\pipe\Other_0123456789abcdef0123456789abcdef"
        ));
        assert!(!is_allowed_core_address(
            r"\\.\pipe\Po0ClashCore_0123456789abcdef"
        ));
        assert!(!is_allowed_core_address(
            r"\\.\pipe\Po0ClashCore_0123456789abcdef0123456789abcdeg"
        ));
        assert!(!is_allowed_core_address(
            r"\\.\pipe\Po0ClashCore_ABCDEF0123456789abcdef0123456789"
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_accepts_random_core_socket_namespace() {
        let id = "0123456789abcdef0123456789abcdef";
        assert!(is_allowed_core_address(&format!(
            "/run/user/1000/po0-clash/{id}.sock"
        )));
        assert!(is_allowed_core_address(&format!(
            "/tmp/po0-clash/{id}.sock"
        )));
        assert!(!is_allowed_core_address("/tmp/po0-clashSocket_4821.sock"));
        assert!(!is_allowed_core_address(&format!("/tmp/{id}.sock")));
        assert!(!is_allowed_core_address(&format!("/tmp/po0-clash/{id}")));
        assert!(!is_allowed_core_address(&format!(
            "/run/user//po0-clash/{id}.sock"
        )));
        assert!(!is_allowed_core_address(&format!(
            "/run/user/1000/../po0-clash/{id}.sock"
        )));
        assert!(!is_allowed_core_address(&format!(
            "/run/user/1000/po0-clash/x/{id}.sock"
        )));
        assert!(!is_allowed_core_address(&format!(
            "/run/user/1000/Other/{id}.sock"
        )));
        assert!(!is_allowed_core_address(
            "/run/user/1000/po0-clash/0123456789abcdef.sock"
        ));
        assert!(!is_allowed_core_address(
            "/run/user/1000/po0-clash/ABCDEF0123456789abcdef0123456789.sock"
        ));
    }
}
