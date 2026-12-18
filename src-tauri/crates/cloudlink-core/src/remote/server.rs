//! P12a `PublicServer`：物理端口隔离的数据面 HTTP 服务器（PRD §8.8.4）。
//! 仅监听 `127.0.0.1:<port>`，只注册：
//! - `GET /health`（零敏感信息）
//! - `GET /.well-known/oauth-protected-resource`（RFC 9728）
//! - `GET /.well-known/oauth-authorization-server`（RFC 8414）
//! - `POST /oauth/register`（RFC 7591）
//! - `GET /oauth/authorize`、`POST /oauth/login`（无 CORS，防跨站读取）
//! - `POST /oauth/token`、`POST /oauth/revoke`
//! - `POST /mcp`、`GET /mcp`、`DELETE /mcp`（旧版 OAuth 2.1 / Bearer 兼容入口）
//! - `POST /mcp/<secret>`、`GET /mcp/<secret>`、`DELETE /mcp/<secret>`（P14d 专属地址直连入口）
//!
//! 绝不向此端口注册任何桌面管理接口、资产增删、档位切换、凭据管理或隧道配置路由。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use url::form_urlencoded;

use crate::db::remote::RemoteSessionRecord;
use crate::model::remote::RemoteClient;
use crate::remote::oauth;
use crate::remote::tools::{McpToolContext, dispatch_tool_call, list_tools_for_client};
use crate::remote::{random_token, sanitize_public_text};

const MAX_BODY_BYTES: usize = 512 * 1024;
const SESSION_TTL_SECS: i64 = 24 * 3600;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

pub struct PublicServerHandle {
    pub addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
}

impl PublicServerHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for PublicServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 启动物理隔离的数据面服务器（始终只绑定 `127.0.0.1`）
pub async fn start_public_server(
    port: u16,
    issuer_override: Arc<std::sync::Mutex<Option<String>>>,
    ctx: Arc<McpToolContext>,
) -> std::io::Result<PublicServerHandle> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = listener.local_addr()?;
    let (tx, mut rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => {
                    break;
                }
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else {
                        continue;
                    };
                    let io = TokioIo::new(stream);
                    let ctx_clone = Arc::clone(&ctx);
                    let issuer_clone = Arc::clone(&issuer_override);
                    tokio::spawn(async move {
                        let service = service_fn(move |req: Request<Incoming>| {
                            let ctx = Arc::clone(&ctx_clone);
                            let issuer_slot = Arc::clone(&issuer_clone);
                            async move {
                                Ok::<_, std::convert::Infallible>(
                                    handle_http_request(req, addr, issuer_slot, ctx).await,
                                )
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(io, service)
                            .await;
                    });
                }
            }
        }
    });

    Ok(PublicServerHandle {
        addr,
        shutdown: Some(tx),
    })
}

pub(crate) enum HttpBody {
    Full(Full<Bytes>),
    Stream(mpsc::UnboundedReceiver<Bytes>),
}

impl Body for HttpBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            HttpBody::Full(full) => Pin::new(full).poll_frame(cx),
            HttpBody::Stream(rx) => rx.poll_recv(cx).map(|opt| opt.map(|bytes| Ok(Frame::data(bytes)))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            HttpBody::Full(full) => full.is_end_stream(),
            HttpBody::Stream(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            HttpBody::Full(full) => full.size_hint(),
            HttpBody::Stream(_) => SizeHint::default(),
        }
    }
}

pub(crate) fn full_body(bytes: impl Into<Bytes>) -> HttpBody {
    HttpBody::Full(Full::new(bytes.into()))
}

pub(crate) fn json_response(status: StatusCode, body: Value, cors: bool) -> Response<HttpBody> {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store");
    if cors {
        builder = add_public_cors(builder);
    }
    builder.body(full_body(bytes)).expect("valid response")
}

fn html_response(status: StatusCode, html: String, cookie: Option<String>) -> Response<HttpBody> {
    // 刻意禁止 CORS（PRD §8.8.4：/oauth/authorize 与 /oauth/login 依赖会话 Cookie，防跨站读取）
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .header("X-Frame-Options", "DENY")
        .header("Cache-Control", "no-store");
    if let Some(c) = cookie {
        builder = builder.header(header::SET_COOKIE, c);
    }
    builder.body(full_body(html)).expect("valid response")
}

fn add_public_cors(builder: http::response::Builder) -> http::response::Builder {
    builder
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, DELETE, OPTIONS")
        .header(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "Authorization, Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version",
        )
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Mcp-Session-Id, WWW-Authenticate",
        )
}

fn issuer_from_request(
    headers: &HeaderMap,
    addr: SocketAddr,
    issuer_override: &std::sync::Mutex<Option<String>>,
) -> String {
    if let Ok(guard) = issuer_override.lock()
        && let Some(url) = guard.as_deref()
        && !url.is_empty()
    {
        return url.trim_end_matches('/').to_string();
    }
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .filter(|p| matches!(*p, "http" | "https"))
            .unwrap_or("http");
        return format!("{proto}://{host}");
    }
    format!("http://127.0.0.1:{}", addr.port())
}

fn parse_form_map(raw: &[u8]) -> HashMap<String, String> {
    form_urlencoded::parse(raw)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn parse_query_map(query: Option<&str>) -> HashMap<String, String> {
    query
        .map(|q| parse_form_map(q.as_bytes()))
        .unwrap_or_default()
}

fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim() == name {
            return Some(v.trim().to_string());
        }
    }
    None
}

async fn read_bounded_body(req: Request<Incoming>) -> std::result::Result<Bytes, StatusCode> {
    let collected = req
        .into_body()
        .collect()
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let bytes = collected.to_bytes();
    if bytes.len() > MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(bytes)
}

