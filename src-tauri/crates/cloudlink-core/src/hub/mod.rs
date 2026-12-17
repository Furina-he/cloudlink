//! P13a–b 自托管 Hub 协议、加密凭据库、双向同步、离机 SSH、云平台官方 API 适配器与反向挂载客户端（PRD §8.8.5）。

pub mod client;
pub mod cloud_api;
pub mod crypto;
pub mod deploy;
pub mod protocol;
pub mod server;
pub mod ssh_offline;
pub mod sync;

use url::Url;

use crate::error::{AppError, Result};
use crate::model::misc::IpcErrorId;

/// 规范化 Hub 根地址（仅允许 `https://`，或在测试/本机回环时允许 `http://127.0.0.1` / `http://localhost`）。
pub fn normalize_hub_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::ipc(IpcErrorId::HubPairFailed));
    }
    let parsed = Url::parse(trimmed).map_err(|_| AppError::ipc(IpcErrorId::HubPairFailed))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::ipc(IpcErrorId::HubPairFailed))?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => return Err(AppError::ipc(IpcErrorId::HubPairFailed)),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::ipc(IpcErrorId::HubPairFailed));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(AppError::ipc(IpcErrorId::HubPairFailed));
    }
    Ok(trimmed.to_string())
}

/// 将规范化的 HTTP(S) Hub 根地址转为反向挂载 WebSocket 地址（`wss://.../hub/desktop/ws`）。
pub fn hub_ws_url(hub_url: &str) -> Result<String> {
    let norm = normalize_hub_url(hub_url)?;
    let ws = if let Some(rest) = norm.strip_prefix("https://") {
        format!("wss://{rest}/hub/desktop/ws")
    } else if let Some(rest) = norm.strip_prefix("http://") {
        format!("ws://{rest}/hub/desktop/ws")
    } else {
        return Err(AppError::ipc(IpcErrorId::HubPairFailed));
    };
    Ok(ws)
}
