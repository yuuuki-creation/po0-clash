pub mod direct;
pub mod migrate;
pub mod nodes;
pub mod whitelist;

use crate::cmd::CmdResult;
use nodes::ManualNodeItem;
use whitelist::{WhitelistKind, WhitelistSnapshot};

#[tauri::command]
#[specta::specta]
pub async fn po0_get_whitelist() -> CmdResult<WhitelistSnapshot> {
    Ok(whitelist::manager().snapshot())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_set_whitelist_enabled(enabled: bool) -> CmdResult<WhitelistSnapshot> {
    whitelist::manager()
        .set_enabled(enabled)
        .map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_add_whitelist_entry(
    name: String,
    value: String,
    kind: Option<WhitelistKind>,
    slot: Option<u8>,
    interval_secs: Option<u32>,
) -> CmdResult<WhitelistSnapshot> {
    whitelist::manager()
        .add_entry(name, value, kind, slot, interval_secs)
        .map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_remove_whitelist_entry(id: String) -> CmdResult<WhitelistSnapshot> {
    whitelist::manager()
        .remove_entry(&id)
        .map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_poll_whitelist_now() -> CmdResult<WhitelistSnapshot> {
    Ok(whitelist::manager().poll_now().await)
}

#[tauri::command]
#[specta::specta]
pub async fn po0_list_manual_nodes() -> CmdResult<Vec<ManualNodeItem>> {
    nodes::list_nodes().map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_import_manual_nodes(
    text: String,
    switch_to_manual: bool,
) -> CmdResult<Vec<ManualNodeItem>> {
    nodes::import_links(text, switch_to_manual)
        .await
        .map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_rename_manual_node(
    index: usize,
    name: String,
) -> CmdResult<Vec<ManualNodeItem>> {
    nodes::rename_node(index, name)
        .await
        .map_err(|e| e.to_string().into())
}

#[tauri::command]
#[specta::specta]
pub async fn po0_delete_manual_node(index: usize) -> CmdResult<Vec<ManualNodeItem>> {
    nodes::delete_node(index).await.map_err(|e| e.to_string().into())
}