pub(crate) async fn handle_http_request(
    req: Request<Incoming>,
    addr: SocketAddr,
    issuer_override: Arc<std::sync::Mutex<Option<String>>>,
    ctx: Arc<McpToolContext>,
) -> Response<HttpBody> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(str::to_string);
    let headers = req.headers().clone();
    let issuer = issuer_from_request(&headers, addr, &issuer_override);
    let now_secs = crate::time::now_secs();

    // 1. CORS 预检：只对允许 CORS 的端点响应；刻意拒绝 /oauth/authorize 与 /oauth/login
    if method == Method::OPTIONS {
        if matches!(path.as_str(), "/oauth/authorize" | "/oauth/login") {
            return Response::builder()
                .status(StatusCode::FORBIDDEN)
                .body(full_body(Bytes::new()))
                .expect("valid response");
        }
        return add_public_cors(Response::builder().status(StatusCode::NO_CONTENT))
            .body(full_body(Bytes::new()))
            .expect("valid response");
    }

    match (method, path.as_str()) {
        // 零敏感信息的健康检查
        (Method::GET, "/health") => json_response(
            StatusCode::OK,
            json!({"ok": true, "service": "cloudlink-mcp"}),
            true,
        ),

        // RFC 9728 / RFC 8414 元数据
        (Method::GET, "/.well-known/oauth-protected-resource") => json_response(
            StatusCode::OK,
            oauth::protected_resource_metadata(&issuer),
            true,
        ),
        (Method::GET, "/.well-known/oauth-authorization-server") => json_response(
            StatusCode::OK,
            oauth::authorization_server_metadata(&issuer),
            true,
        ),

        // RFC 7591 动态客户端注册
        (Method::POST, "/oauth/register") => {
            let Ok(body) = read_bounded_body(req).await else {
                return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_request"}), true);
            };
            let Ok(parsed) = serde_json::from_slice::<oauth::DynamicRegistrationRequest>(&body) else {
                return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_client_metadata"}), true);
            };
            let db = ctx.db.lock().unwrap();
            match oauth::register_dynamic_client(&db, parsed, now_secs) {
                Ok(val) => json_response(StatusCode::CREATED, val, true),
                Err((code, val)) => json_response(
                    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                    val,
                    true,
                ),
            }
        }

        // OAuth 2.1 授权页（无 CORS + HttpOnly 会话 Cookie）
        (Method::GET, "/oauth/authorize") => {
            let params = parse_query_map(query.as_deref());
            let q = match oauth::parse_authorize_query(&params) {
                Ok(q) => q,
                Err(msg) => return html_response(StatusCode::BAD_REQUEST, format!("Invalid OAuth request: {msg}"), None),
            };
            let db = ctx.db.lock().unwrap();
            let Ok(Some(client)) = db.get_oauth_client(&q.client_id) else {
                return html_response(StatusCode::BAD_REQUEST, "Unknown OAuth client".into(), None);
            };
            if !client.redirect_uris.iter().any(|u| u == &q.redirect_uri) {
                return html_response(StatusCode::BAD_REQUEST, "Invalid redirect_uri".into(), None);
            }
            let csrf = random_token("csrf", 16).unwrap_or_else(|_| "fallback-csrf".into());
            let html = oauth::render_authorize_page(&client, &q, &csrf, None);
            let cookie = format!("cl_oauth_csrf={csrf}; HttpOnly; SameSite=Lax; Path=/oauth; Max-Age=600");
            html_response(StatusCode::OK, html, Some(cookie))
        }

        // OAuth 2.1 登录提交（无 CORS）
        (Method::POST, "/oauth/login") => {
            let Ok(body) = read_bounded_body(req).await else {
                return html_response(StatusCode::BAD_REQUEST, "Invalid form submission".into(), None);
            };
            let form = parse_form_map(&body);
            let cookie_csrf = extract_cookie(&headers, "cl_oauth_csrf");
            let db = ctx.db.lock().unwrap();
            match oauth::complete_oauth_login(&db, &form, cookie_csrf.as_deref(), now_secs) {
                Ok(redirect_url) => Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, redirect_url)
                    .header("Cache-Control", "no-store")
                    .body(full_body(Bytes::new()))
                    .expect("valid redirect"),
                Err((code, msg)) => html_response(
                    StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                    sanitize_public_text(&msg, 256),
                    None,
                ),
            }
        }

        // OAuth 2.1 Token 端点（支持 application/x-www-form-urlencoded 与 JSON）
        (Method::POST, "/oauth/token") => {
            let Ok(body) = read_bounded_body(req).await else {
                return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_request"}), true);
            };
            let form = if headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ct| ct.contains("application/json"))
            {
                serde_json::from_slice::<HashMap<String, String>>(&body).unwrap_or_default()
            } else {
                parse_form_map(&body)
            };
            let db = ctx.db.lock().unwrap();
            match oauth::exchange_token(&db, &form, now_secs) {
                Ok(val) => json_response(StatusCode::OK, val, true),
                Err((code, val)) => json_response(
                    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                    val,
                    true,
                ),
            }
        }

        // RFC 7009 令牌吊销
        (Method::POST, "/oauth/revoke") => {
            let Ok(body) = read_bounded_body(req).await else {
                return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_request"}), true);
            };
            let form = parse_form_map(&body);
            if let Some(tok) = form.get("token") {
                let db = ctx.db.lock().unwrap();
                let _ = oauth::revoke_token(&db, tok);
            }
            json_response(StatusCode::OK, json!({"revoked": true}), true)
        }

        // Streamable HTTP MCP 入口（兼容 `/mcp` 与 P14d 专属地址 `/mcp/<secret>`）
        (method, path_str) => {
            if let Some(direct_secret) = parse_mcp_route(path_str) {
                match method {
                    Method::POST => {
                        handle_mcp_post(req, &headers, &issuer, direct_secret, &ctx, now_secs).await
                    }
                    Method::GET => handle_mcp_get(&headers, &issuer, direct_secret, &ctx, now_secs),
                    Method::DELETE => handle_mcp_delete(&headers, &issuer, direct_secret, &ctx, now_secs),
                    _ => json_response(
                        StatusCode::METHOD_NOT_ALLOWED,
                        json!({"error": "method_not_allowed"}),
                        true,
                    ),
                }
            } else {
                // 其余路径一律返回脱敏 404（禁止暴露任何管理面或内部路径）
                json_response(
                    StatusCode::NOT_FOUND,
                    json!({"error": "not_found"}),
                    true,
                )
            }
        }
    }
}

/// 识别 MCP 路由：`"/mcp"` -> `Some(None)`；`"/mcp/<secret>"` -> `Some(Some(secret))`；其余 -> `None`
fn parse_mcp_route(path: &str) -> Option<Option<&str>> {
    if path == "/mcp" {
        return Some(None);
    }
    let secret = path.strip_prefix("/mcp/")?;
    if secret.is_empty()
        || secret.contains('/')
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(Some(secret))
}

fn unauthorized_direct_mcp_response() -> Response<HttpBody> {
    // 专属地址鉴权失败不返回 WWW-Authenticate OAuth 跳转，也绝不回显路径密钥
    json_response(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized", "message": "Invalid or revoked MCP endpoint"}),
        true,
    )
}

fn unauthorized_mcp_response(issuer: &str) -> Response<HttpBody> {
    let mut resp = json_response(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized", "message": "Valid Bearer token or OAuth 2.1 access token is required"}),
        true,
    );
    if let Ok(val) = HeaderValue::from_str(&oauth::www_authenticate_header(issuer)) {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, val);
    }
    resp
}

fn accepts_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.to_ascii_lowercase().contains("text/event-stream"))
}

