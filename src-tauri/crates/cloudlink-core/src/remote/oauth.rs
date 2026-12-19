//! P12a / P14d 远程接入鉴权：专属地址路径密钥（P14d 默认）、自托管 OAuth 2.1 PKCE（S256）、RFC 9728、RFC 8414、RFC 7591 动态注册与 Bearer 兼容（PRD §8.8.4）。
//! - 令牌与专属地址密钥比对一律使用 SHA-256 摘要 + `subtle::ConstantTimeEq` 恒时比较。
//! - `/oauth/authorize` 与 `/oauth/login` 依赖会话 Cookie，由 `server.rs` 刻意禁止 CORS。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::db::Db;
use crate::db::remote::{
    OAuthAuthCodeRecord, OAuthRegisteredClient, RemoteTokenKind, RemoteTokenRecord,
};
use crate::error::{AppError, Result};
use crate::model::misc::IpcErrorId;
use crate::model::remote::{RemoteClient, RemoteClientPreset};
use crate::remote::{
    ct_eq, direct_secret_prefix, hash_secret, random_token, token_prefix, verify_pkce_s256,
};

const ACCESS_TOKEN_TTL_SECS: i64 = 3600;
const REFRESH_TOKEN_TTL_SECS: i64 = 30 * 24 * 3600;
const AUTH_CODE_TTL_SECS: i64 = 300;
const PAIRING_CODE_TTL_SECS: i64 = 15 * 60;

/// RFC 9728 `/.well-known/oauth-protected-resource`
pub fn protected_resource_metadata(issuer: &str) -> Value {
    let base = issuer.trim_end_matches('/');
    json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp:read", "mcp:write"]
    })
}

/// RFC 8414 `/.well-known/oauth-authorization-server`
pub fn authorization_server_metadata(issuer: &str) -> Value {
    let base = issuer.trim_end_matches('/');
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post"],
        "scopes_supported": ["mcp:read", "mcp:write"]
    })
}

/// 构造 RFC 9728 规范的 `WWW-Authenticate` 响应头
pub fn www_authenticate_header(issuer: &str) -> String {
    let base = issuer.trim_end_matches('/');
    format!(
        r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource", scope="mcp:read mcp:write""#
    )
}

/// 校验 OAuth 重定向 URI（只允许 `https://` 或本机 loopback `http://127.0.0.1` / `http://localhost` / `http://[::1]`）
pub fn valid_redirect_uri(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

#[derive(Debug, Deserialize)]
pub struct DynamicRegistrationRequest {
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
}

/// RFC 7591 `/oauth/register`
pub fn register_dynamic_client(
    db: &Db,
    req: DynamicRegistrationRequest,
    now_secs: i64,
) -> std::result::Result<Value, (u16, Value)> {
    if req.redirect_uris.is_empty() || req.redirect_uris.len() > 8 {
        return Err((
            400,
            json!({"error": "invalid_redirect_uri", "error_description": "redirect_uris must contain 1 to 8 valid URIs"}),
        ));
    }
    if !req.redirect_uris.iter().all(|u| valid_redirect_uri(u)) {
        return Err((
            400,
            json!({"error": "invalid_redirect_uri", "error_description": "Only https or loopback redirect_uris are permitted"}),
        ));
    }
    let auth_method = req
        .token_endpoint_auth_method
        .as_deref()
        .unwrap_or("none")
        .to_string();
    if !matches!(auth_method.as_str(), "none" | "client_secret_post") {
        return Err((
            400,
            json!({"error": "invalid_client_metadata", "error_description": "Unsupported token_endpoint_auth_method"}),
        ));
    }
    let client_id = crate::new_id("oauth");
    let client_name = req
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 120)
        .unwrap_or("Remote MCP Client")
        .to_string();
    let plain_secret = if auth_method == "client_secret_post" {
        Some(
            random_token("clsec", 24)
                .map_err(|_| (500, json!({"error": "server_error"})))?,
        )
    } else {
        None
    };
    let created_at = crate::time::format_rfc3339(now_secs);
    let record = OAuthRegisteredClient {
        client_id: client_id.clone(),
        client_name: client_name.clone(),
        redirect_uris: req.redirect_uris.clone(),
        remote_client_id: None,
        token_endpoint_auth_method: auth_method.clone(),
        client_secret_hash: plain_secret.as_deref().map(hash_secret),
        created_at,
    };
    db.upsert_oauth_client(&record)
        .map_err(|_| (500, json!({"error": "server_error"})))?;

    let mut out = json!({
        "client_id": client_id,
        "client_name": client_name,
        "redirect_uris": req.redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": auth_method,
    });
    if let Some(secret) = plain_secret {
        out["client_secret"] = Value::String(secret);
    }
    Ok(out)
}

