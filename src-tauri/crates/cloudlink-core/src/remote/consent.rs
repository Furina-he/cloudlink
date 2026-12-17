//! P12a 单次确认与 MCP 原生 Elicitation 协调器（PRD F-311、§8.8.2）。
//! 强约束：
//! - 工具注解、入口名称、模型自报、对话中的执行方式选择与模型可见的 `confirm_token` 均绝不构成单次许可。
//! - 每次需要确认的操作必须绑定新鲜的单次许可（`request_id`、`client_id`、`grant_revision`、`policy_hash`、`target`、`input`），
//!   并在真正执行前复核授权修订、资源档位、客户端撤销状态与 5 分钟有效期。
//! - 客户端不支持可靠单次确认时暂停该操作，返回明确降级说明，保留已授权查询。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::execution::Consent;
use crate::remote::hash_secret;

/// 单次许可最长有效期（5 分钟，与 §8.7.4 一致）
pub const CONSENT_TTL_SECS: u64 = 300;

/// 需要向远程用户展示的单次确认请求（供 MCP `elicitation/create` 使用）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteConsentPrompt {
    pub request_id: String,
    pub client_id: String,
    pub risk_level: String, // "exec" | "danger" | "workspace-edit" | "workspace-exec"
    pub target_name: String,
    pub action_summary: String,
    pub impact_summary: String,
    pub grant_revision: u64,
    pub input_digest: String,
}

impl RemoteConsentPrompt {
    /// 构造标准 MCP `elicitation/create` JSON-RPC 参数
    pub fn to_elicitation_params(&self) -> Value {
        let heading = if self.risk_level == "danger" {
            "High-risk operation requires explicit one-time approval"
        } else {
            "Change operation requires explicit one-time approval"
        };
        json!({
            "mode": "form",
            "message": format!(
                "{heading}\nTarget: {}\nAction: {}\nImpact: {}\nGrant revision: {}",
                self.target_name, self.action_summary, self.impact_summary, self.grant_revision
            ),
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "confirm": {
                        "type": "boolean",
                        "title": "Allow this single operation once",
                        "default": false
                    }
                },
                "required": ["confirm"]
            }
        })
    }
}

/// 可信的宿主单次确认适配器（仅由 MCP 协议层的真实 `elicitation/create` 响应或测试适配器驱动）
pub trait RemoteConsentVerifier: Send + Sync {
    fn request_once(&self, prompt: &RemoteConsentPrompt, supports_elicitation: bool) -> Consent;

    /// 若当前确认器绑定了实时 MCP Streamable HTTP 双向确认通道，则返回其 broker 供 `PublicServer` 挂载 SSE 路由。
    fn elicitation_broker(&self) -> Option<Arc<ElicitationBroker>> {
        None
    }
}

/// 默认保守适配器：若没有实时的双向 SSE `elicitation/create` 通道，一律返回 `Consent::Unverified`（安全暂停）
pub struct FailClosedConsentVerifier;

impl RemoteConsentVerifier for FailClosedConsentVerifier {
    fn request_once(&self, _prompt: &RemoteConsentPrompt, _supports_elicitation: bool) -> Consent {
        Consent::Unverified
    }
}

struct CallTransportScope {
    client_id: String,
    session_id: Option<String>,
    call_id: Option<Value>,
    post_sse_tx: Option<UnboundedSender<Bytes>>,
}

thread_local! {
    static ACTIVE_CALL_TRANSPORT: RefCell<Option<CallTransportScope>> = const { RefCell::new(None) };
}

/// 绑定单次 `tools/call` 线程作用域的 SSE 传输上下文，退出时自动清理（RAII）。
pub struct CallTransportGuard {
    previous: Option<CallTransportScope>,
}