async fn handle_mcp_post(
    req: Request<Incoming>,
    headers: &HeaderMap,
    issuer: &str,
    direct_secret: Option<&str>,
    ctx: &Arc<McpToolContext>,
    now_secs: i64,
) -> Response<HttpBody> {
    let unauthorized = || {
        if direct_secret.is_some() {
            unauthorized_direct_mcp_response()
        } else {
            unauthorized_mcp_response(issuer)
        }
    };
    let Ok(body) = read_bounded_body(req).await else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Invalid body"}}),
            true,
        );
    };
    let Ok(rpc) = serde_json::from_slice::<Value>(&body) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}}),
            true,
        );
    };

    // 校验是否为严格单条 initialize 探测（禁止通过 batch 混入其他方法绕过鉴权）
    let method_opt = rpc.get("method").and_then(Value::as_str);
    let method = method_opt.unwrap_or("");
    let is_single_initialize = rpc.is_object() && method == "initialize";
    let auth_header = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());

    let (client_opt, allow_unauth_init) = {
        let db = ctx.db.lock().unwrap();
        let cfg = db.get_remote_config().unwrap_or_default();
        if !cfg.enabled {
            return json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "remote_disabled"}),
                true,
            );
        }
        if let Some(secret) = direct_secret {
            let authed = oauth::authenticate_direct_secret(&db, secret, now_secs).ok().flatten();
            // 专属地址入口自带访问凭证，无效或已重置的密钥一律拒绝，不适用旧版未认证 initialize 开关
            (authed, false)
        } else {
            let authed = oauth::authenticate_bearer(&db, auth_header, now_secs).ok().flatten();
            (authed, cfg.allow_unauthenticated_initialize)
        }
    };

    if client_opt.is_none() {
        if is_single_initialize && allow_unauth_init {
            let id = rpc.get("id").cloned().unwrap_or(Value::Null);
            return json_response(
                StatusCode::OK,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": { "tools": { "listChanged": true } },
                        "serverInfo": { "name": "cloudlink", "version": "0.8.0" }
                    }
                }),
                true,
            );
        }
        return unauthorized();
    }

    let client = client_opt.unwrap();
    let session_id_hdr = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let rpc_id = rpc.get("id").cloned();

    // 接收客户端对服务器发起的 `elicitation/create` JSON-RPC 响应（无 method，有 id + result/error）
    if method_opt.is_none() && rpc_id.is_some() && (rpc.get("result").is_some() || rpc.get("error").is_some()) {
        if !validate_optional_session(headers, ctx, &client.id, now_secs) {
            return unauthorized();
        }
        if let Some(broker) = ctx.consent_verifier.elicitation_broker()
            && broker.resolve_response(&client.id, session_id_hdr.as_deref(), &rpc)
        {
            return add_public_cors(Response::builder().status(StatusCode::ACCEPTED))
                .body(full_body(Bytes::new()))
                .expect("valid response");
        }
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unknown_elicitation_response"}),
            true,
        );
    }

    // 通知类消息无需响应正文；若是取消通知则立即唤醒并取消挂起的单次确认
    if method.starts_with("notifications/") && rpc_id.is_none() {
        if method == "notifications/cancelled"
            && let Some(broker) = ctx.consent_verifier.elicitation_broker()
        {
            let req_id = rpc.get("params").and_then(|p| p.get("requestId"));
            broker.cancel_call(&client.id, session_id_hdr.as_deref(), req_id);
        }
        return add_public_cors(Response::builder().status(StatusCode::ACCEPTED))
            .body(full_body(Bytes::new()))
            .expect("valid response");
    }

    let id = rpc_id.unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let params = rpc.get("params").cloned().unwrap_or(Value::Null);
            let supports_elicitation = params
                .get("capabilities")
                .and_then(|c| c.get("elicitation"))
                .is_some();
            let client_name = params
                .get("clientInfo")
                .and_then(|i| i.get("name"))
                .and_then(Value::as_str)
                .map(|s| sanitize_public_text(s, 80));
            let client_version = params
                .get("clientInfo")
                .and_then(|i| i.get("version"))
                .and_then(Value::as_str)
                .map(|s| sanitize_public_text(s, 40));
            let proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION)
                .to_string();

            let session_id = random_token("msess", 24).unwrap_or_else(|_| crate::new_id("msess"));
            {
                let db = ctx.db.lock().unwrap();
                let now_iso = crate::time::format_rfc3339(now_secs);
                let mut updated_client: RemoteClient = client;
                updated_client.capabilities.verified = true;
                updated_client.capabilities.supports_elicitation = supports_elicitation;
                updated_client.capabilities.supports_streaming = true;
                updated_client.capabilities.protocol_version = Some(proto.clone());
                updated_client.capabilities.client_name = client_name;
                updated_client.capabilities.client_version = client_version;
                updated_client.capabilities.verified_at = Some(now_iso.clone());
                updated_client.last_used_at = Some(now_iso.clone());
                let _ = db.upsert_remote_client(&updated_client);
                let _ = db.upsert_remote_session(&RemoteSessionRecord {
                    session_id: session_id.clone(),
                    client_id: updated_client.id,
                    protocol_version: proto,
                    supports_elicitation,
                    revoked: false,
                    expires_at: now_secs + SESSION_TTL_SECS,
                    created_at: now_iso.clone(),
                    last_seen_at: now_iso,
                });
            }

            let mut resp = json_response(
                StatusCode::OK,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": { "tools": { "listChanged": true } },
                        "serverInfo": { "name": "cloudlink", "version": "0.8.0" }
                    }
                }),
                true,
            );
            if let Ok(val) = HeaderValue::from_str(&session_id) {
                resp.headers_mut().insert("Mcp-Session-Id", val);
            }
            resp
        }
        "ping" => {
            if !validate_optional_session(headers, ctx, &client.id, now_secs) {
                return unauthorized();
            }
            json_response(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                true,
            )
        }
        "tools/list" => {
            if !validate_optional_session(headers, ctx, &client.id, now_secs) {
                return unauthorized();
            }
            let tools = {
                let db = ctx.db.lock().unwrap();
                list_tools_for_client(&db, &client)
            };
            json_response(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}}),
                true,
            )
        }
        "tools/call" => {
            let (session_ok, supports_elicitation) =
                resolve_session_elicitation(headers, ctx, &client, now_secs);
            if !session_ok {
                return unauthorized();
            }
            let params = rpc.get("params").cloned().unwrap_or(Value::Null);
            let Some(tool_name) = params.get("name").and_then(Value::as_str).map(String::from) else {
                return json_response(
                    StatusCode::OK,
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "Missing tool name"}}),
                    true,
                );
            };
            let tool_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let broker = ctx.consent_verifier.elicitation_broker();
            let wants_sse = accepts_event_stream(headers) && broker.is_some();

            if wants_sse {
                let (sse_tx, sse_rx) = mpsc::unbounded_channel::<Bytes>();
                let ctx_clone = Arc::clone(ctx);
                let client_id = client.id.clone();
                let sid_clone = session_id_hdr.clone();
                let id_clone = id.clone();
                let broker_clone = broker.clone();
                tokio::spawn(async move {
                    let tx_for_call = sse_tx.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        let _guard = broker_clone.as_ref().map(|b| {
                            b.enter_call_transport(
                                client_id.clone(),
                                sid_clone,
                                Some(id_clone.clone()),
                                Some(tx_for_call),
                            )
                        });
                        dispatch_tool_call(
                            &ctx_clone,
                            &client_id,
                            &tool_name,
                            &tool_args,
                            supports_elicitation,
                            now_secs,
                        )
                    })
                    .await
                    .unwrap_or_else(|_| {
                        json!({
                            "content": [{"type": "text", "text": "{\"error\":\"internal_error\"}"}],
                            "structuredContent": {"error": "internal_error"},
                            "isError": true
                        })
                    });
                    let final_msg = json!({"jsonrpc": "2.0", "id": id, "result": result});
                    let _ = sse_tx.send(Bytes::from(format!("event: message\ndata: {final_msg}\n\n")));
                });
                let mut builder = add_public_cors(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                        .header("Cache-Control", "no-cache"),
                );
                if let Some(sid) = session_id_hdr
                    && let Ok(val) = HeaderValue::from_str(&sid)
                {
                    builder = builder.header("Mcp-Session-Id", val);
                }
                return builder.body(HttpBody::Stream(sse_rx)).expect("valid sse response");
            }

            let ctx_clone = Arc::clone(ctx);
            let client_id = client.id.clone();
            let sid_clone = session_id_hdr;
            let id_clone = id.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _guard = broker.as_ref().map(|b| {
                    b.enter_call_transport(
                        client_id.clone(),
                        sid_clone,
                        Some(id_clone),
                        None,
                    )
                });
                dispatch_tool_call(
                    &ctx_clone,
                    &client_id,
                    &tool_name,
                    &tool_args,
                    supports_elicitation,
                    now_secs,
                )
            })
            .await
            .unwrap_or_else(|_| {
                json!({
                    "content": [{"type": "text", "text": "{\"error\":\"internal_error\"}"}],
                    "structuredContent": {"error": "internal_error"},
                    "isError": true
                })
            });
            json_response(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": result}),
                true,
            )
        }
        _ => json_response(
            StatusCode::OK,
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
            true,
        ),
    }
}

fn validate_optional_session(
    headers: &HeaderMap,
    ctx: &Arc<McpToolContext>,
    client_id: &str,
    now_secs: i64,
) -> bool {
    let Some(sid) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let db = ctx.db.lock().unwrap();
    db.get_remote_session(sid).ok().flatten().is_some_and(|s| {
        !s.revoked && s.client_id == client_id && s.expires_at >= now_secs
    })
}

fn resolve_session_elicitation(
    headers: &HeaderMap,
    ctx: &Arc<McpToolContext>,
    client: &RemoteClient,
    now_secs: i64,
) -> (bool, bool) {
    if let Some(sid) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        let db = ctx.db.lock().unwrap();
        let Some(sess) = db.get_remote_session(sid).ok().flatten() else {
            return (false, false);
        };
        if sess.revoked || sess.client_id != client.id || sess.expires_at < now_secs {
            return (false, false);
        }
        return (true, sess.supports_elicitation);
    }
    (true, client.capabilities.supports_elicitation)
}

fn handle_mcp_get(
    headers: &HeaderMap,
    issuer: &str,
    direct_secret: Option<&str>,
    ctx: &Arc<McpToolContext>,
    now_secs: i64,
) -> Response<HttpBody> {
    let unauthorized = || {
        if direct_secret.is_some() {
            unauthorized_direct_mcp_response()
        } else {
            unauthorized_mcp_response(issuer)
        }
    };
    let auth_header = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let client = {
        let db = ctx.db.lock().unwrap();
        let cfg = db.get_remote_config().unwrap_or_default();
        if !cfg.enabled {
            return json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "remote_disabled"}),
                true,
            );
        }
        let authed = if let Some(secret) = direct_secret {
            oauth::authenticate_direct_secret(&db, secret, now_secs)
        } else {
            oauth::authenticate_bearer(&db, auth_header, now_secs)
        };
        let Ok(Some(client)) = authed else {
            return unauthorized();
        };
        client
    };
    if let Some(sid) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        if !validate_optional_session(headers, ctx, &client.id, now_secs) {
            return unauthorized();
        }
        if let Some(broker) = ctx.consent_verifier.elicitation_broker() {
            let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
            let _ = tx.send(Bytes::from("event: ready\ndata: {\"service\":\"cloudlink-mcp\"}\n\n"));
            broker.register_get_stream(&client.id, sid, tx.clone());
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(25));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    if tx.send(Bytes::from_static(b": keepalive\n\n")).is_err() {
                        break;
                    }
                }
            });
            return add_public_cors(
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                    .header("Cache-Control", "no-cache"),
            )
            .body(HttpBody::Stream(rx))
            .expect("valid sse response");
        }
    }
    // 无会话 ID 的一次性健康探测帧
    add_public_cors(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
            .header("Cache-Control", "no-cache"),
    )
    .body(full_body("event: ready\ndata: {\"service\":\"cloudlink-mcp\"}\n\n"))
    .expect("valid sse response")
}

