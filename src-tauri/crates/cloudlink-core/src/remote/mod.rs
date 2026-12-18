//! P12a–b 远程接入核心：PublicServer（物理端口隔离）、OAuth 2.1 PKCE、RFC 9728、Streamable HTTP MCP 与托管 cloudflared 隧道。

pub mod consent;
pub mod oauth;
pub mod server;
pub mod tools;
pub mod tunnel;

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::compile::secrets;
use crate::model::remote::{RemoteAssetGrant, RemoteProjectGrant};

/// 确保 rustls 已安装 ring 加密提供程序（reqwest 使用 rustls-no-provider，需先安装默认 provider）
pub fn ensure_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// 生成密码学随机的 URL-safe 令牌（使用系统 CSPRNG）
pub fn random_token(prefix: &str, bytes_len: usize) -> std::io::Result<String> {
    let mut buf = vec![0u8; bytes_len];
    let mut filled = 0;
    while filled < bytes_len {
        let chunk = guard_rules::runtime::nonce()?;
        for pair in chunk.as_bytes().chunks_exact(2) {
            if filled >= bytes_len {
                break;
            }
            let hex = std::str::from_utf8(pair).unwrap_or("00");
            buf[filled] = u8::from_str_radix(hex, 16).unwrap_or(0);
            filled += 1;
        }
    }
    let encoded = URL_SAFE_NO_PAD.encode(&buf);
    if prefix.is_empty() {
        Ok(encoded)
    } else {
        Ok(format!("{prefix}_{encoded}"))
    }
}

/// 计算令牌或授权码的 SHA-256 十六进制摘要（数据库只保存摘要，永不保存明文）
pub fn hash_secret(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 恒时比较两个字符串（用于令牌摘要与 PKCE 校验，防时序侧信道）
pub fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    bool::from(ab.ct_eq(bb))
}

/// 校验 OAuth 2.1 PKCE S256：`BASE64URL(SHA256(verifier)) == challenge`
pub fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    if !(43..=128).contains(&verifier.len()) || challenge.is_empty() {
        return false;
    }
    if !verifier
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    {
        return false;
    }
    let digest = Sha256::digest(verifier.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(digest);
    ct_eq(&computed, challenge)
}

/// 提取令牌前 12 个可见字符作为界面辨识前缀
pub fn token_prefix(token: &str) -> String {
    token.chars().take(12).collect()
}

/// 提取专属地址密钥前 8 个可见字符（如 `clm_a1b2`），剩余高熵随机段绝不回显到界面或日志
pub fn direct_secret_prefix(secret: &str) -> String {
    secret.chars().take(8).collect()
}

/// 构造脱敏展示用的专属地址（`https://<host>/mcp/clm_xxxx••••••••`）
pub fn format_masked_direct_url(base_url: &str, token_prefix: Option<&str>) -> String {
    let base = base_url.trim_end_matches('/');
    let prefix = token_prefix.filter(|p| !p.is_empty()).unwrap_or("clm_••••");
    format!("{base}/mcp/{prefix}••••••••")
}

/// 判断一次授权更新是否属于「首次开放或扩大范围」（PRD P12a：扩围前必须经用户明确确认）
pub fn is_grant_expansion(
    old_assets: &[RemoteAssetGrant],
    new_assets: &[RemoteAssetGrant],
    old_projects: &[RemoteProjectGrant],
    new_projects: &[RemoteProjectGrant],
) -> bool {
    for next in new_assets {
        if !next.has_any() {
            continue;
        }
        let Some(prev) = old_assets.iter().find(|a| a.asset_id == next.asset_id && a.has_any()) else {
            return true;
        };
        if (next.allow_read && !prev.allow_read)
            || (next.allow_query && !prev.allow_query)
            || (next.allow_change && !prev.allow_change)
            || (next.allow_dangerous && !prev.allow_dangerous)
            || (next.include_future_scope && !prev.include_future_scope)
            || (next.return_scope == crate::model::remote::RemoteReturnScope::Full
                && prev.return_scope == crate::model::remote::RemoteReturnScope::SummaryOnly)
        {
            return true;
        }
    }
    for next in new_projects {
        if !next.has_any() {
            continue;
        }
        let Some(prev) = old_projects
            .iter()
            .find(|p| p.project_id == next.project_id && p.has_any())
        else {
            return true;
        };
        if (next.allow_metadata && !prev.allow_metadata)
            || (next.allow_memory && !prev.allow_memory)
            || (next.allow_handoff && !prev.allow_handoff)
            || (next.allow_ws_read && !prev.allow_ws_read)
            || (next.allow_ws_edit && !prev.allow_ws_edit)
            || (next.allow_ws_exec && !prev.allow_ws_exec)
            || (next.allow_delegate && !prev.allow_delegate)
            || (!next.delegate_only && prev.delegate_only)
            || (next.return_scope == crate::model::remote::RemoteReturnScope::Full
                && prev.return_scope == crate::model::remote::RemoteReturnScope::SummaryOnly)
        {
            return true;
        }
    }
    false
}

/// 公网响应脱敏：截断宿主机绝对路径、Windows UNC 路径、内部堆栈与疑似凭据（PRD §8.8.4）
pub fn sanitize_public_text(raw: &str, max_bytes: usize) -> String {
    let mut text = raw.replace('\0', "");
    // 截断堆栈回溯
    if let Some(idx) = text.find("\nstack backtrace:").or_else(|| text.find("   at ")) {
        text.truncate(idx);
    }
    // 抹除 Windows 盘符路径、UNC 路径与常见 Unix 家目录路径
    static PATH_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = PATH_RE.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)(?:\\\\\?\\|\\\\wsl\.localhost\\[^\s"'`]+|[a-z]:\\[^\s"'`<>|]+|/(?:home|users|root|opt|var/lib|etc)/[^\s"'`]+)"#,
        )
        .expect("valid path sanitizer regex")
    });
    text = re.replace_all(&text, "[host-path]").into_owned();
    // 抹除 MCP 专属地址路径密钥与受管令牌，防止经由错误或诊断日志回显（PRD §8.8.4）
    static DIRECT_SECRET_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let secret_re = DIRECT_SECRET_RE.get_or_init(|| {
        regex::Regex::new(r"/mcp/[A-Za-z0-9_-]{8,}").expect("valid direct url sanitizer regex")
    });
    text = secret_re.replace_all(&text, "/mcp/[redacted]").into_owned();
    static TOKEN_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let token_re = TOKEN_RE.get_or_init(|| {
        regex::Regex::new(r"\b(?:clm|clk|cla|clr|clpair|clcode|clsec)_[A-Za-z0-9_-]{8,}\b")
            .expect("valid remote token sanitizer regex")
    });
    text = token_re.replace_all(&text, "[redacted]").into_owned();
    // 密钥与 Token 扫描脱敏
    let scanner = secrets::Scanner::get();
    if !scanner.scan(&text).is_empty() {
        text = scanner.redact(&guard_rules::redact(&text));
    }
    if text.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n...[truncated]");
    }
    text
}

/// 公网执行适配器：由桌面端注入真实 SSH/CLI 运行器，单元测试注入受控假执行器
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfraExecRequest {
    pub asset_id: String,
    pub env_id: String,
    pub entry: String,
    pub tool: Option<String>,
    pub args: Vec<String>,
    pub timeout_sec: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfraExecOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u32,
    pub timed_out: bool,
}

pub trait InfraCommandExecutor: Send + Sync {
    fn execute(&self, req: &InfraExecRequest) -> std::result::Result<InfraExecOutput, String>;
}

pub type SharedInfraExecutor = Arc<dyn InfraCommandExecutor>;
