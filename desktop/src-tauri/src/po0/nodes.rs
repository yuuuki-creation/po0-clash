use crate::config::{Config, IProfiles, PrfItem};
use crate::core::{CoreManager, notify::{Refresh, announce}};
use crate::utils::dirs;
use anyhow::{Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub const MANUAL_NODES_UID: &str = "po0_manual_nodes";
pub const MANUAL_NODES_YAML: &str = "po0-nodes.yaml";
pub const MANUAL_NODES_LINKS: &str = "po0-nodes.links";
pub const MANUAL_NODES_NAME: &str = "Manual Nodes";

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ManualNodeItem {
    pub index: usize,
    pub name: String,
    pub protocol: String,
    pub link: String,
}

fn links_path() -> Result<PathBuf> {
    Ok(dirs::app_profiles_dir()?.join(MANUAL_NODES_LINKS))
}

fn yaml_path() -> Result<PathBuf> {
    Ok(dirs::app_profiles_dir()?.join(MANUAL_NODES_YAML))
}

pub fn render_manual_nodes_yaml() -> String {
    format!(
        r#"mixed-port: 7897
allow-lan: false
mode: rule
log-level: info
proxy-providers:
  po0-nodes:
    type: file
    path: ./profiles/{MANUAL_NODES_LINKS}
    health-check:
      enable: true
      url: https://www.gstatic.com/generate_204
      interval: 300
proxy-groups:
  - name: PROXY
    type: select
    proxies:
      - DIRECT
    use:
      - po0-nodes
rules:
  - MATCH,PROXY
"#
    )
}

pub fn is_supported_scheme(link: &str) -> bool {
    let scheme = link_scheme(link);
    matches!(
        scheme.as_str(),
        "vmess"
            | "vless"
            | "ss"
            | "ssr"
            | "trojan"
            | "hysteria"
            | "hysteria2"
            | "hy2"
            | "hysteria2+realm"
            | "hy2+realm"
            | "tuic"
            | "anytls"
            | "socks"
            | "socks5"
            | "socks5h"
            | "http"
            | "https"
    )
}

pub fn link_scheme(link: &str) -> String {
    link.split_once("://")
        .map_or_else(String::new, |(s, _)| s.to_ascii_lowercase())
}

fn decode_b64(body: &str) -> Option<Vec<u8>> {
    let body = body.trim();
    let engines = if body.len().is_multiple_of(4) {
        [STANDARD, URL_SAFE]
    } else {
        [STANDARD_NO_PAD, URL_SAFE_NO_PAD]
    };
    engines.iter().find_map(|engine| engine.decode(body).ok())
}

fn fragment(link: &str) -> String {
    let Some((_, raw)) = link.split_once('#') else {
        return String::new();
    };
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map(|s| s.into_owned())
        .unwrap_or_else(|_| raw.to_owned())
}

fn base_name(link: &str) -> String {
    let Some((_, body)) = link.split_once("://") else {
        return String::new();
    };
    match link_scheme(link).as_str() {
        "vmess" => decode_b64(body)
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|v| v.get("ps").and_then(serde_json::Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| fragment(link)),
        "ssr" => decode_b64(body)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| {
                let (_, query) = text.split_once("/?")?;
                let remarks = query.split('&').find_map(|p| p.strip_prefix("remarks="))?;
                let bytes = URL_SAFE_NO_PAD
                    .decode(remarks.replace('+', "-").replace('/', "_"))
                    .ok()?;
                String::from_utf8(bytes).ok()
            })
            .unwrap_or_default(),
        _ => fragment(link),
    }
}

fn rename_link(link: &str, new_name: &str) -> Option<String> {
    let (scheme_text, body) = link.split_once("://")?;
    match link_scheme(link).as_str() {
        "vmess" => {
            if let Some(bytes) = decode_b64(body)
                && let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes)
                && let Some(obj) = value.as_object_mut()
            {
                obj.insert("ps".into(), serde_json::Value::String(new_name.to_owned()));
                return Some(format!("{scheme_text}://{}", STANDARD.encode(value.to_string())));
            }
            let base = link.split_once('#').map_or(link, |(b, _)| b);
            let encoded = percent_encoding::utf8_percent_encode(new_name, percent_encoding::NON_ALPHANUMERIC);
            Some(format!("{base}#{encoded}"))
        }
        "ssr" => {
            let text = String::from_utf8(decode_b64(body)?).ok()?;
            let (head, query) = text.split_once("/?")?;
            let mut params: Vec<String> = query
                .split('&')
                .filter(|pair| !pair.is_empty() && !pair.starts_with("remarks="))
                .map(str::to_owned)
                .collect();
            params.push(format!("remarks={}", URL_SAFE_NO_PAD.encode(new_name)));
            let rebuilt = format!("{head}/?{}", params.join("&"));
            Some(format!("{scheme_text}://{}", URL_SAFE_NO_PAD.encode(rebuilt)))
        }
        _ => {
            let base = link.split_once('#').map_or(link, |(b, _)| b);
            let encoded = percent_encoding::utf8_percent_encode(new_name, percent_encoding::NON_ALPHANUMERIC);
            Some(format!("{base}#{encoded}"))
        }
    }
}