fn handle_mcp_delete(
    headers: &HeaderMap,
    issuer: &str,
    direct_secret: Option<&str>,
    ctx: &Arc<McpToolContext>,
    now_secs: i64,
) -> Response<HttpBody> {
    let unauthorized = || {
        if direct_secret.is_some() {
            unauthorized_direct_mcp_response()
        } else {
            unauthorized_mcp_response(issuer)
        }
    };
    let auth_header = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let db = ctx.db.lock().unwrap();
    let cfg = db.get_remote_config().unwrap_or_default();
    if !cfg.enabled {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "remote_disabled"}),
            true,
        );
    }
    let authed = if let Some(secret) = direct_secret {
        oauth::authenticate_direct_secret(&db, secret, now_secs)
    } else {
        oauth::authenticate_bearer(&db, auth_header, now_secs)
    };
    let Ok(Some(client)) = authed else {
        return unauthorized();
    };
    if let Some(sid) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok())
        && let Ok(Some(sess)) = db.get_remote_session(sid)
        && sess.client_id == client.id
    {
        let _ = db.revoke_remote_session(sid);
        if let Some(broker) = ctx.consent_verifier.elicitation_broker() {
            broker.close_session(&client.id, sid);
        }
    }
    add_public_cors(Response::builder().status(StatusCode::NO_CONTENT))
        .body(full_body(Bytes::new()))
        .expect("valid response")
}