impl Drop for CallTransportGuard {
    fn drop(&mut self) {
        let prev = self.previous.take();
        ACTIVE_CALL_TRANSPORT.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

enum ElicitationReply {
    Response(Value),
    Cancelled,
}

struct PendingElicitation {
    client_id: String,
    session_id: Option<String>,
    call_id: Option<Value>,
    tx: mpsc::SyncSender<ElicitationReply>,
}

type SessionStreamKey = (String, String);
type SessionStreamsMap = HashMap<SessionStreamKey, Vec<UnboundedSender<Bytes>>>;

/// MCP Streamable HTTP 实时单次确认协调器：
/// - 维护 `GET /mcp` 会话 SSE 流与 `POST /mcp` 流式响应通道；
/// - 向支持 `elicitation` 的客户端推送 `elicitation/create` JSON-RPC 请求并阻塞等待同客户端同会话的真实答复；
/// - 拒绝跨客户端伪造、支持取消与超时降级，无法投递或无实时流时严格 fail-closed 返回 `Consent::Unverified`。
pub struct ElicitationBroker {
    timeout: Duration,
    get_streams: Mutex<SessionStreamsMap>,
    pending: Mutex<HashMap<String, PendingElicitation>>,
}

impl Default for ElicitationBroker {
    fn default() -> Self {
        Self::with_timeout(Duration::from_secs(CONSENT_TTL_SECS))
    }
}

impl ElicitationBroker {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout,
            get_streams: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn enter_call_transport(
        &self,
        client_id: String,
        session_id: Option<String>,
        call_id: Option<Value>,
        post_sse_tx: Option<UnboundedSender<Bytes>>,
    ) -> CallTransportGuard {
        let next = CallTransportScope {
            client_id,
            session_id,
            call_id,
            post_sse_tx,
        };
        let previous = ACTIVE_CALL_TRANSPORT.with(|slot| slot.borrow_mut().replace(next));
        CallTransportGuard { previous }
    }

    pub fn register_get_stream(&self, client_id: &str, session_id: &str, tx: UnboundedSender<Bytes>) {
        if let Ok(mut map) = self.get_streams.lock() {
            let entry = map
                .entry((client_id.to_string(), session_id.to_string()))
                .or_default();
            entry.retain(|sender| !sender.is_closed());
            entry.push(tx);
        }
    }

    pub fn close_session(&self, client_id: &str, session_id: &str) {
        if let Ok(mut map) = self.get_streams.lock() {
            map.remove(&(client_id.to_string(), session_id.to_string()));
        }
        if let Ok(mut pending) = self.pending.lock() {
            let keys: Vec<String> = pending
                .iter()
                .filter(|(_, p)| p.client_id == client_id && p.session_id.as_deref() == Some(session_id))
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                if let Some(p) = pending.remove(&key) {
                    let _ = p.tx.try_send(ElicitationReply::Cancelled);
                }
            }
        }
    }

    pub fn resolve_response(&self, client_id: &str, session_id: Option<&str>, rpc: &Value) -> bool {
        let Some(rpc_id) = rpc.get("id").and_then(Value::as_str) else {
            return false;
        };
        let entry = {
            let Ok(mut pending) = self.pending.lock() else {
                return false;
            };
            let matches_owner = pending.get(rpc_id).is_some_and(|p| {
                p.client_id == client_id
                    && p.session_id
                        .as_deref()
                        .is_none_or(|expected| session_id == Some(expected))
            });
            if !matches_owner {
                return false;
            }
            pending.remove(rpc_id)
        };
        let Some(entry) = entry else {
            return false;
        };
        let payload = if let Some(result) = rpc.get("result") {
            result.clone()
        } else {
            json!({})
        };
        let _ = entry.tx.try_send(ElicitationReply::Response(payload));
        true
    }

    pub fn cancel_call(&self, client_id: &str, session_id: Option<&str>, call_id: Option<&Value>) -> bool {
        let Some(target_call) = call_id else {
            return false;
        };
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        let keys: Vec<String> = pending
            .iter()
            .filter(|(_, p)| {
                p.client_id == client_id
                    && p.session_id
                        .as_deref()
                        .is_none_or(|expected| session_id == Some(expected))
                    && p.call_id.as_ref() == Some(target_call)
            })
            .map(|(k, _)| k.clone())
            .collect();
        let mut cancelled_any = false;
        for key in keys {
            if let Some(p) = pending.remove(&key) {
                let _ = p.tx.try_send(ElicitationReply::Cancelled);
                cancelled_any = true;
            }
        }
        cancelled_any
    }

    fn send_to_get_stream(&self, client_id: &str, session_id: &str, frame: Bytes) -> bool {
        let Ok(mut map) = self.get_streams.lock() else {
            return false;
        };
        let key = (client_id.to_string(), session_id.to_string());
        let Some(senders) = map.get_mut(&key) else {
            return false;
        };
        senders.retain(|s| !s.is_closed());
        let mut delivered = false;
        for sender in senders.iter() {
            if sender.send(frame.clone()).is_ok() {
                delivered = true;
                break;
            }
        }
        if senders.is_empty() {
            map.remove(&key);
        }
        delivered
    }
}

/// 生产桌面端注入的实时 MCP Elicitation 单次确认器。
/// 客户端不支持 Elicitation 或没有实时双向 SSE 通道时严格降级返回 `Consent::Unverified`。
pub struct LiveElicitationVerifier {
    broker: Arc<ElicitationBroker>,
}

impl LiveElicitationVerifier {
    pub fn new(broker: Arc<ElicitationBroker>) -> Self {
        Self { broker }
    }
}

impl RemoteConsentVerifier for LiveElicitationVerifier {
    fn request_once(&self, prompt: &RemoteConsentPrompt, supports_elicitation: bool) -> Consent {
        if !supports_elicitation {
            return Consent::Unverified;
        }
        let scope_snapshot = ACTIVE_CALL_TRANSPORT.with(|slot| {
            let borrowed = slot.borrow();
            borrowed.as_ref().map(|s| {
                (
                    s.client_id.clone(),
                    s.session_id.clone(),
                    s.call_id.clone(),
                    s.post_sse_tx.clone(),
                )
            })
        });
        let Some((client_id, session_id, call_id, post_sse_tx)) = scope_snapshot else {
            return Consent::Unverified;
        };
        if client_id != prompt.client_id {
            return Consent::Unverified;
        }

        let rpc_id = format!("elicit_{}", prompt.request_id);
        let request_payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "elicitation/create",
            "params": prompt.to_elicitation_params(),
        });
        let frame = Bytes::from(format!("event: message\ndata: {request_payload}\n\n"));

