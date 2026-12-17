//! P12a 单次确认与 MCP 原生 Elicitation 协调器（PRD F-311、§8.8.2）。
//! 强约束：
//! - 工具注解、入口名称、模型自报、对话中的执行方式选择与模型可见的 `confirm_token` 均绝不构成单次许可。
//! - 每次需要确认的操作必须绑定新鲜的单次许可（`request_id`、`client_id`、`grant_revision`、`policy_hash`、`target`、`input`），
//!   并在真正执行前复核授权修订、资源档位、客户端撤销状态与 5 分钟有效期。
//! - 客户端不支持可靠单次确认时暂停该操作，返回明确降级说明，保留已授权查询。

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
}

/// 默认保守适配器：若没有实时的双向 SSE `elicitation/create` 通道，一律返回 `Consent::Unverified`（安全暂停）
pub struct FailClosedConsentVerifier;

impl RemoteConsentVerifier for FailClosedConsentVerifier {
    fn request_once(&self, _prompt: &RemoteConsentPrompt, _supports_elicitation: bool) -> Consent {
        Consent::Unverified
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