/// 桌面端试连辅助：探测本机 `PublicServer` `/health`（零额外 crate 暴露给主包）
pub async fn probe_local_health(addr: &str) -> std::result::Result<u16, &'static str> {
    crate::remote::ensure_tls_provider();
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|_| "remote-test-failed")?;
    let resp = http
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .map_err(|_| "remote-unreachable")?;
    Ok(resp.status().as_u16())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::db::Db;
    use crate::delegation::{DelegationManager, FakeDelegationDriver};
    use crate::execution::Consent;
    use crate::model::asset::{Asset, Mode};
    use crate::model::delegation::{ProjectExecutionPreference, ProjectRemoteAccess};
    use crate::model::env::EnvId;
    use crate::model::project::{Project, ProjectWorkspace, WorkspaceRemoteAccess, WorkspaceStatus};
    use crate::model::remote::{
        RemoteAssetGrant, RemoteAuthMethod, RemoteClientPreset, RemoteConfig, RemoteProjectGrant,
        RemoteReturnScope,
    };
    use crate::paths::Paths;
    use crate::remote::consent::RemoteConsentVerifier;
    use crate::remote::{InfraCommandExecutor, InfraExecOutput, InfraExecRequest};

    struct FakeInfra;
    impl InfraCommandExecutor for FakeInfra {
        fn execute(&self, req: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String> {
            Ok(InfraExecOutput {
                exit_code: Some(0),
                stdout: format!("ran {} on {}", req.args.join(" "), req.asset_id),
                stderr: String::new(),
                duration_ms: 15,
                timed_out: false,
            })
        }
    }

    struct ToggleConsent(std::sync::Mutex<Consent>);
    impl RemoteConsentVerifier for ToggleConsent {
        fn request_once(
            &self,
            _prompt: &crate::remote::consent::RemoteConsentPrompt,
            _supports: bool,
        ) -> Consent {
            match *self.0.lock().unwrap() {
                Consent::Once => Consent::Once,
                Consent::Unverified => Consent::Unverified,
                Consent::Rejected => Consent::Rejected,
                Consent::Cancelled => Consent::Cancelled,
            }
        }
    }

    async fn http_call(
        port: u16,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: Option<Value>,
    ) -> (u16, HashMap<String, String>, String) {
        crate::remote::ensure_tls_provider();
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}{path}");
        let mut req = client.request(method.parse().unwrap(), url);
        if let Some(a) = auth {
            req = req.header("Authorization", a);
        }
        if let Some(b) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(serde_json::to_vec(&b).unwrap());
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let hdrs = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let text = resp.text().await.unwrap();
        (status, hdrs, text)
    }

    #[tokio::test]
    async fn public_server_enforces_isolation_rfc9728_cors_and_scope_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let ws_dir = dir.path().join("website");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(ws_dir.join("index.js"), "console.log('ok');\n").unwrap();
        std::fs::write(ws_dir.join(".env"), "SECRET=123\n").unwrap();

        let db = Arc::new(std::sync::Mutex::new(Db::open_in_memory().unwrap()));
        let hk = Asset::Vps(crate::testkit::hk_edge());
        let mut sg = crate::testkit::sg_db();
        sg.agent.mode = Mode::AutoOps;
        let sg = Asset::Vps(sg);
        let project = Project {
            id: "prj_web".into(),
            name: "Website".into(),
            summary: "Site".into(),
            revision: 1,
            workspaces: vec![ProjectWorkspace {
                id: "ws_1".into(),
                device_id: "dev_1".into(),
                device_label: "本机".into(),
                env_id: EnvId::windows(),
                path: ws_dir.to_string_lossy().into_owned(),
                label: Some("website/".into()),
                canonical_fingerprint: None,
                mode: Mode::ConfirmChanges,
                remote_access: WorkspaceRemoteAccess {
                    enabled: true,
                    read_files: true,
                    edit_files: true,
                    run_commands: true,
                    delegate_only: true, // 仅允许委派 -> 必须隐藏并拦截 ws_*
                    summary_only: true,
                },
                status: WorkspaceStatus::Ok,
                checked_at: None,
                created_at: "2026-12-17T00:00:00Z".into(),
                updated_at: "2026-12-17T00:00:00Z".into(),
            }],
            links: vec![],
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: true,
                allow_ws_edit: true,
                allow_ws_exec: true,
                allow_delegate: true,
                delegate_only: true,
                summary_only: true,
            },
            execution_pref: ProjectExecutionPreference::default(),
            created_at: "2026-12-17T00:00:00Z".into(),
            updated_at: "2026-12-17T00:00:00Z".into(),
        };

        let bearer = {
            let db_g = db.lock().unwrap();
            db_g.put_remote_config(&RemoteConfig {
                enabled: true,
                allow_unauthenticated_initialize: false,
                ..Default::default()
            })
            .unwrap();
            db_g.upsert_asset(&hk).unwrap();
            db_g.upsert_asset(&sg).unwrap();
            db_g.upsert_project(&project).unwrap();
            let (mut client, tok, _) = oauth::create_remote_client(
                &db_g,
                "Claude Phone",
                RemoteClientPreset::Claude,
                RemoteAuthMethod::Bearer,
                1_766_000_000,
            )
            .unwrap();
            // 只授权 sg (auto-ops) + hk (confirm-changes) + prj_web (delegate_only)
            client.asset_grants.push(RemoteAssetGrant {
                asset_id: sg.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: true,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            client.asset_grants.push(RemoteAssetGrant {
                asset_id: hk.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: true,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            client.project_grants.push(RemoteProjectGrant {
                project_id: project.id.clone(),
                allow_metadata: true,
                allow_memory: true,
                allow_handoff: true,
                allow_ws_read: true,
                allow_ws_edit: true,
                allow_ws_exec: true,
                allow_delegate: true,
                delegate_only: true,
                return_scope: RemoteReturnScope::SummaryOnly,
            });
            db_g.upsert_remote_client(&client).unwrap();
            tok.unwrap()
        };

        let consent = Arc::new(ToggleConsent(std::sync::Mutex::new(Consent::Once)));
        let ctx = Arc::new(McpToolContext {
            paths,
            db: Arc::clone(&db),
            infra_executor: Arc::new(FakeInfra),
            consent_verifier: consent,
            delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
            overview_cache: Default::default(),
            desktop_bridge: None,
        });
        let mut server = start_public_server(0, Arc::new(std::sync::Mutex::new(None)), ctx)
            .await
            .unwrap();
        let port = server.addr.port();

        // 1. /health returns zero sensitive data
        let (st, _, body) = http_call(port, "GET", "/health", None, None).await;
        assert_eq!(st, 200);
        assert!(body.contains("cloudlink-mcp"));

        // 2. Management / unknown path returns sanitized 404
        let (st, _, _) = http_call(port, "GET", "/api/assets", None, None).await;
        assert_eq!(st, 404);

        // 3. Unauthenticated /mcp returns 401 + RFC 9728 WWW-Authenticate
        let (st, hdrs, _) = http_call(
            port,
            "POST",
            "/mcp",
            None,
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})),
        )
        .await;
        assert_eq!(st, 401);
        assert!(hdrs["www-authenticate"].contains("/.well-known/oauth-protected-resource"));

        // 4. CORS intentionally blocked on /oauth/authorize
        let (st, hdrs, _) = http_call(port, "OPTIONS", "/oauth/authorize", None, None).await;
        assert_eq!(st, 403);
        assert!(!hdrs.contains_key("access-control-allow-origin"));

        // 5. allow_unauthenticated_initialize allows ONLY initialize, never tools/list
        {
            let db_g = db.lock().unwrap();
            let mut cfg = db_g.get_remote_config().unwrap();
            cfg.allow_unauthenticated_initialize = true;
            db_g.put_remote_config(&cfg).unwrap();
        }
        let (st, _, _) = http_call(
            port,
            "POST",
            "/mcp",
            None,
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})),
        )
        .await;
        assert_eq!(st, 200);
        let (st, _, _) = http_call(
            port,
            "POST",
            "/mcp",
            None,
            Some(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})),
        )
        .await;
        assert_eq!(st, 401);

        // 6. Authenticated initialize (without elicitation) + tools/list hides ws_* due to delegate_only
        let auth_hdr = format!("Bearer {bearer}");
        let (st, hdrs, _) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": "Claude", "version": "1.0"}, "capabilities": {}}})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(hdrs.contains_key("mcp-session-id"));

        let (st, _, list_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(!list_body.contains("ws_read_file"));
        assert!(!list_body.contains("ws_edit_file"));
        // P14a: delegation tools hidden while task_status/task_cancel stay available
        assert!(!list_body.contains("task_delegate"));
        assert!(!list_body.contains("task_switch"));
        assert!(!list_body.contains("execution_options"));
        assert!(!list_body.contains("execution_remember_preference"));
        assert!(list_body.contains("task_status"));
        assert!(list_body.contains("task_cancel"));

        // P14a: direct legacy call to task_delegate returns explicit delegation_paused
        let (st, _, del_resp) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": {"name": "task_delegate", "arguments": {"title": "Blocked", "executorId": "ex_1"}}})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(del_resp.contains("delegation_paused"));

        // 7. Switching from auto-ops (sg) to confirm-changes (hk): sg infra_auto runs, hk infra_exec pauses without elicitation!
        let (st, _, sg_resp) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "infra_auto", "arguments": {"assetId": sg.id(), "args": ["docker restart api"]}}})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(sg_resp.contains("ran docker restart api"));

        let (st, _, hk_resp) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "infra_exec", "arguments": {"assetId": hk.id(), "args": ["docker restart api"]}}})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(hk_resp.contains("confirmation_required"));

        // 8. Calling ws_read_file directly on delegate_only project is rejected even if bypassed tools/list
        let (st, _, ws_resp) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth_hdr),
            Some(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "ws_read_file", "arguments": {"projectId": "prj_web", "workspaceId": "ws_1", "path": "index.js"}}})),
        )
        .await;
        assert_eq!(st, 200);
        assert!(ws_resp.contains("delegate_only_blocked"));

        server.stop();
    }

    #[tokio::test]
    async fn live_mcp_elicitation_post_sse_accept_decline_spoof_and_get_sse_cancel() {
        use crate::env::EnvContext;
        use crate::model::project::ProjectWorkspaceInput;
        use crate::projects;
        use crate::remote::consent::{ElicitationBroker, LiveElicitationVerifier};

        crate::remote::ensure_tls_provider();
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let ws_dir = dir.path().join("SiteRepo");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(ws_dir.join("hello.txt"), "old headline\n").unwrap();

        let now_iso = "2026-12-17T00:00:00Z";
        let mut workspaces = projects::build_workspaces(
            &[ProjectWorkspaceInput {
                id: None,
                env_id: EnvId::windows(),
                path: ws_dir.to_string_lossy().into_owned(),
                label: Some("site/".into()),
            }],
            &[],
            &[EnvContext::windows(&paths)],
            true,
            now_iso,
        )
        .unwrap();
        workspaces[0].mode = Mode::ConfirmChanges;
        workspaces[0].remote_access = WorkspaceRemoteAccess {
            enabled: true,
            read_files: true,
            edit_files: true,
            run_commands: true,
            delegate_only: false,
            summary_only: false,
        };
        let ws_id = workspaces[0].id.clone();

        let db = Db::open_in_memory().unwrap();
        db.put_remote_config(&RemoteConfig {
            enabled: true,
            ..Default::default()
        })
        .unwrap();
        db.upsert_project(&Project {
            id: "prj_live".into(),
            name: "Live Site".into(),
            summary: String::new(),
            revision: 1,
            workspaces,
            links: vec![],
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: true,
                allow_ws_edit: true,
                allow_ws_exec: true,
                allow_delegate: false,
                delegate_only: false,
                summary_only: false,
            },
            execution_pref: ProjectExecutionPreference::default(),
            created_at: now_iso.into(),
            updated_at: now_iso.into(),
        })
        .unwrap();

        let now = crate::time::now_secs();
        let (mut client_a, bearer_a, _) = oauth::create_remote_client(
            &db,
            "Client A",
            RemoteClientPreset::Claude,
            RemoteAuthMethod::Bearer,
            now,
        )
        .unwrap();
        client_a.project_grants.push(RemoteProjectGrant {
            project_id: "prj_live".into(),
            allow_metadata: true,
            allow_memory: true,
            allow_handoff: true,
            allow_ws_read: true,
            allow_ws_edit: true,
            allow_ws_exec: true,
            allow_delegate: false,
            delegate_only: false,
            return_scope: RemoteReturnScope::Full,
        });
        db.upsert_remote_client(&client_a).unwrap();

        let (client_b, bearer_b, _) = oauth::create_remote_client(
            &db,
            "Client B",
            RemoteClientPreset::Custom,
            RemoteAuthMethod::Bearer,
            now,
        )
        .unwrap();
        let _ = client_b;
        let auth_a = format!("Bearer {}", bearer_a.unwrap());
        let auth_b = format!("Bearer {}", bearer_b.unwrap());

        let broker = Arc::new(ElicitationBroker::with_timeout(Duration::from_secs(5)));
        let verifier = Arc::new(LiveElicitationVerifier::new(Arc::clone(&broker)));
        let ctx = Arc::new(McpToolContext {
            paths,
            db: Arc::new(Mutex::new(db)),
            infra_executor: Arc::new(FakeInfra),
            consent_verifier: verifier,
            delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
            overview_cache: Default::default(),
            desktop_bridge: None,
        });
        let issuer_override = Arc::new(Mutex::new(None));
        let mut server = start_public_server(0, issuer_override, ctx).await.unwrap();
        let port = server.addr.port();
        let http = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}/mcp");

        // 1. Initialize client A with elicitation capability
        let init_resp = http
            .post(&base)
            .header("Authorization", &auth_a)
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": { "elicitation": { "form": {} } },
                        "clientInfo": { "name": "Claude Mobile", "version": "1.0" }
                    }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(init_resp.status().as_u16(), 200);
        let session_a = init_resp
            .headers()
            .get("mcp-session-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        let old_sha = crate::workspace::sha256_hex(b"old headline\n");
        let new_sha = crate::workspace::sha256_hex(b"new headline\n");

        // 2. Call ws_edit_file over POST SSE -> server emits elicitation/create -> spoof from B fails -> A accepts -> edit succeeds!
        let mut sse_resp = http
            .post(&base)
            .header("Authorization", &auth_a)
            .header("Mcp-Session-Id", &session_a)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "tools/call",
                    "params": {
                        "name": "ws_edit_file",
                        "arguments": {
                            "projectId": "prj_live",
                            "workspaceId": ws_id,
                            "path": "hello.txt",
                            "expectedSha256": old_sha,
                            "newContent": "new headline\n"
                        }
                    }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status().as_u16(), 200);
        assert!(
            sse_resp
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("text/event-stream")
        );

        let mut buf = String::new();
        let elicitation_msg: Value = loop {
            let chunk = sse_resp.chunk().await.unwrap().expect("elicitation SSE chunk");
            buf.push_str(&String::from_utf8_lossy(&chunk));
            if let Some(idx) = buf.find("\n\n") {
                let frame = buf[..idx].to_string();
                buf = buf[idx + 2..].to_string();
                if let Some(data_line) = frame.lines().find(|l| l.starts_with("data:")) {
                    let v: Value = serde_json::from_str(data_line.trim_start_matches("data:").trim()).unwrap();
                    if v.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                        break v;
                    }
                }
            }
        };
        let elicit_id = elicitation_msg["id"].as_str().unwrap().to_string();
        assert_eq!(elicitation_msg["params"]["mode"], "form");

        // Cross-client spoof from Client B must be rejected (400) and NOT resolve Client A's pending elicitation
        let spoof = http
            .post(&base)
            .header("Authorization", &auth_b)
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "id": elicit_id,
                    "result": { "action": "accept", "content": { "confirm": true } }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(spoof.status().as_u16(), 400);
        assert_eq!(std::fs::read_to_string(ws_dir.join("hello.txt")).unwrap(), "old headline\n");

        // Real confirmation from Client A with matching Mcp-Session-Id resolves the elicitation
        let confirm = http
            .post(&base)
            .header("Authorization", &auth_a)
            .header("Mcp-Session-Id", &session_a)
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "id": elicit_id,
                    "result": { "action": "accept", "content": { "confirm": true } }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(confirm.status().as_u16(), 202);

        // Read final JSON-RPC tool response on the original POST SSE stream
        while let Some(chunk) = sse_resp.chunk().await.unwrap() {
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(buf.contains("\"isError\":false"), "expected success SSE frame, got: {buf}");
        assert_eq!(std::fs::read_to_string(ws_dir.join("hello.txt")).unwrap(), "new headline\n");

        // 3. Decline via GET /mcp SSE stream + plain JSON POST /mcp -> must NOT modify file!
        let mut get_sse = http
            .get(&base)
            .header("Authorization", &auth_a)
            .header("Mcp-Session-Id", &session_a)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(get_sse.status().as_u16(), 200);
        // Drain initial ready frame
        let _ = get_sse.chunk().await.unwrap();

        let http_call_task = {
            let http = http.clone();
            let base = base.clone();
            let auth_a = auth_a.clone();
            let session_a = session_a.clone();
            let ws_id = ws_id.clone();
            let expected = new_sha.clone();
            tokio::spawn(async move {
                http.post(&base)
                    .header("Authorization", &auth_a)
                    .header("Mcp-Session-Id", &session_a)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json")
                    .body(
                        serde_json::to_vec(&json!({
                            "jsonrpc": "2.0",
                            "id": 11,
                            "method": "tools/call",
                            "params": {
                                "name": "ws_edit_file",
                                "arguments": {
                                    "projectId": "prj_live",
                                    "workspaceId": ws_id,
                                    "path": "hello.txt",
                                    "expectedSha256": expected,
                                    "newContent": "should not be written\n"
                                }
                            }
                        }))
                        .unwrap(),
                    )
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap()
            })
        };

        let mut get_buf = String::new();
        let second_elicit: Value = 'outer: loop {
            let chunk = get_sse.chunk().await.unwrap().expect("GET SSE elicitation chunk");
            get_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = get_buf.find("\n\n") {
                let frame = get_buf[..idx].to_string();
                get_buf = get_buf[idx + 2..].to_string();
                if let Some(data_line) = frame.lines().find(|l| l.starts_with("data:"))
                    && let Ok(v) = serde_json::from_str::<Value>(data_line.trim_start_matches("data:").trim())
                    && v.get("method").and_then(Value::as_str) == Some("elicitation/create")
                {
                    break 'outer v;
                }
            }
        };
        let second_id = second_elicit["id"].as_str().unwrap().to_string();

        // Decline must reject without writing to workspace
        let decline = http
            .post(&base)
            .header("Authorization", &auth_a)
            .header("Mcp-Session-Id", &session_a)
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "id": second_id,
                    "result": { "action": "decline" }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(decline.status().as_u16(), 202);
        let decline_body = http_call_task.await.unwrap();
        assert!(decline_body.contains("confirmation_required"), "got: {decline_body}");
        assert_eq!(std::fs::read_to_string(ws_dir.join("hello.txt")).unwrap(), "new headline\n");

        // 4. notifications/cancelled cancels pending elicitation immediately
        let cancel_call_task = {
            let http = http.clone();
            let base = base.clone();
            let auth_a = auth_a.clone();
            let session_a = session_a.clone();
            let ws_id = ws_id.clone();
            let expected = new_sha.clone();
            tokio::spawn(async move {
                http.post(&base)
                    .header("Authorization", &auth_a)
                    .header("Mcp-Session-Id", &session_a)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json")
                    .body(
                        serde_json::to_vec(&json!({
                            "jsonrpc": "2.0",
                            "id": 12,
                            "method": "tools/call",
                            "params": {
                                "name": "ws_edit_file",
                                "arguments": {
                                    "projectId": "prj_live",
                                    "workspaceId": ws_id,
                                    "path": "hello.txt",
                                    "expectedSha256": expected,
                                    "newContent": "cancelled edit\n"
                                }
                            }
                        }))
                        .unwrap(),
                    )
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap()
            })
        };
        let third_elicit: Value = 'outer2: loop {
            let chunk = get_sse.chunk().await.unwrap().expect("GET SSE elicitation chunk 2");
            get_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = get_buf.find("\n\n") {
                let frame = get_buf[..idx].to_string();
                get_buf = get_buf[idx + 2..].to_string();
                if let Some(data_line) = frame.lines().find(|l| l.starts_with("data:"))
                    && let Ok(v) = serde_json::from_str::<Value>(data_line.trim_start_matches("data:").trim())
                    && v.get("method").and_then(Value::as_str) == Some("elicitation/create")
                {
                    break 'outer2 v;
                }
            }
        };
        assert!(third_elicit["id"].as_str().is_some());
        let cancel_notif = http
            .post(&base)
            .header("Authorization", &auth_a)
            .header("Mcp-Session-Id", &session_a)
            .header("Content-Type", "application/json")
            .body(
                serde_json::to_vec(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": { "requestId": 12 }
                }))
                .unwrap(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(cancel_notif.status().as_u16(), 202);
        let cancelled_body = cancel_call_task.await.unwrap();
        assert!(cancelled_body.contains("confirmation_required"), "got: {cancelled_body}");
        assert_eq!(std::fs::read_to_string(ws_dir.join("hello.txt")).unwrap(), "new headline\n");

        drop(get_sse);
        server.stop();
    }

    #[tokio::test]
    async fn p14b_remote_mcp_memory_search_update_by_id_and_revocation_cache_narrowing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let db = Arc::new(Mutex::new(Db::open(&paths.db_file()).unwrap()));
        let overview_cache = crate::remote::tools::OverviewCache::default();

        let hk = Asset::Vps(crate::testkit::hk_edge());
        let sg = Asset::Vps(crate::testkit::sg_db());
        let now = crate::time::now_secs();
        let now_iso = crate::time::format_rfc3339(now);

        let (client_id, bearer) = {
            let db_g = db.lock().unwrap();
            db_g.put_remote_config(&RemoteConfig {
                enabled: true,
                allow_unauthenticated_initialize: false,
                ..Default::default()
            })
            .unwrap();
            db_g.upsert_asset(&hk).unwrap();
            db_g.upsert_asset(&sg).unwrap();
            let prj = Project {
                id: "prj_wiki".into(),
                name: "CloudLink 官网".into(),
                summary: "官网与下载直链".into(),
                revision: 1,
                workspaces: vec![],
                links: vec![],
                remote_access: crate::model::delegation::ProjectRemoteAccess {
                    enabled: true,
                    allow_metadata: true,
                    allow_ws_read: false,
                    allow_ws_edit: false,
                    allow_ws_exec: false,
                    allow_delegate: false,
                    delegate_only: false,
                    summary_only: false,
                },
                execution_pref: Default::default(),
                created_at: now_iso.clone(),
                updated_at: now_iso.clone(),
            };
            db_g.upsert_project(&prj).unwrap();

            let (mut client, tok, _) = oauth::create_remote_client(
                &db_g,
                "Remote Wiki Agent",
                RemoteClientPreset::Claude,
                RemoteAuthMethod::Bearer,
                now,
            )
            .unwrap();
            client.asset_grants.push(RemoteAssetGrant {
                asset_id: hk.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            client.project_grants.push(RemoteProjectGrant {
                project_id: "prj_wiki".into(),
                allow_metadata: true,
                allow_memory: true,
                allow_handoff: true,
                allow_ws_read: false,
                allow_ws_edit: false,
                allow_ws_exec: false,
                allow_delegate: false,
                delegate_only: false,
                return_scope: RemoteReturnScope::Full,
            });
            db_g.upsert_remote_client(&client).unwrap();
            (client.id, tok.unwrap())
        };

        let ctx = Arc::new(McpToolContext {
            paths,
            db: Arc::clone(&db),
            infra_executor: Arc::new(FakeInfra),
            consent_verifier: Arc::new(ToggleConsent(Mutex::new(Consent::Once))),
            delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
            overview_cache: overview_cache.clone(),
            desktop_bridge: None,
        });
        let mut server = start_public_server(0, Arc::new(Mutex::new(None)), ctx).await.unwrap();
        let port = server.addr.port();
        let auth = format!("Bearer {bearer}");

        // 1. tools/list 包含 memory_search 且保留 memory_read / memory_write
        let (st, _, body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})),
        )
        .await;
        assert_eq!(st, 200);
        let list_val: Value = serde_json::from_str(&body).unwrap();
        let names: Vec<&str> = list_val["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"memory_search"));
        assert!(names.contains(&"memory_read"));
        assert!(names.contains(&"memory_write"));

        // 2. 远程创建知识页并关联授权项目与 hk
        let (st, _, body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "scope": "project",
                        "projectId": "prj_wiki",
                        "assetIds": [hk.id()],
                        "topic": "download",
                        "title": "官网下载直链排查",
                        "content": "初次排查发现下载路由指向旧包名。",
                        "kind": "verified-fact",
                        "evidence": "curl -I 404",
                        "links": [
                            {
                                "toKind": "project",
                                "toId": "prj_wiki",
                                "relation": "troubleshooting",
                                "meaning": "官网下载故障",
                                "verification": "verified"
                            },
                            {
                                "toKind": "asset",
                                "toId": hk.id(),
                                "relation": "depends-on",
                                "meaning": "香港反代入口",
                                "verification": "unverified"
                            }
                        ]
                    }
                }
            })),
        )
        .await;
        assert_eq!(st, 200);
        let created: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(created["result"]["isError"], json!(false), "{created}");
        let entry_id = created["result"]["structuredContent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(created["result"]["structuredContent"]["revision"], json!(1));
        assert_eq!(
            created["result"]["structuredContent"]["links"].as_array().unwrap().len(),
            2
        );

        // 3. 远程 memory_search 找到原页与关联；memory_read 返回 linksByEntry 与 revisionsByEntry
        let (_, _, s_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "memory_search", "arguments": { "query": "旧包名" } }
            })),
        )
        .await;
        let search_val: Value = serde_json::from_str(&s_body).unwrap();
        assert_eq!(search_val["result"]["structuredContent"]["totalVisible"], json!(1));
        assert_eq!(
            search_val["result"]["structuredContent"]["hits"][0]["entry"]["id"],
            json!(entry_id)
        );

        let (_, _, r_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "memory_read",
                    "arguments": { "id": entry_id, "includeRevisions": true }
                }
            })),
        )
        .await;
        let read_val: Value = serde_json::from_str(&r_body).unwrap();
        assert_eq!(
            read_val["result"]["structuredContent"]["linksByEntry"][&entry_id]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            read_val["result"]["structuredContent"]["revisionsByEntry"][&entry_id]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 4. 过期 expectedRevision 返回 memory_stale；未授权链接目标返回 remote_scope_restricted
        let (_, _, stale_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "id": entry_id,
                        "expectedRevision": 99,
                        "scope": "project",
                        "projectId": "prj_wiki",
                        "title": "官网下载直链排查",
                        "content": "stale update"
                    }
                }
            })),
        )
        .await;
        let stale_val: Value = serde_json::from_str(&stale_body).unwrap();
        assert_eq!(stale_val["result"]["isError"], json!(true));
        assert_eq!(
            stale_val["result"]["structuredContent"]["error"],
            json!("memory_stale")
        );

        let (_, _, denied_link_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "id": entry_id,
                        "expectedRevision": 1,
                        "scope": "project",
                        "projectId": "prj_wiki",
                        "title": "官网下载直链排查",
                        "content": "try unauthorized link",
                        "links": [{ "toKind": "asset", "toId": sg.id(), "relation": "relates-to" }]
                    }
                }
            })),
        )
        .await;
        let denied_val: Value = serde_json::from_str(&denied_link_body).unwrap();
        assert_eq!(
            denied_val["result"]["structuredContent"]["error"],
            json!("remote_scope_restricted")
        );

        // 5. 按 id + expectedRevision 修订原页为 v2
        let (_, _, upd_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "id": entry_id,
                        "expectedRevision": 1,
                        "scope": "project",
                        "projectId": "prj_wiki",
                        "assetIds": [hk.id()],
                        "topic": "download",
                        "title": "官网下载直链排查",
                        "content": "已核实并修正包名规则，/download/windows 返回 302。",
                        "kind": "verified-fact",
                        "evidence": "curl -I 302"
                    }
                }
            })),
        )
        .await;
        let upd_val: Value = serde_json::from_str(&upd_body).unwrap();
        assert_eq!(upd_val["result"]["isError"], json!(false), "{upd_val}");
        assert_eq!(upd_val["result"]["structuredContent"]["revision"], json!(2));

        // 6. 填充 infra_overview 缓存后收窄客户端项目权限并清缓存，验证概览、索引、检索同步收窄
        let (_, _, ov1_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "infra_overview", "arguments": {} }
            })),
        )
        .await;
        let ov1: Value = serde_json::from_str(&ov1_body).unwrap();
        assert_eq!(ov1["result"]["structuredContent"]["projects"].as_array().unwrap().len(), 1);

        {
            let db_g = db.lock().unwrap();
            let mut c = db_g.require_remote_client(&client_id).unwrap();
            c.project_grants.clear();
            c.revision += 1;
            db_g.upsert_remote_client(&c).unwrap();
        }
        overview_cache.clear();

        let (_, _, ov2_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "infra_overview", "arguments": {} }
            })),
        )
        .await;
        let ov2: Value = serde_json::from_str(&ov2_body).unwrap();
        assert!(ov2["result"]["structuredContent"]["projects"].as_array().unwrap().is_empty());

        let (_, _, s2_body) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&auth),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "memory_search", "arguments": { "query": "302" } }
            })),
        )
        .await;
        let s2: Value = serde_json::from_str(&s2_body).unwrap();
        assert_eq!(s2["result"]["structuredContent"]["totalVisible"], json!(0));

        server.stop();
    }

    async fn http_call_with_session(
        port: u16,
        method: &str,
        path: &str,
        auth: Option<&str>,
        session_id: Option<&str>,
        body: Option<Value>,
    ) -> (u16, HashMap<String, String>, String) {
        crate::remote::ensure_tls_provider();
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}{path}");
        let mut req = client.request(method.parse().unwrap(), url);
        if let Some(a) = auth {
            req = req.header("Authorization", a);
        }
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        if let Some(b) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(serde_json::to_vec(&b).unwrap());
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let hdrs = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let text = resp.text().await.unwrap();
        (status, hdrs, text)
    }

    #[tokio::test]
    async fn p14d_direct_url_mcp_roundtrip_sharing_isolation_consent_reset_and_redaction() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::isolated_in(dir.path());
        let db = Arc::new(std::sync::Mutex::new(Db::open_in_memory().unwrap()));
        let hk = Asset::Vps(crate::testkit::hk_edge());
        let sg = Asset::Vps(crate::testkit::sg_db());
        let now = 1_766_200_000;

        let (direct1_id, secret1, direct2_id, secret2, bearer_legacy) = {
            let db_g = db.lock().unwrap();
            db_g.put_remote_config(&RemoteConfig {
                enabled: true,
                allow_unauthenticated_initialize: true,
                ..Default::default()
            })
            .unwrap();
            db_g.upsert_asset(&hk).unwrap();
            db_g.upsert_asset(&sg).unwrap();
            let (d1, s1) = oauth::create_direct_url_client(&db_g, "默认专属地址", true, now).unwrap();
            let (d2, s2) = oauth::create_direct_url_client(&db_g, "独立只读地址", false, now).unwrap();
            let (mut leg, b_tok, _) = oauth::create_remote_client(
                &db_g,
                "Legacy Bearer",
                RemoteClientPreset::Orca,
                RemoteAuthMethod::Bearer,
                now,
            )
            .unwrap();
            leg.asset_grants.push(RemoteAssetGrant {
                asset_id: hk.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            db_g.upsert_remote_client(&leg).unwrap();
            (d1.id, s1, d2.id, s2, b_tok.unwrap())
        };

        let consent = Arc::new(ToggleConsent(Mutex::new(Consent::Unverified)));
        let overview_cache = crate::remote::tools::OverviewCache::default();
        let ctx = Arc::new(McpToolContext {
            paths,
            db: Arc::clone(&db),
            infra_executor: Arc::new(FakeInfra),
            consent_verifier: Arc::clone(&consent) as Arc<dyn RemoteConsentVerifier>,
            delegation: Arc::new(DelegationManager::new(Arc::new(FakeDelegationDriver::default()))),
            overview_cache: overview_cache.clone(),
            desktop_bridge: None,
        });
        let issuer = Arc::new(Mutex::new(Some("https://direct-test.example.com".into())));
        let mut server = start_public_server(0, issuer, ctx).await.unwrap();
        let port = server.addr.port();

        // 1. 专属地址密钥绝不能充当旧版 /mcp Bearer 令牌
        let (cross_st, _, _) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&format!("Bearer {secret1}")),
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
        )
        .await;
        assert_eq!(cross_st, 401);

        // 2. 无效专属地址返回 401、不返回 OAuth WWW-Authenticate、且绝不回显路径密钥
        let bad_secret = "clm_invalid_secret_value_should_never_echo_999";
        let (bad_st, bad_hdrs, bad_body) = http_call(
            port,
            "POST",
            &format!("/mcp/{bad_secret}"),
            None,
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})),
        )
        .await;
        assert_eq!(bad_st, 401);
        assert!(!bad_hdrs.contains_key("www-authenticate"));
        assert!(!bad_body.contains(bad_secret));

        // 3. 脱敏函数必须隐藏 /mcp/<secret> 与 clm_... 密钥
        let redacted = sanitize_public_text(
            &format!("failed calling https://demo.trycloudflare.com/mcp/{secret1} with token {secret1}"),
            512,
        );
        assert!(!redacted.contains(&secret1));
        assert!(redacted.contains("/mcp/[redacted]"));

        // 4. 初始空范围：仅凭 URL 即可初始化与列工具，返回空资产集合，无需账号/OAuth/配对码/额外请求头
        let path1 = format!("/mcp/{secret1}");
        let (init_st, init_hdrs, init_body) = http_call(
            port,
            "POST",
            &path1,
            None,
            Some(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "elicitation": { "form": {} } },
                    "clientInfo": { "name": "ChatApp A", "version": "1.0" }
                }
            })),
        )
        .await;
        assert_eq!(init_st, 200, "{init_body}");
        let sid_a = init_hdrs.get("mcp-session-id").expect("session id").clone();

        let (_, _, list_empty_body) = http_call_with_session(
            port,
            "POST",
            &path1,
            None,
            Some(&sid_a),
            Some(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})),
        )
        .await;
        let list_empty: Value = serde_json::from_str(&list_empty_body).unwrap();
        let tool_names: Vec<&str> = list_empty["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(!tool_names.contains(&"infra_query"));
        assert!(!tool_names.contains(&"infra_exec"));

        // 5. 为地址 1 开放 hk_edge（read/query/change），为地址 2 开放 sg_db（read/query）
        {
            let db_g = db.lock().unwrap();
            let mut c1 = db_g.require_remote_client(&direct1_id).unwrap();
            c1.asset_grants.push(RemoteAssetGrant {
                asset_id: hk.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: true,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            db_g.upsert_remote_client(&c1).unwrap();
            let mut c2 = db_g.require_remote_client(&direct2_id).unwrap();
            c2.asset_grants.push(RemoteAssetGrant {
                asset_id: sg.id().into(),
                allow_read: true,
                allow_query: true,
                allow_change: false,
                allow_dangerous: false,
                include_future_scope: false,
                return_scope: RemoteReturnScope::Full,
            });
            db_g.upsert_remote_client(&c2).unwrap();
        }
        overview_cache.clear();

        // 第二个应用使用同一地址 1 初始化，共享权限与撤销状态
        let (init_b_st, init_b_hdrs, _) = http_call(
            port,
            "POST",
            &path1,
            None,
            Some(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "ChatApp B", "version": "2.0" }
                }
            })),
        )
        .await;
        assert_eq!(init_b_st, 200);
        let sid_b = init_b_hdrs.get("mcp-session-id").expect("session id b").clone();
        assert_ne!(sid_a, sid_b);

        // 两应用均可执行获准查询 hk_edge，且不可见 sg_db
        for sid in [&sid_a, &sid_b] {
            let (q_st, _, q_body) = http_call_with_session(
                port,
                "POST",
                &path1,
                None,
                Some(sid),
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": 11,
                    "method": "tools/call",
                    "params": {
                        "name": "infra_query",
                        "arguments": { "assetId": hk.id(), "args": ["uptime"] }
                    }
                })),
            )
            .await;
            assert_eq!(q_st, 200);
            let qv: Value = serde_json::from_str(&q_body).unwrap();
            assert_eq!(qv["result"]["isError"], json!(false), "{qv}");
        }

        // 独立地址 2 仅可见 sg_db，访问 hk_edge 被拒绝
        let path2 = format!("/mcp/{secret2}");
        let (_, h2, _) = http_call(
            port,
            "POST",
            &path2,
            None,
            Some(json!({"jsonrpc": "2.0", "id": 12, "method": "initialize", "params": {}})),
        )
        .await;
        let sid_2 = h2.get("mcp-session-id").unwrap().clone();
        let (_, _, denied_hk_body) = http_call_with_session(
            port,
            "POST",
            &path2,
            None,
            Some(&sid_2),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": "infra_query", "arguments": { "assetId": hk.id(), "args": ["uptime"] } }
            })),
        )
        .await;
        let denied_hk: Value = serde_json::from_str(&denied_hk_body).unwrap();
        assert_eq!(denied_hk["result"]["isError"], json!(true));
        assert_eq!(
            denied_hk["result"]["structuredContent"]["error"],
            json!("remote_scope_restricted"),
            "{denied_hk}"
        );

        // 6. 需确认变更遵循 §8.8.2：无法核实单次同意时暂停，核实 Consent::Once 后放行
        let (_, _, paused_body) = http_call_with_session(
            port,
            "POST",
            &path1,
            None,
            Some(&sid_a),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": { "name": "infra_exec", "arguments": { "assetId": hk.id(), "args": ["systemctl", "reload", "nginx"] } }
            })),
        )
        .await;
        let paused_val: Value = serde_json::from_str(&paused_body).unwrap();
        assert_eq!(paused_val["result"]["isError"], json!(true));
        assert_ne!(
            paused_val["result"]["structuredContent"]["error"],
            json!("invalid_params"),
            "{paused_val}"
        );

        *consent.0.lock().unwrap() = Consent::Once;
        let (_, _, approved_body) = http_call_with_session(
            port,
            "POST",
            &path1,
            None,
            Some(&sid_a),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 15,
                "method": "tools/call",
                "params": { "name": "infra_exec", "arguments": { "assetId": hk.id(), "args": ["systemctl", "reload", "nginx"] } }
            })),
        )
        .await;
        let approved_val: Value = serde_json::from_str(&approved_body).unwrap();
        assert_eq!(approved_val["result"]["isError"], json!(false), "{approved_val}");

        // 7. 重置地址 1：旧地址和旧会话立即 401；新地址配合旧 Mcp-Session-Id 仍 401；新会话沿用原授权
        let secret1_new = {
            let db_g = db.lock().unwrap();
            let (_client, new_plain, old_hashes) =
                oauth::reset_direct_url_secret(&db_g, &direct1_id, now + 10).unwrap();
            assert!(!old_hashes.is_empty());
            new_plain
        };
        let (old_st, _, _) = http_call_with_session(
            port,
            "POST",
            &path1,
            None,
            Some(&sid_a),
            Some(json!({"jsonrpc": "2.0", "id": 16, "method": "tools/list"})),
        )
        .await;
        assert_eq!(old_st, 401);

        let path1_new = format!("/mcp/{secret1_new}");
        let (stale_sid_st, _, _) = http_call_with_session(
            port,
            "POST",
            &path1_new,
            None,
            Some(&sid_b),
            Some(json!({"jsonrpc": "2.0", "id": 17, "method": "tools/list"})),
        )
        .await;
        assert_eq!(stale_sid_st, 401);

        let (fresh_init_st, fresh_hdrs, _) = http_call(
            port,
            "POST",
            &path1_new,
            None,
            Some(json!({"jsonrpc": "2.0", "id": 18, "method": "initialize", "params": {}})),
        )
        .await;
        assert_eq!(fresh_init_st, 200);
        let sid_fresh = fresh_hdrs.get("mcp-session-id").unwrap().clone();
        let (_, _, q_after_reset) = http_call_with_session(
            port,
            "POST",
            &path1_new,
            None,
            Some(&sid_fresh),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 19,
                "method": "tools/call",
                "params": { "name": "infra_query", "arguments": { "assetId": hk.id(), "args": ["uptime"] } }
            })),
        )
        .await;
        let q_after_val: Value = serde_json::from_str(&q_after_reset).unwrap();
        assert_eq!(q_after_val["result"]["isError"], json!(false), "{q_after_val}");

        // 8. 撤销地址 1 后其新地址失效，独立地址 2 与旧版 /mcp Bearer 仍正常工作
        {
            let db_g = db.lock().unwrap();
            let mut c1 = db_g.require_remote_client(&direct1_id).unwrap();
            c1.revoked = true;
            db_g.revoke_tokens_for_client(&c1.id).unwrap();
            db_g.upsert_remote_client(&c1).unwrap();
        }
        let (rev_st, _, _) = http_call_with_session(
            port,
            "POST",
            &path1_new,
            None,
            Some(&sid_fresh),
            Some(json!({"jsonrpc": "2.0", "id": 20, "method": "tools/list"})),
        )
        .await;
        assert_eq!(rev_st, 401);

        let (d2_ok, _, _) = http_call_with_session(
            port,
            "POST",
            &path2,
            None,
            Some(&sid_2),
            Some(json!({"jsonrpc": "2.0", "id": 21, "method": "tools/list"})),
        )
        .await;
        assert_eq!(d2_ok, 200);

        let (leg_ok, _, _) = http_call(
            port,
            "POST",
            "/mcp",
            Some(&format!("Bearer {bearer_legacy}")),
            Some(json!({"jsonrpc": "2.0", "id": 22, "method": "tools/list"})),
        )
        .await;
        assert_eq!(leg_ok, 200);

        server.stop();
    }
}