        let (tx, rx) = mpsc::sync_channel(1);
        {
            let Ok(mut pending) = self.broker.pending.lock() else {
                return Consent::Unverified;
            };
            pending.insert(
                rpc_id.clone(),
                PendingElicitation {
                    client_id: client_id.clone(),
                    session_id: session_id.clone(),
                    call_id,
                    tx,
                },
            );
        }

        let delivered = if let Some(post_tx) = post_sse_tx {
            post_tx.send(frame.clone()).is_ok()
        } else if let Some(sid) = session_id.as_deref() {
            self.broker.send_to_get_stream(&client_id, sid, frame)
        } else {
            false
        };

        if !delivered {
            if let Ok(mut pending) = self.broker.pending.lock() {
                pending.remove(&rpc_id);
            }
            return Consent::Unverified;
        }

        let outcome = match rx.recv_timeout(self.broker.timeout) {
            Ok(ElicitationReply::Response(val)) => parse_elicitation_response(&val),
            Ok(ElicitationReply::Cancelled) => Consent::Cancelled,
            Err(_) => Consent::Unverified,
        };
        if let Ok(mut pending) = self.broker.pending.lock() {
            pending.remove(&rpc_id);
        }
        outcome
    }

    fn elicitation_broker(&self) -> Option<Arc<ElicitationBroker>> {
        Some(Arc::clone(&self.broker))
    }
}