pub fn extract_links(input: &str) -> Vec<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let direct: Vec<String> = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && is_supported_scheme(line))
        .map(str::to_owned)
        .collect();
    if !direct.is_empty() {
        return direct;
    }
    if let Some(decoded) = decode_b64(trimmed)
        && let Ok(text) = String::from_utf8(decoded)
    {
        return text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && is_supported_scheme(line))
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

pub fn read_links() -> Result<Vec<String>> {
    let path = links_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(&path)?;
    Ok(content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && is_supported_scheme(line))
        .map(str::to_owned)
        .collect())
}

pub fn write_links_file(links: &[String]) -> Result<()> {
    let dir = dirs::app_profiles_dir()?;
    fs::create_dir_all(&dir)?;
    let mut text = links.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    fs::write(links_path()?, text)?;
    fs::write(yaml_path()?, render_manual_nodes_yaml())?;
    Ok(())
}

pub fn list_nodes() -> Result<Vec<ManualNodeItem>> {
    let links = read_links()?;
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::with_capacity(links.len());
    for (index, link) in links.into_iter().enumerate() {
        let protocol = link_scheme(&link);
        let raw_name = base_name(&link);
        let base = if raw_name.is_empty() {
            format!("{protocol}-{}", index + 1)
        } else {
            raw_name
        };
        let name = match seen.get_mut(&base) {
            Some(count) => {
                *count += 1;
                format!("{base}-{:02}", *count)
            }
            None => {
                seen.insert(base.clone(), 0);
                base
            }
        };
        out.push(ManualNodeItem {
            index,
            name,
            protocol,
            link,
        });
    }
    Ok(out)
}

pub fn ensure_profile_entry(profiles: &mut IProfiles, select_if_empty: bool) {
    let items = profiles.items.get_or_insert_with(Vec::new);
    let exists = items
        .iter()
        .any(|item| item.uid.as_deref() == Some(MANUAL_NODES_UID));
    if !exists {
        items.push(PrfItem {
            uid: Some(MANUAL_NODES_UID.into()),
            itype: Some("local".into()),
            name: Some(MANUAL_NODES_NAME.into()),
            file: Some(MANUAL_NODES_YAML.into()),
            desc: Some("po0-clash manual share-link nodes".into()),
            updated: Some(chrono::Local::now().timestamp() as usize),
            ..PrfItem::default()
        });
    }
    if select_if_empty && profiles.current.is_none() {
        profiles.current = Some(MANUAL_NODES_UID.into());
    }
}

async fn sync_profile_and_reload(select_manual: bool) -> Result<()> {
    let profiles = Config::profiles().await;
    let mut updated = (**profiles.latest_arc()).clone();
    ensure_profile_entry(&mut updated, false);
    if select_manual {
        updated.current = Some(MANUAL_NODES_UID.into());
    }
    let is_active = updated.current.as_deref() == Some(MANUAL_NODES_UID);
    crate::config::profiles::save_profiles(&updated).await?;
    profiles.edit_draft(|draft| *draft = updated);
    profiles.apply();
    drop(profiles);

    announce(Refresh::Profiles);
    if is_active {
        let _ = CoreManager::global().update_config_forced().await;
    }
    Ok(())
}

pub async fn import_links(raw_text: String, switch_to_manual: bool) -> Result<Vec<ManualNodeItem>> {
    let incoming = extract_links(&raw_text);
    if incoming.is_empty() {
        bail!("No valid proxy share links found");
    }
    let mut existing = read_links()?;
    for link in incoming {
        if !existing.contains(&link) {
            existing.push(link);
        }
    }
    write_links_file(&existing)?;
    sync_profile_and_reload(switch_to_manual).await?;
    list_nodes()
}

pub async fn rename_node(index: usize, new_name: String) -> Result<Vec<ManualNodeItem>> {
    let name = new_name.trim();
    if name.is_empty() {
        bail!("Node name cannot be empty");
    }
    let mut links = read_links()?;
    let Some(slot) = links.get_mut(index) else {
        bail!("Node index out of range");
    };
    let Some(updated) = rename_link(slot, name) else {
        bail!("Unable to rename this node link");
    };
    *slot = updated;
    write_links_file(&links)?;
    sync_profile_and_reload(false).await?;
    list_nodes()
}

pub async fn delete_node(index: usize) -> Result<Vec<ManualNodeItem>> {
    let mut links = read_links()?;
    if index >= links.len() {
        bail!("Node index out of range");
    }
    links.remove(index);
    write_links_file(&links)?;
    sync_profile_and_reload(false).await?;
    list_nodes()
}
