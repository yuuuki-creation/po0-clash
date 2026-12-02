use std::net::IpAddr;

use serde_json::Value;

use crate::engine::Controller;
use crate::error::{CoreError, Result};
use crate::model::{DnsAnswer, RuleMatch};
use crate::util;

/// A host taken from a domain, an IP, or a URL, plus the IP when the host is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchTarget {
    pub host: String,
    pub ip: Option<String>,
}

pub fn parse_match_target(input: &str) -> Result<MatchTarget> {
    let host = host_of(input.trim());
    if host.is_empty() {
        return Err(CoreError::Invalid("enter a domain, IP, or URL".into()));
    }
    let ip = host.parse::<IpAddr>().ok().map(|ip| ip.to_string());
    Ok(MatchTarget {
        host: ip.clone().unwrap_or(host),
        ip,
    })
}

pub fn query(
    controller: &Controller,
    target: &MatchTarget,
    fake_ip_range: &str,
) -> Result<RuleMatch> {
    let mut path = format!("/rules/match?name={}", util::encode_component(&target.host));
    if let Some(ip) = &target.ip {
        path.push_str("&ip=");
        path.push_str(&util::encode_component(ip));
    }
    let mut matched = read_match(&controller.json("GET", &path, None)?)?;
    if target.ip.is_none() {
        matched.dns_answers = dns_answers(controller, &target.host, fake_ip_range);
    }
    Ok(matched)
}

fn host_of(input: &str) -> String {
    let rest = input
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(input);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let rest = rest.rsplit_once('@').map(|(_, host)| host).unwrap_or(rest);
    let host = if let Some(inside) = rest.strip_prefix('[') {
        inside
            .split_once(']')
            .map(|(host, _)| host)
            .unwrap_or(inside)
    } else {
        match rest.rsplit_once(':') {
            Some((host, port))
                if !host.is_empty()
                    && !host.contains(':')
                    && !port.is_empty()
                    && port.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                host
            }
            _ => rest,
        }
    };
    host.trim().trim_end_matches('.').to_owned()
}

fn read_match(value: &Value) -> Result<RuleMatch> {
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mode = text("mode");
    let proxy = text("proxy");
    if mode.is_empty() && proxy.is_empty() {
        return Err(CoreError::Engine("rule match response is empty".into()));
    }
    let chains = value
        .get("chains")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(RuleMatch {
        host: text("host"),
        destination_ip: text("destinationIp"),
        resolved: value
            .get("resolved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        rule_index: value
            .get("ruleIndex")
            .and_then(Value::as_i64)
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
        rule_type: text("ruleType"),
        rule_payload: text("rulePayload"),
        proxy,
        chains,
        mode,
        match_fallback: value
            .get("matchFallback")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        dns_answers: None,
    })
}

fn dns_answers(controller: &Controller, name: &str, fake_ip_range: &str) -> Option<Vec<DnsAnswer>> {
    let mut answers = Vec::new();
    let mut saw = false;
    for kind in ["A", "AAAA"] {
        let path = format!(
            "/dns/query?name={}&type={kind}",
            util::encode_component(name)
        );
        let Ok(value) = controller.json("GET", &path, None) else {
            continue;
        };
        saw = true;
        let Some(records) = value.get("Answer").and_then(Value::as_array) else {
            continue;
        };
        for record in records {
            let data = record
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            answers.push(DnsAnswer {
                name: record
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                record_type: record_type(record),
                fake_ip: ip_in_cidr(&data, fake_ip_range),
                data,
            });
        }
    }
    saw.then_some(answers)
}

fn record_type(record: &Value) -> String {
    match record.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Number(kind)) => match kind.as_u64() {
            Some(1) => "A".into(),
            Some(28) => "AAAA".into(),
            Some(5) => "CNAME".into(),
            Some(other) => other.to_string(),
            None => String::new(),
        },
        _ => String::new(),
    }
}

fn ip_in_cidr(address: &str, cidr: &str) -> bool {
    let Some((base, bits)) = cidr.split_once('/') else {
        return false;
    };
    let (Ok(bits), Ok(base), Ok(address)) = (
        bits.parse::<u32>(),
        base.parse::<IpAddr>(),
        address.parse::<IpAddr>(),
    ) else {
        return false;
    };
    match (address, base) {
        (IpAddr::V4(address), IpAddr::V4(base)) if bits <= 32 => {
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            (u32::from(address) & mask) == (u32::from(base) & mask)
        }
        (IpAddr::V6(address), IpAddr::V6(base)) if bits <= 128 => {
            let mask = if bits == 0 {
                0
            } else {
                u128::MAX << (128 - bits)
            };
            (u128::from(address) & mask) == (u128::from(base) & mask)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_target_reads_the_host_out_of_a_url() {
        let target = parse_match_target("https://user:pass@example.com:8443/a/b?x=1#y").unwrap();
        assert_eq!(target.host, "example.com");
        assert_eq!(target.ip, None);
    }

    #[test]
    fn match_target_drops_a_port_and_a_trailing_dot() {
        let target = parse_match_target("example.com.:443").unwrap();
        assert_eq!(target.host, "example.com");
        assert_eq!(target.ip, None);
    }

    #[test]
    fn match_target_treats_an_ip_url_as_an_ip() {
        let target = parse_match_target("https://192.0.2.10/x").unwrap();
        assert_eq!(target.host, "192.0.2.10");
        assert_eq!(target.ip.as_deref(), Some("192.0.2.10"));
    }

    #[test]
    fn match_target_reads_a_bracketed_ipv6_url() {
        let target = parse_match_target("https://[2001:db8::1]:443/x").unwrap();
        assert_eq!(target.host, "2001:db8::1");
        assert_eq!(target.ip.as_deref(), Some("2001:db8::1"));
    }

    #[test]
    fn match_target_rejects_blank_input() {
        assert!(matches!(
            parse_match_target("   "),
            Err(CoreError::Invalid(_))
        ));
    }

    #[test]
    fn an_address_inside_the_fake_ip_range_is_marked() {
        assert!(ip_in_cidr("198.18.1.2", "198.18.0.1/16"));
        assert!(!ip_in_cidr("1.1.1.1", "198.18.0.1/16"));
        assert!(!ip_in_cidr("example.com", "198.18.0.1/16"));
        assert!(!ip_in_cidr("2001:db8::1", "198.18.0.1/16"));
    }
}