/// 解析 MCP `elicitation/create` 客户端响应（只有明确 `action == "accept"` 且 `content.confirm == true` 才算一次同意）
pub fn parse_elicitation_response(response: &Value) -> Consent {
    let action = response.get("action").and_then(Value::as_str).unwrap_or("");
    match action {
        "accept" => {
            let confirmed = response
                .get("content")
                .and_then(|c| c.get("confirm"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if confirmed {
                Consent::Once
            } else {
                Consent::Rejected
            }
        }
        "decline" => Consent::Rejected,
        "cancel" => Consent::Cancelled,
        _ => Consent::Unverified,
    }
}

/// 单次许可令牌（仅存内存，移动消费，最多启动一次）
pub struct RemoteLaunchPermit {
    binding: String,
    deadline: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemotePermitError {
    Unverified,
    Rejected,
    Cancelled,
    BindingChanged,
    Expired,
}

impl RemotePermitError {
    pub fn reason_id(&self) -> &'static str {
        match self {
            RemotePermitError::Unverified => "execution-consent-unverified",
            RemotePermitError::Rejected => "execution-rejected",
            RemotePermitError::Cancelled => "execution-cancelled",
            RemotePermitError::BindingChanged => "execution-permit-invalid",
            RemotePermitError::Expired => "execution-permit-expired",
        }
    }
}

fn compute_binding(
    request_id: &str,
    client_id: &str,
    grant_revision: u64,
    policy_fingerprint: &str,
    target_id: &str,
    input_digest: &str,
) -> String {
    hash_secret(&format!(
        "{request_id}|{client_id}|{grant_revision}|{policy_fingerprint}|{target_id}|{input_digest}"
    ))
}

impl RemoteLaunchPermit {
    pub fn authorize(
        prompt: &RemoteConsentPrompt,
        policy_fingerprint: &str,
        target_id: &str,
        supports_elicitation: bool,
        verifier: &dyn RemoteConsentVerifier,
    ) -> std::result::Result<Self, RemotePermitError> {
        // 客户端不支持可靠的单次确认能力时直接安全暂停（绝不采信模型参数或工具注解）
        if !supports_elicitation {
            return Err(RemotePermitError::Unverified);
        }
        let deadline = Instant::now() + Duration::from_secs(CONSENT_TTL_SECS);
        match verifier.request_once(prompt, supports_elicitation) {
            Consent::Once => Ok(Self {
                binding: compute_binding(
                    &prompt.request_id,
                    &prompt.client_id,
                    prompt.grant_revision,
                    policy_fingerprint,
                    target_id,
                    &prompt.input_digest,
                ),
                deadline,
            }),
            Consent::Unverified => Err(RemotePermitError::Unverified),
            Consent::Rejected => Err(RemotePermitError::Rejected),
            Consent::Cancelled => Err(RemotePermitError::Cancelled),
        }
    }

    /// 执行前消费唯一许可并重验上下文绑定（授权修订、策略、目标、输入摘要与有效期）
    pub fn consume(
        self,
        request_id: &str,
        client_id: &str,
        grant_revision: u64,
        policy_fingerprint: &str,
        target_id: &str,
        input_digest: &str,
    ) -> std::result::Result<(), RemotePermitError> {
        if Instant::now() >= self.deadline {
            return Err(RemotePermitError::Expired);
        }
        let expected = compute_binding(
            request_id,
            client_id,
            grant_revision,
            policy_fingerprint,
            target_id,
            input_digest,
        );
        if !crate::remote::ct_eq(&self.binding, &expected) {
            return Err(RemotePermitError::BindingChanged);
        }
        Ok(())
    }
}

pub type SharedConsentVerifier = Arc<dyn RemoteConsentVerifier>;

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedConsent(Consent);
    impl RemoteConsentVerifier for FixedConsent {
        fn request_once(&self, _prompt: &RemoteConsentPrompt, _supports: bool) -> Consent {
            match self.0 {
                Consent::Once => Consent::Once,
                Consent::Unverified => Consent::Unverified,
                Consent::Rejected => Consent::Rejected,
                Consent::Cancelled => Consent::Cancelled,
            }
        }
    }

    #[test]
    fn parses_elicitation_responses_strictly() {
        assert_eq!(
            parse_elicitation_response(&json!({"action": "accept", "content": {"confirm": true}})),
            Consent::Once
        );
        assert_eq!(
            parse_elicitation_response(&json!({"action": "accept", "content": {"confirm": false}})),
            Consent::Rejected
        );
        assert_eq!(
            parse_elicitation_response(&json!({"action": "decline"})),
            Consent::Rejected
        );
        assert_eq!(
            parse_elicitation_response(&json!({"action": "cancel"})),
            Consent::Cancelled
        );
        assert_eq!(parse_elicitation_response(&json!({})), Consent::Unverified);
    }

    #[test]
    fn permit_rejects_unverified_client_and_binding_drift() {
        let prompt = RemoteConsentPrompt {
            request_id: "req_1".into(),
            client_id: "rc_1".into(),
            risk_level: "exec".into(),
            target_name: "hk-edge".into(),
            action_summary: "docker restart api".into(),
            impact_summary: "routine change".into(),
            grant_revision: 3,
            input_digest: "abc".into(),
        };
        assert_eq!(
            RemoteLaunchPermit::authorize(&prompt, "pol1", "ast_1", false, &FixedConsent(Consent::Once)).err(),
            Some(RemotePermitError::Unverified)
        );
        let permit =
            RemoteLaunchPermit::authorize(&prompt, "pol1", "ast_1", true, &FixedConsent(Consent::Once)).unwrap();
        // 授权修订或策略变化立即失效
        assert_eq!(
            permit.consume("req_1", "rc_1", 4, "pol1", "ast_1", "abc"),
            Err(RemotePermitError::BindingChanged)
        );
        let ok =
            RemoteLaunchPermit::authorize(&prompt, "pol1", "ast_1", true, &FixedConsent(Consent::Once)).unwrap();
        assert_eq!(ok.consume("req_1", "rc_1", 3, "pol1", "ast_1", "abc"), Ok(()));
    }
}