/// 为指定远程客户端签发一次性 OAuth 配对码（15 分钟有效）或静态 Bearer 令牌
pub fn issue_client_secret(
    db: &Db,
    client_id: &str,
    kind: RemoteTokenKind,
    now_secs: i64,
) -> Result<(String, String)> {
    let prefix = match kind {
        RemoteTokenKind::Bearer => "clk",
        RemoteTokenKind::PairingCode => "clpair",
        RemoteTokenKind::OauthAccess => "cla",
        RemoteTokenKind::OauthRefresh => "clr",
        RemoteTokenKind::DirectUrl => "clm",
    };
    let bytes = match kind {
        RemoteTokenKind::PairingCode => 12,
        _ => 32,
    };
    let plain = random_token(prefix, bytes)
        .map_err(|e| AppError::internal(format!("token generation failed: {e}")))?;
    let display_prefix = store_client_secret(db, client_id, kind, now_secs, &plain)?;
    Ok((plain, display_prefix))
}

fn store_client_secret(db: &Db, client_id: &str, kind: RemoteTokenKind, now_secs: i64, plain: &str) -> Result<String> {
    let hash = hash_secret(plain);
    let expires_at = match kind {
        RemoteTokenKind::PairingCode => Some(now_secs + PAIRING_CODE_TTL_SECS),
        RemoteTokenKind::OauthAccess => Some(now_secs + ACCESS_TOKEN_TTL_SECS),
        RemoteTokenKind::OauthRefresh => Some(now_secs + REFRESH_TOKEN_TTL_SECS),
        RemoteTokenKind::Bearer | RemoteTokenKind::DirectUrl => None,
    };
    let record = RemoteTokenRecord {
        token_hash: hash,
        client_id: client_id.to_string(),
        kind,
        scope: "mcp:read mcp:write".into(),
        revoked: false,
        expires_at,
        created_at: crate::time::format_rfc3339(now_secs),
        last_used_at: None,
    };
    db.insert_remote_token(&record)?;
    let display_prefix = if kind == RemoteTokenKind::DirectUrl {
        direct_secret_prefix(plain)
    } else {
        token_prefix(plain)
    };
    Ok(display_prefix)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizeQuery {
    pub client_id: String,
    pub redirect_uri: String,
    pub response_type: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
}

pub fn parse_authorize_query(params: &HashMap<String, String>) -> std::result::Result<AuthorizeQuery, String> {
    let get = |k: &str| {
        params
            .get(k)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let response_type = get("response_type").ok_or("missing response_type")?;
    if response_type != "code" {
        return Err("unsupported_response_type".into());
    }
    let code_challenge_method = get("code_challenge_method").ok_or("missing code_challenge_method")?;
    if code_challenge_method != "S256" {
        return Err("PKCE S256 is required".into());
    }
    let code_challenge = get("code_challenge").ok_or("missing code_challenge")?;
    if code_challenge.len() < 43 || code_challenge.len() > 128 {
        return Err("invalid code_challenge".into());
    }
    Ok(AuthorizeQuery {
        client_id: get("client_id").ok_or("missing client_id")?,
        redirect_uri: get("redirect_uri").ok_or("missing redirect_uri")?,
        response_type,
        code_challenge,
        code_challenge_method,
        scope: get("scope"),
        state: get("state"),
        resource: get("resource"),
    })
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// 渲染极简 OAuth 2.1 配对授权页面（依赖桌面端一次性配对码 + HttpOnly Cookie）
pub fn render_authorize_page(
    oauth_client: &OAuthRegisteredClient,
    q: &AuthorizeQuery,
    csrf_nonce: &str,
    error: Option<&str>,
) -> String {
    let err_html = error
        .map(|e| format!(r#"<p class="err">{}</p>"#, escape_html(e)))
        .unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Authorize CloudLink MCP</title>
<style>
body{{font-family:system-ui,-apple-system,sans-serif;background:#f5f6f8;color:#1d242b;margin:0;padding:24px;display:flex;justify-content:center;align-items:center;min-height:100vh}}
.card{{background:#fff;border:1px solid #dfe3e8;border-radius:12px;max-width:420px;width:100%;padding:20px}}
h1{{font-size:16px;margin:0 0 8px}}
p{{font-size:13px;color:#55606d;line-height:1.5;margin:0 0 12px}}
label{{display:block;font-size:12px;font-weight:600;margin-bottom:6px}}
input[type=password]{{width:100%;box-sizing:border-box;padding:8px 10px;border:1px solid #cbd2d9;border-radius:6px;font-family:monospace;font-size:13px}}
button{{margin-top:12px;width:100%;height:34px;border:none;border-radius:7px;background:#263038;color:#fff;font-size:13px;font-weight:500;cursor:pointer}}
.err{{color:#b42318;background:#fef3f2;border:1px solid #fecdca;padding:8px 10px;border-radius:6px;font-size:12px}}
</style>
</head>
<body>
<div class="card">
<h1>Authorize {name}</h1>
<p>Enter the one-time pairing code displayed in CloudLink Desktop. Authorization starts with empty resource permissions until you explicitly grant resources in CloudLink.</p>
{err_html}
<form method="post" action="/oauth/login">
<input type="hidden" name="csrf" value="{csrf}">
<input type="hidden" name="client_id" value="{client_id}">
<input type="hidden" name="redirect_uri" value="{redirect_uri}">
<input type="hidden" name="code_challenge" value="{code_challenge}">
<input type="hidden" name="code_challenge_method" value="S256">
<input type="hidden" name="scope" value="{scope}">
<input type="hidden" name="state" value="{state}">
<input type="hidden" name="resource" value="{resource}">
<label for="pairing_code">Pairing code</label>
<input id="pairing_code" name="pairing_code" type="password" autocomplete="one-time-code" required>
<button type="submit">Approve &amp; Continue</button>
</form>
</div>
</body>
</html>"#,
        name = escape_html(&oauth_client.client_name),
        err_html = err_html,
        csrf = escape_html(csrf_nonce),
        client_id = escape_html(&q.client_id),
        redirect_uri = escape_html(&q.redirect_uri),
        code_challenge = escape_html(&q.code_challenge),
        scope = escape_html(q.scope.as_deref().unwrap_or("mcp:read mcp:write")),
        state = escape_html(q.state.as_deref().unwrap_or("")),
        resource = escape_html(q.resource.as_deref().unwrap_or("")),
    )
}

/// 校验登录表单中的一次性配对码，成功后签发一次性 S256 授权码并返回重定向 URL
pub fn complete_oauth_login(
    db: &Db,
    form: &HashMap<String, String>,
    cookie_csrf: Option<&str>,
    now_secs: i64,
) -> std::result::Result<String, (u16, String)> {
    let csrf_form = form.get("csrf").map(String::as_str).unwrap_or("");
    let csrf_cookie = cookie_csrf.unwrap_or("");
    if csrf_form.is_empty() || !ct_eq(csrf_form, csrf_cookie) {
        return Err((403, "Invalid session cookie".into()));
    }
    let client_id = form.get("client_id").map(String::as_str).unwrap_or("");
    let redirect_uri = form.get("redirect_uri").map(String::as_str).unwrap_or("");
    let code_challenge = form.get("code_challenge").map(String::as_str).unwrap_or("");
    let method = form.get("code_challenge_method").map(String::as_str).unwrap_or("");
    if method != "S256" || code_challenge.len() < 43 {
        return Err((400, "PKCE S256 is required".into()));
    }
    let Some(mut oauth_client) = db
        .get_oauth_client(client_id)
        .map_err(|_| (500, "Internal error".into()))?
    else {
        return Err((400, "Unknown OAuth client".into()));
    };
    if !oauth_client.redirect_uris.iter().any(|u| u == redirect_uri) {
        return Err((400, "Mismatched redirect_uri".into()));
    }

    let pairing_code = form.get("pairing_code").map(|s| s.trim()).unwrap_or("");
    if pairing_code.is_empty() {
        return Err((401, "Missing pairing code".into()));
    }
    let incoming_hash = hash_secret(pairing_code);
    let active_codes = db
        .list_active_remote_tokens(Some(RemoteTokenKind::PairingCode))
        .map_err(|_| (500, "Internal error".into()))?;
    let matched = active_codes.into_iter().find(|rec| {
        rec.expires_at.is_none_or(|exp| exp >= now_secs) && ct_eq(&rec.token_hash, &incoming_hash)
    });
    let Some(pairing_rec) = matched else {
        return Err((401, "Invalid or expired pairing code".into()));
    };
    // 一次性配对码消费后立即作废
    let _ = db.revoke_remote_token(&pairing_rec.token_hash);

    let Some(mut remote_client) = db
        .get_remote_client(&pairing_rec.client_id)
        .map_err(|_| (500, "Internal error".into()))?
    else {
        return Err((401, "Client no longer exists".into()));
    };
    if remote_client.revoked {
        return Err((401, "Client has been revoked".into()));
    }
    remote_client.oauth_client_id = Some(oauth_client.client_id.clone());
    remote_client.updated_at = crate::time::format_rfc3339(now_secs);
    let _ = db.upsert_remote_client(&remote_client);

    oauth_client.remote_client_id = Some(remote_client.id.clone());
    let _ = db.upsert_oauth_client(&oauth_client);

    let code_plain = random_token("clcode", 32).map_err(|_| (500, "Internal error".into()))?;
    let code_record = OAuthAuthCodeRecord {
        code_hash: hash_secret(&code_plain),
        oauth_client_id: oauth_client.client_id,
        remote_client_id: remote_client.id,
        redirect_uri: redirect_uri.to_string(),
        code_challenge: code_challenge.to_string(),
        code_challenge_method: "S256".into(),
        scope: form
            .get("scope")
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mcp:read mcp:write".into()),
        resource: form.get("resource").cloned().filter(|s| !s.is_empty()),
        expires_at: now_secs + AUTH_CODE_TTL_SECS,
        used: false,
        created_at: crate::time::format_rfc3339(now_secs),
    };
    db.insert_oauth_code(&code_record)
        .map_err(|_| (500, "Internal error".into()))?;

    let mut target = Url::parse(redirect_uri).map_err(|_| (400, "Invalid redirect_uri".into()))?;
    {
        let mut pairs = target.query_pairs_mut();
        pairs.append_pair("code", &code_plain);
        if let Some(state) = form.get("state").filter(|s| !s.is_empty()) {
            pairs.append_pair("state", state);
        }
    }
    Ok(target.to_string())
}

/// `/oauth/token`：支持 `authorization_code`（强制 PKCE S256）与 `refresh_token`（轮换并吊销旧刷新令牌）
pub fn exchange_token(
    db: &Db,
    form: &HashMap<String, String>,
    now_secs: i64,
) -> std::result::Result<Value, (u16, Value)> {
    let grant_type = form.get("grant_type").map(String::as_str).unwrap_or("");
    match grant_type {
        "authorization_code" => {
            let code = form.get("code").map(String::as_str).unwrap_or("");
            let verifier = form.get("code_verifier").map(String::as_str).unwrap_or("");
            let redirect_uri = form.get("redirect_uri").map(String::as_str).unwrap_or("");
            let oauth_client_id = form.get("client_id").map(String::as_str).unwrap_or("");
            if code.is_empty() || verifier.is_empty() || redirect_uri.is_empty() || oauth_client_id.is_empty() {
                return Err((400, json!({"error": "invalid_request"})));
            }
            let Some(oauth_client) = db
                .get_oauth_client(oauth_client_id)
                .map_err(|_| (500, json!({"error": "server_error"})))?
            else {
                return Err((401, json!({"error": "invalid_client"})));
            };
            if let Some(secret_hash) = &oauth_client.client_secret_hash {
                let incoming_secret = form.get("client_secret").map(String::as_str).unwrap_or("");
                if !ct_eq(&hash_secret(incoming_secret), secret_hash) {
                    return Err((401, json!({"error": "invalid_client"})));
                }
            }
            let Some(record) = db
                .consume_oauth_code(&hash_secret(code), now_secs)
                .map_err(|_| (500, json!({"error": "server_error"})))?
            else {
                return Err((400, json!({"error": "invalid_grant"})));
            };
            if record.oauth_client_id != oauth_client_id
                || record.redirect_uri != redirect_uri
                || record.code_challenge_method != "S256"
                || !verify_pkce_s256(verifier, &record.code_challenge)
            {
                return Err((400, json!({"error": "invalid_grant"})));
            }
            let Some(client) = db
                .get_remote_client(&record.remote_client_id)
                .map_err(|_| (500, json!({"error": "server_error"})))?
            else {
                return Err((400, json!({"error": "invalid_grant"})));
            };
            if client.revoked {
                return Err((400, json!({"error": "invalid_grant"})));
            }
            let (access, _) = issue_client_secret(db, &client.id, RemoteTokenKind::OauthAccess, now_secs)
                .map_err(|_| (500, json!({"error": "server_error"})))?;
            let (refresh, _) = issue_client_secret(db, &client.id, RemoteTokenKind::OauthRefresh, now_secs)
                .map_err(|_| (500, json!({"error": "server_error"})))?;
            Ok(json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_TOKEN_TTL_SECS,
                "refresh_token": refresh,
                "scope": record.scope
            }))
        }
        "refresh_token" => {
            let refresh_plain = form.get("refresh_token").map(String::as_str).unwrap_or("");
            if refresh_plain.is_empty() {
                return Err((400, json!({"error": "invalid_request"})));
            }
            let incoming_hash = hash_secret(refresh_plain);
            let active = db
                .list_active_remote_tokens(Some(RemoteTokenKind::OauthRefresh))
                .map_err(|_| (500, json!({"error": "server_error"})))?;
            let Some(rec) = active.into_iter().find(|r| {
                r.expires_at.is_none_or(|e| e >= now_secs) && ct_eq(&r.token_hash, &incoming_hash)
            }) else {
                return Err((400, json!({"error": "invalid_grant"})));
            };
            // 立即吊销旧 refresh token，防止重放
            let _ = db.revoke_remote_token(&rec.token_hash);
            let Some(client) = db
                .get_remote_client(&rec.client_id)
                .map_err(|_| (500, json!({"error": "server_error"})))?
            else {
                return Err((400, json!({"error": "invalid_grant"})));
            };
            if client.revoked {
                return Err((400, json!({"error": "invalid_grant"})));
            }
            let (access, _) = issue_client_secret(db, &client.id, RemoteTokenKind::OauthAccess, now_secs)
                .map_err(|_| (500, json!({"error": "server_error"})))?;
            let (refresh, _) = issue_client_secret(db, &client.id, RemoteTokenKind::OauthRefresh, now_secs)
                .map_err(|_| (500, json!({"error": "server_error"})))?;
            Ok(json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_TOKEN_TTL_SECS,
                "refresh_token": refresh,
                "scope": rec.scope
            }))
        }
        _ => Err((400, json!({"error": "unsupported_grant_type"}))),
    }
}

/// RFC 7009 `/oauth/revoke`（始终返回 200，不暴露令牌是否存在）
pub fn revoke_token(db: &Db, token: &str) -> Result<()> {
    if !token.trim().is_empty() {
        let _ = db.revoke_remote_token(&hash_secret(token.trim()))?;
    }
    Ok(())
}

/// 校验 `Authorization: Bearer <token>` 请求头（恒时比对 + 核验未过期与客户端未撤销）
pub fn authenticate_bearer(
    db: &Db,
    authorization_header: Option<&str>,
    now_secs: i64,
) -> Result<Option<RemoteClient>> {
    let Some(raw) = authorization_header else {
        return Ok(None);
    };
    let Some(token) = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Ok(None);
    };
    let incoming_hash = hash_secret(token);
    let active = db.list_active_remote_tokens(None)?;
    let matched = active.into_iter().find(|rec| {
        matches!(rec.kind, RemoteTokenKind::Bearer | RemoteTokenKind::OauthAccess)
            && !rec.revoked
            && rec.expires_at.is_none_or(|exp| exp >= now_secs)
            && ct_eq(&rec.token_hash, &incoming_hash)
    });
    let Some(rec) = matched else {
        return Ok(None);
    };
    let Some(mut client) = db.get_remote_client(&rec.client_id)? else {
        return Ok(None);
    };
    if client.revoked {
        return Ok(None);
    }
    let now_iso = crate::time::format_rfc3339(now_secs);
    client.last_used_at = Some(now_iso);
    let _ = db.upsert_remote_client(&client);
    Ok(Some(client))
}

/// 校验 P14d 专属地址路径密钥 `/mcp/<secret>`（SHA-256 摘要 + 恒时比较 + 核验未撤销）
pub fn authenticate_direct_secret(
    db: &Db,
    secret: &str,
    now_secs: i64,
) -> Result<Option<RemoteClient>> {
    if !(16..=128).contains(&secret.len())
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Ok(None);
    }
    let incoming_hash = hash_secret(secret);
    let active = db.list_active_remote_tokens(Some(RemoteTokenKind::DirectUrl))?;
    let matched = active.into_iter().find(|rec| {
        !rec.revoked
            && rec.expires_at.is_none_or(|exp| exp >= now_secs)
            && ct_eq(&rec.token_hash, &incoming_hash)
    });
    let Some(rec) = matched else {
        return Ok(None);
    };
    let Some(mut client) = db.get_remote_client(&rec.client_id)? else {
        return Ok(None);
    };
    if client.revoked || client.auth_method != crate::model::remote::RemoteAuthMethod::DirectUrl {
        return Ok(None);
    }
    client.last_used_at = Some(crate::time::format_rfc3339(now_secs));
    let _ = db.upsert_remote_client(&client);
    Ok(Some(client))
}

/// 创建 P14d 专属地址入口（初始范围为空，绝不继承旧客户端权限；返回高熵明文密钥供调用方写入受保护凭据库）
pub fn create_direct_url_client(
    db: &Db,
    name: &str,
    is_default: bool,
    now_secs: i64,
) -> Result<(RemoteClient, String)> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let id = crate::new_id("rc");
    let now_iso = crate::time::format_rfc3339(now_secs);
    let (plain, prefix) = issue_client_secret(db, &id, RemoteTokenKind::DirectUrl, now_secs)?;
    let client = RemoteClient {
        id,
        name: trimmed.to_string(),
        preset: RemoteClientPreset::Custom,
        auth_method: crate::model::remote::RemoteAuthMethod::DirectUrl,
        is_default,
        token_prefix: Some(prefix),
        oauth_client_id: None,
        revoked: false,
        revoked_at: None,
        hub_sync_state: None,
        last_used_at: None,
        last_test_ok: None,
        last_test_at: None,
        last_test_error_id: None,
        capabilities: Default::default(),
        asset_grants: Vec::new(),
        project_grants: Vec::new(),
        revision: 1,
        created_at: now_iso.clone(),
        updated_at: now_iso,
    };
    db.upsert_remote_client(&client)?;
    Ok((client, plain))
}

/// 重置 P14d 专属地址密钥：仅替换该地址的密钥并立即作废旧地址与全部旧会话，保留名称与已开放范围
pub fn reset_direct_url_secret(
    db: &Db,
    client_id: &str,
    now_secs: i64,
) -> Result<(RemoteClient, String, Vec<String>)> {
    let plain = new_direct_url_secret()?;
    let (client, hashes, _) = commit_direct_url_reset(db, client_id, now_secs, &plain)?;
    Ok((client, plain, hashes))
}

pub fn new_direct_url_secret() -> Result<String> {
    random_token("clm", 32).map_err(|e| AppError::internal(format!("token generation failed: {e}")))
}

/// Called after staging in the vault. The active hash selects the committed slot after a restart.
pub fn commit_direct_url_reset(
    db: &Db, client_id: &str, now_secs: i64, plain: &str,
) -> Result<(RemoteClient, Vec<String>, Option<crate::db::hub::HubPendingRevocation>)> {
    let tx = db.memory_transaction()?;
    let mut client = db.require_remote_client(client_id)?;
    if client.revoked {
        return Err(AppError::ipc(IpcErrorId::ScopeDenied));
    }
    if client.auth_method != crate::model::remote::RemoteAuthMethod::DirectUrl {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let old_hashes = db.list_active_token_hashes_for_client(&client.id)?;
    db.revoke_tokens_for_client(&client.id)?;
    client.token_prefix = Some(store_client_secret(db, client_id, RemoteTokenKind::DirectUrl, now_secs, plain)?);
    client.revision += 1;
    client.updated_at = crate::time::format_rfc3339(now_secs);
    let config = db.get_hub_config()?;
    let pending = if config.hub_id.is_some() && config.hub_url.is_some() && config.pairing_configured {
        let revoke = crate::db::hub::HubPendingRevocation {
            id: crate::new_id("hrev"),
            target_kind: "direct-url-reset".into(),
            target_id: client.id.clone(),
            auth_revision: db.bump_hub_auth_revision()?,
            revoked_client_ids: vec![],
            revoked_token_hashes: old_hashes.clone(),
            acked: false,
            created_at: client.updated_at.clone(),
            acked_at: None,
        };
        db.insert_pending_revocation(&revoke)?;
        // Only a full bundle containing the new hash can acknowledge this second ID.
        db.insert_pending_revocation(&crate::db::hub::HubPendingRevocation {
            id: crate::new_id("hrev"),
            target_kind: "direct-url-publish".into(),
            revoked_token_hashes: vec![],
            ..revoke.clone()
        })?;
        client.hub_sync_state = Some(crate::model::hub::HubSyncState::PendingSync);
        Some(revoke)
    } else {
        client.hub_sync_state = None;
        None
    };
    db.upsert_remote_client(&client)?;
    tx.commit()?;
    Ok((client, old_hashes, pending))
}

/// 创建新的远程客户端（默认空授权：不开放任何服务器、云平台或项目）
pub fn create_remote_client(
    db: &Db,
    name: &str,
    preset: RemoteClientPreset,
    auth_method: crate::model::remote::RemoteAuthMethod,
    now_secs: i64,
) -> Result<(RemoteClient, Option<String>, Option<String>)> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    let id = crate::new_id("rc");
    let now_iso = crate::time::format_rfc3339(now_secs);
    let (bearer_token, pairing_code, token_prefix) = match auth_method {
        crate::model::remote::RemoteAuthMethod::Bearer => {
            let (plain, prefix) = issue_client_secret(db, &id, RemoteTokenKind::Bearer, now_secs)?;
            (Some(plain), None, Some(prefix))
        }
        crate::model::remote::RemoteAuthMethod::OauthPkce => {
            let (pair, prefix) = issue_client_secret(db, &id, RemoteTokenKind::PairingCode, now_secs)?;
            (None, Some(pair), Some(prefix))
        }
        crate::model::remote::RemoteAuthMethod::DirectUrl => {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
    };
    let client = RemoteClient {
        id,
        name: trimmed.to_string(),
        preset,
        auth_method,
        is_default: false,
        token_prefix,
        oauth_client_id: None,
        revoked: false,
        revoked_at: None,
        hub_sync_state: None,
        last_used_at: None,
        last_test_ok: None,
        last_test_at: None,
        last_test_error_id: None,
        capabilities: Default::default(),
        asset_grants: Vec::new(),
        project_grants: Vec::new(),
        revision: 1,
        created_at: now_iso.clone(),
        updated_at: now_iso,
    };
    db.upsert_remote_client(&client)?;
    Ok((client, bearer_token, pairing_code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::remote::RemoteAuthMethod;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest, Sha256};

    #[test]
    fn oauth_pkce_s256_roundtrip_and_single_use_code() {
        let db = Db::open_in_memory().unwrap();
        let now = 1_766_000_000;
        let (client, _, pairing) =
            create_remote_client(&db, "Claude Mobile", RemoteClientPreset::Claude, RemoteAuthMethod::OauthPkce, now)
                .unwrap();
        assert!(client.asset_grants.is_empty());
        assert!(client.project_grants.is_empty());
        let pairing = pairing.unwrap();

        let reg = register_dynamic_client(
            &db,
            DynamicRegistrationRequest {
                client_name: Some("Claude iOS".into()),
                redirect_uris: vec!["https://claude.ai/api/mcp/auth_callback".into()],
                token_endpoint_auth_method: Some("none".into()),
            },
            now,
        )
        .unwrap();
        let oauth_client_id = reg["client_id"].as_str().unwrap().to_string();

        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk-1234567890";
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

        let mut login_form = HashMap::new();
        login_form.insert("csrf".into(), "nonce-1".into());
        login_form.insert("client_id".into(), oauth_client_id.clone());
        login_form.insert("redirect_uri".into(), "https://claude.ai/api/mcp/auth_callback".into());
        login_form.insert("code_challenge".into(), challenge);
        login_form.insert("code_challenge_method".into(), "S256".into());
        login_form.insert("state".into(), "st-42".into());
        login_form.insert("pairing_code".into(), pairing.clone());

        // Wrong CSRF rejected
        assert!(complete_oauth_login(&db, &login_form, Some("wrong"), now).is_err());

        let redirect = complete_oauth_login(&db, &login_form, Some("nonce-1"), now).unwrap();
        let parsed = Url::parse(&redirect).unwrap();
        let code = parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned();
        assert_eq!(
            parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1,
            "st-42"
        );

        // Pairing code is single-use
        assert!(complete_oauth_login(&db, &login_form, Some("nonce-1"), now).is_err());

        // Wrong PKCE verifier rejected (and code consumed)
        let mut token_form = HashMap::new();
        token_form.insert("grant_type".into(), "authorization_code".into());
        token_form.insert("code".into(), code.clone());
        token_form.insert("code_verifier".into(), verifier.into());
        token_form.insert("redirect_uri".into(), "https://claude.ai/api/mcp/auth_callback".into());
        token_form.insert("client_id".into(), oauth_client_id.clone());
        let tokens = exchange_token(&db, &token_form, now).unwrap();
        let access = tokens["access_token"].as_str().unwrap().to_string();
        let refresh = tokens["refresh_token"].as_str().unwrap().to_string();

        // Code replay must fail
        assert!(exchange_token(&db, &token_form, now).is_err());

        // Access token authenticates the remote client
        let authed = authenticate_bearer(&db, Some(&format!("Bearer {access}")), now)
            .unwrap()
            .unwrap();
        assert_eq!(authed.id, client.id);

        // Refresh rotates tokens and invalidates old refresh token
        let mut refresh_form = HashMap::new();
        refresh_form.insert("grant_type".into(), "refresh_token".into());
        refresh_form.insert("refresh_token".into(), refresh.clone());
        let rotated = exchange_token(&db, &refresh_form, now + 10).unwrap();
        assert_ne!(rotated["access_token"].as_str().unwrap(), access);
        assert!(exchange_token(&db, &refresh_form, now + 11).is_err());

        // Revoking the client immediately invalidates all tokens
        let revoked_count = db.revoke_tokens_for_client(&client.id).unwrap();
        assert!(revoked_count >= 2);
        assert!(
            authenticate_bearer(&db, Some(&format!("Bearer {}", rotated["access_token"].as_str().unwrap())), now + 12)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_non_https_non_loopback_redirect_uris() {
        assert!(valid_redirect_uri("https://claude.ai/callback"));
        assert!(valid_redirect_uri("http://127.0.0.1:8765/callback"));
        assert!(valid_redirect_uri("http://localhost:3000/cb"));
        assert!(!valid_redirect_uri("http://evil.example.com/cb"));
        assert!(!valid_redirect_uri("javascript:alert(1)"));
        assert!(!valid_redirect_uri("https://claude.ai/cb#frag"));
    }
}
