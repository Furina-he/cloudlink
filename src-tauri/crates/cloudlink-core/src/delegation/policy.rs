//! P12c 执行方式判定纯引擎（PRD §8.8.6）：
//! 选择顺序：用户本次明确指定 ＞ 项目偏好 ＞ 全局偏好 ＞ AI 建议。
//! 权限与限制独立于偏好：仅允许委派始终禁用直接源码访问，离线设备绝不静默改派。

use crate::model::delegation::{
    ExecutionChoiceOption, ExecutionModeChoice, ExecutionOptionAction, ExecutionPreference,
    ExecutionPreferenceSource, ExecutionResolution, ExecutionResolutionKind, Executor,
    GlobalExecutionConfig,
};
use crate::model::project::Project;
use crate::model::remote::{RemoteProjectGrant, RemoteReturnScope};

#[derive(Debug, Clone, Default)]
pub struct ExecutionDecisionContext {
    pub explicit_mode: Option<ExecutionModeChoice>,
    pub explicit_executor_id: Option<String>,
    pub explicit_device_id: Option<String>,
    pub is_plain_read_only_query: bool,
    pub read_only_phase: bool,
    pub direct_authorized: bool,
    pub remember_for_project: bool,
}

fn find_executor<'a>(
    executors: &'a [Executor],
    executor_id: Option<&str>,
    device_id: Option<&str>,
) -> Option<&'a Executor> {
    if let Some(id) = executor_id {
        if let Some(dev) = device_id
            && let Some(exact) = executors.iter().find(|e| e.id == id && e.device_id == dev)
        {
            return Some(exact);
        }
        return executors.iter().find(|e| e.id == id);
    }
    if let Some(dev) = device_id {
        let ready_on_dev: Vec<&Executor> = executors
            .iter()
            .filter(|e| e.device_id == dev && e.ready_for_delegation())
            .collect();
        if ready_on_dev.len() == 1 {
            return Some(ready_on_dev[0]);
        }
        if ready_on_dev.len() > 1 {
            // 同一设备存在多个就绪执行端时，不静默猜第一个，交由调用方列出候选
            return None;
        }
        let any_on_dev: Vec<&Executor> = executors.iter().filter(|e| e.device_id == dev).collect();
        if any_on_dev.len() == 1 {
            return Some(any_on_dev[0]);
        }
        return None;
    }
    // 未显式指定执行端或设备、且无默认执行端时，绝不静默挑第一个执行端
    None
}

fn effective_preference(
    global: &GlobalExecutionConfig,
    project: Option<&Project>,
) -> (ExecutionPreference, ExecutionPreferenceSource) {
    if let Some(prj) = project
        && let Some(mode) = prj.execution_pref.mode
    {
        return (mode, ExecutionPreferenceSource::Project);
    }
    (global.default_preference, ExecutionPreferenceSource::Global)
}

fn effective_default_device<'a>(
    global: &'a GlobalExecutionConfig,
    project: Option<&'a Project>,
) -> Option<&'a str> {
    project
        .and_then(|p| p.execution_pref.default_device_id.as_deref())
        .or(global.default_device_id.as_deref())
}

fn effective_default_executor<'a>(
    global: &'a GlobalExecutionConfig,
    project: Option<&'a Project>,
) -> Option<&'a str> {
    project
        .and_then(|p| p.execution_pref.default_executor_id.as_deref())
        .or(global.default_executor_id.as_deref())
}

fn build_text_prompt(options: &[ExecutionChoiceOption], heading: &str, can_remember: bool) -> String {
    let mut lines = vec![heading.to_string()];
    for (idx, opt) in options.iter().enumerate() {
        let rec = if opt.recommended { " (Recommended)" } else { "" };
        lines.push(format!("{}. {}{} — {}", idx + 1, opt.label, rec, opt.reason));
    }
    if can_remember {
        lines.push("Tip: Reply with \"remember for this project\" only if you want to save this choice as the project's default preference.".into());
    }
    lines.join("\n")
}

/// 按 PRD §8.8.6 计算当前请求的执行方式、可用选项、推荐理由与文字提示
pub fn resolve_execution(
    global: &GlobalExecutionConfig,
    project: Option<&Project>,
    grant: Option<&RemoteProjectGrant>,
    executors: &[Executor],
    ctx: &ExecutionDecisionContext,
) -> ExecutionResolution {
    let delegate_only = project.is_some_and(|p| p.remote_access.delegate_only)
        || grant.is_some_and(|g| g.delegate_only);
    let summary_only = project.is_some_and(|p| p.remote_access.summary_only)
        || grant.is_some_and(|g| g.return_scope == RemoteReturnScope::SummaryOnly);

    let direct_allowed = ctx.direct_authorized && !delegate_only;
    let paused = super::delegation_paused();
    let project_delegate_allowed = project.is_none_or(|p| p.remote_access.enabled && p.remote_access.allow_delegate);
    let grant_delegate_allowed = grant.is_none_or(|g| g.allow_delegate);
    let delegation_permitted =
        !paused && global.allow_remote_delegation && project_delegate_allowed && grant_delegate_allowed;

    let ready_executors: Vec<&Executor> = if delegation_permitted {
        executors
            .iter()
            .filter(|e| e.ready_for_delegation())
            .collect()
    } else {
        Vec::new()
    };

    let (eff_pref, pref_source) = effective_preference(global, project);
    let default_dev = effective_default_device(global, project);
    let default_exec = effective_default_executor(global, project);
    let can_remember = project.is_some();

    // 1. 普通只读查询且用户未显式指定执行者：若当前 AI 有直接查询权限则直接处理，跳过执行者选择
    if ctx.is_plain_read_only_query
        && ctx.explicit_mode.is_none()
        && ctx.explicit_executor_id.is_none()
        && direct_allowed
    {
        return ExecutionResolution {
            kind: ExecutionResolutionKind::Direct,
            effective_preference: eff_pref,
            source: ExecutionPreferenceSource::Policy,
            selected_mode: Some(ExecutionModeChoice::Direct),
            selected_executor_id: None,
            device_label: None,
            read_only_phase: ctx.read_only_phase,
            delegate_only,
            summary_only,
            reason_id: None,
            options: Vec::new(),
            text_prompt: "Plain read-only query authorized for direct execution.".into(),
            can_remember_for_project: false,
            preference_saved: false,
        };
    }

    // 2. 用户本次明确指定（优先级最高：本次指定 > 项目偏好 > 全局偏好 > AI 建议）
    if ctx.explicit_mode.is_some() || ctx.explicit_executor_id.is_some() {
        let requested_mode = ctx.explicit_mode.unwrap_or(ExecutionModeChoice::Delegate);
        match requested_mode {
            ExecutionModeChoice::Direct => {
                if direct_allowed {
                    return ExecutionResolution {
                        kind: ExecutionResolutionKind::Direct,
                        effective_preference: eff_pref,
                        source: ExecutionPreferenceSource::Explicit,
                        selected_mode: Some(ExecutionModeChoice::Direct),
                        selected_executor_id: None,
                        device_label: None,
                        read_only_phase: ctx.read_only_phase,
                        delegate_only,
                        summary_only,
                        reason_id: None,
                        options: Vec::new(),
                        text_prompt: "Using direct execution as explicitly requested for this task.".into(),
                        can_remember_for_project: can_remember,
                        preference_saved: false,
                    };
                }
                // 直接执行被禁止（如仅允许委派或无直接权限）：说明原因并只列出可行委派选项
                let mut options = Vec::new();
                for (i, ex) in ready_executors.iter().enumerate() {
                    options.push(ExecutionChoiceOption {
                        action: ExecutionOptionAction::Delegate,
                        label: format!("Delegate to {} ({})", ex.label, ex.device_label),
                        executor_id: Some(ex.id.clone()),
                        device_label: Some(ex.device_label.clone()),
                        recommended: i == 0,
                        reason: if delegate_only {
                            "Project is restricted to delegate-only execution.".into()
                        } else {
                            "Direct execution is not authorized for this client.".into()
                        },
                    });
                }
                let reason_id = if delegate_only {
                    "delegate-only-blocked"
                } else {
                    "direct-unauthorized"
                };
                return ExecutionResolution {
                    kind: ExecutionResolutionKind::Unavailable,
                    effective_preference: eff_pref,
                    source: ExecutionPreferenceSource::Explicit,
                    selected_mode: None,
                    selected_executor_id: None,
                    device_label: None,
                    read_only_phase: ctx.read_only_phase,
                    delegate_only,
                    summary_only,
                    reason_id: Some(reason_id.into()),
                    text_prompt: build_text_prompt(
                        &options,
                        if delegate_only {
                            "Direct execution is disabled because this project is delegate-only. Choose an available executor:"
                        } else {
                            "Direct execution is not authorized. Available alternatives:"
                        },
                        false,
                    ),
                    options,
                    can_remember_for_project: false,
                    preference_saved: false,
                };
            }
            ExecutionModeChoice::Delegate => {
                if !delegation_permitted {
                    let mut options = Vec::new();
                    if direct_allowed {
                        options.push(ExecutionChoiceOption {
                            action: ExecutionOptionAction::Direct,
                            label: "Execute directly with current AI".into(),
                            executor_id: None,
                            device_label: None,
                            recommended: true,
                            reason: if paused {
                                "Coding Agent delegation is currently paused.".into()
                            } else {
                                "Remote delegation is currently disabled.".into()
                            },
                        });
                    }
                    return ExecutionResolution {
                        kind: ExecutionResolutionKind::Unavailable,
                        effective_preference: eff_pref,
                        source: ExecutionPreferenceSource::Explicit,
                        selected_mode: None,
                        selected_executor_id: None,
                        device_label: None,
                        read_only_phase: ctx.read_only_phase,
                        delegate_only,
                        summary_only,
                        reason_id: Some(if paused { "delegation-paused" } else { "delegation-disabled" }.into()),
                        text_prompt: build_text_prompt(
                            &options,
                            if paused {
                                "Coding Agent delegation is currently paused."
                            } else {
                                "Delegation is not enabled for this environment or project."
                            },
                            false,
                        ),
                        options,
                        can_remember_for_project: false,
                        preference_saved: false,
                    };
                }

                let target_id = ctx.explicit_executor_id.as_deref().or(default_exec);
                let target_dev = ctx.explicit_device_id.as_deref().or(default_dev);
                let target = find_executor(executors, target_id, target_dev);
                if let Some(ex) = target {
                    if ex.ready_for_delegation() {
                        return ExecutionResolution {
                            kind: ExecutionResolutionKind::Delegate,
                            effective_preference: eff_pref,
                            source: ExecutionPreferenceSource::Explicit,
                            selected_mode: Some(ExecutionModeChoice::Delegate),
                            selected_executor_id: Some(ex.id.clone()),
                            device_label: Some(ex.device_label.clone()),
                            read_only_phase: ctx.read_only_phase,
                            delegate_only,
                            summary_only,
                            reason_id: None,
                            options: Vec::new(),
                            text_prompt: format!(
                                "Delegating to {} on {} as explicitly requested.",
                                ex.label, ex.device_label
                            ),
                            can_remember_for_project: can_remember,
                            preference_saved: false,
                        };
                    }
                    // 指定设备离线或执行端不可用：保留原选择并列出可行替代（绝不静默改派！）
                    return build_offline_or_unavailable_delegate(
                        ex,
                        eff_pref,
                        ExecutionPreferenceSource::Explicit,
                        direct_allowed,
                        delegate_only,
                        summary_only,
                        ctx.read_only_phase,
                        &ready_executors,
                    );
                }
                if target_id.is_none() && !ready_executors.is_empty() {
                    return build_choice_resolution(
                        eff_pref,
                        ExecutionPreferenceSource::Explicit,
                        false,
                        delegate_only,
                        summary_only,
                        ctx.read_only_phase,
                        &ready_executors,
                        can_remember,
                        "Multiple delegated executors are available. Choose which executor to use:",
                    );
                }
                return ExecutionResolution {
                    kind: ExecutionResolutionKind::Unavailable,
                    effective_preference: eff_pref,
                    source: ExecutionPreferenceSource::Explicit,
                    selected_mode: None,
                    selected_executor_id: None,
                    device_label: None,
                    read_only_phase: ctx.read_only_phase,
                    delegate_only,
                    summary_only,
                    reason_id: Some("executor-unavailable".into()),
                    options: Vec::new(),
                    text_prompt: "No verified executor is currently available for delegation.".into(),
                    can_remember_for_project: false,
                    preference_saved: false,
                };
            }
        }
    }

    // 3. 按有效偏好（项目偏好 > 全局偏好）处理
    match eff_pref {
        ExecutionPreference::PreferDirect => {
            if direct_allowed {
                return ExecutionResolution {
                    kind: ExecutionResolutionKind::Direct,
                    effective_preference: eff_pref,
                    source: pref_source,
                    selected_mode: Some(ExecutionModeChoice::Direct),
                    selected_executor_id: None,
                    device_label: None,
                    read_only_phase: ctx.read_only_phase,
                    delegate_only,
                    summary_only,
                    reason_id: None,
                    options: Vec::new(),
                    text_prompt: "Following preference: direct execution.".into(),
                    can_remember_for_project: can_remember,
                    preference_saved: false,
                };
            }
            // 优先直接但当前无直接权限（如 delegate_only）：给出可行委派选项由用户确认
            build_choice_resolution(
                eff_pref,
                pref_source,
                false,
                delegate_only,
                summary_only,
                ctx.read_only_phase,
                &ready_executors,
                can_remember,
                "Direct execution is unavailable under current permissions. Choose an executor:",
            )
        }
        ExecutionPreference::PreferDelegate => {
            if paused && direct_allowed {
                return ExecutionResolution {
                    kind: ExecutionResolutionKind::Direct,
                    effective_preference: eff_pref,
                    source: pref_source,
                    selected_mode: Some(ExecutionModeChoice::Direct),
                    selected_executor_id: None,
                    device_label: None,
                    read_only_phase: ctx.read_only_phase,
                    delegate_only,
                    summary_only,
                    reason_id: Some("delegation-paused".into()),
                    options: Vec::new(),
                    text_prompt: "Coding Agent delegation is currently paused; proceeding directly with current AI."
                        .into(),
                    can_remember_for_project: false,
                    preference_saved: false,
                };
            }
            if delegation_permitted
                && let Some(ex) = find_executor(executors, default_exec, default_dev)
            {
                if ex.ready_for_delegation() {
                    return ExecutionResolution {
                        kind: ExecutionResolutionKind::Delegate,
                        effective_preference: eff_pref,
                        source: pref_source,
                        selected_mode: Some(ExecutionModeChoice::Delegate),
                        selected_executor_id: Some(ex.id.clone()),
                        device_label: Some(ex.device_label.clone()),
                        read_only_phase: ctx.read_only_phase,
                        delegate_only,
                        summary_only,
                        reason_id: None,
                        options: Vec::new(),
                        text_prompt: format!("Following preference: delegating to {} on {}.", ex.label, ex.device_label),
                        can_remember_for_project: can_remember,
                        preference_saved: false,
                    };
                }
                return build_offline_or_unavailable_delegate(
                    ex,
                    eff_pref,
                    pref_source,
                    direct_allowed,
                    delegate_only,
                    summary_only,
                    ctx.read_only_phase,
                    &ready_executors,
                );
            }
            build_choice_resolution(
                eff_pref,
                pref_source,
                direct_allowed,
                delegate_only,
                summary_only,
                ctx.read_only_phase,
                &ready_executors,
                can_remember,
                "Preferred delegate executor is not configured or unavailable. Choose how to proceed:",
            )
        }
        ExecutionPreference::AskAsNeeded => {
            // 只有直接执行可用时按请求直接处理
            if direct_allowed && ready_executors.is_empty() {
                return ExecutionResolution {
                    kind: ExecutionResolutionKind::Direct,
                    effective_preference: eff_pref,
                    source: pref_source,
                    selected_mode: Some(ExecutionModeChoice::Direct),
                    selected_executor_id: None,
                    device_label: None,
                    read_only_phase: ctx.read_only_phase,
                    delegate_only,
                    summary_only,
                    reason_id: None,
                    options: Vec::new(),
                    text_prompt: "Only direct execution is currently available; proceeding directly.".into(),
                    can_remember_for_project: can_remember,
                    preference_saved: false,
                };
            }
            // 多种方式可行，或仅委派可用（PRD §8.8.6：仅委派可用时先说明接手设备与 Agent，等用户选定后派发）
            build_choice_resolution(
                eff_pref,
                pref_source,
                direct_allowed,
                delegate_only,
                summary_only,
                ctx.read_only_phase,
                &ready_executors,
                can_remember,
                if direct_allowed {
                    "Multiple execution options are available. Choose how to run this task:"
                } else {
                    "Only delegated execution is available. Confirm the target device and agent before dispatching:"
                },
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_offline_or_unavailable_delegate(
    target: &Executor,
    eff_pref: ExecutionPreference,
    source: ExecutionPreferenceSource,
    direct_allowed: bool,
    delegate_only: bool,
    summary_only: bool,
    read_only_phase: bool,
    ready_executors: &[&Executor],
) -> ExecutionResolution {
    let offline = !target.online;
    let mut options = Vec::new();
    if offline {
        options.push(ExecutionChoiceOption {
            action: ExecutionOptionAction::WaitDevice,
            label: format!("Wait for {} to come online", target.device_label),
            executor_id: Some(target.id.clone()),
            device_label: Some(target.device_label.clone()),
            recommended: false,
            reason: format!(
                "{} is currently offline; task will re-verify before starting once online.",
                target.device_label
            ),
        });
    }
    if direct_allowed {
        options.push(ExecutionChoiceOption {
            action: ExecutionOptionAction::Direct,
            label: "Switch to direct execution".into(),
            executor_id: None,
            device_label: None,
            recommended: true,
            reason: "Run with current AI within authorized scope.".into(),
        });
    }
    for ex in ready_executors {
        if ex.id != target.id {
            options.push(ExecutionChoiceOption {
                action: ExecutionOptionAction::SwitchExecutor,
                label: format!("Use {} ({})", ex.label, ex.device_label),
                executor_id: Some(ex.id.clone()),
                device_label: Some(ex.device_label.clone()),
                recommended: !direct_allowed,
                reason: "Verified online executor available now.".into(),
            });
        }
    }
    let heading = if offline {
        format!(
            "Target device {} for {} is currently offline. Choose how to proceed:",
            target.device_label, target.label
        )
    } else {
        format!(
            "Target executor {} is currently unavailable. Choose an alternative:",
            target.label
        )
    };
    ExecutionResolution {
        kind: ExecutionResolutionKind::Unavailable,
        effective_preference: eff_pref,
        source,
        selected_mode: None,
        selected_executor_id: Some(target.id.clone()),
        device_label: Some(target.device_label.clone()),
        read_only_phase,
        delegate_only,
        summary_only,
        reason_id: Some(if offline { "device-offline" } else { "executor-unavailable" }.into()),
        text_prompt: build_text_prompt(&options, &heading, false),
        options,
        can_remember_for_project: false,
        preference_saved: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_choice_resolution(
    eff_pref: ExecutionPreference,
    source: ExecutionPreferenceSource,
    direct_allowed: bool,
    delegate_only: bool,
    summary_only: bool,
    read_only_phase: bool,
    ready_executors: &[&Executor],
    can_remember: bool,
    heading: &str,
) -> ExecutionResolution {
    let mut options = Vec::new();
    if direct_allowed {
        options.push(ExecutionChoiceOption {
            action: ExecutionOptionAction::Direct,
            label: "Direct execution".into(),
            executor_id: None,
            device_label: None,
            recommended: ready_executors.is_empty(),
            reason: "Current AI inspects and applies authorized changes directly.".into(),
        });
    }
    for (idx, ex) in ready_executors.iter().enumerate() {
        options.push(ExecutionChoiceOption {
            action: ExecutionOptionAction::Delegate,
            label: format!("Delegate to {} ({})", ex.label, ex.device_label),
            executor_id: Some(ex.id.clone()),
            device_label: Some(ex.device_label.clone()),
            recommended: idx == 0,
            reason: format!(
                "Verified background coding agent on {} ({}).",
                ex.device_label,
                ex.env_id.as_str()
            ),
        });
    }
    if options.is_empty() {
        return ExecutionResolution {
            kind: ExecutionResolutionKind::Unavailable,
            effective_preference: eff_pref,
            source,
            selected_mode: None,
            selected_executor_id: None,
            device_label: None,
            read_only_phase,
            delegate_only,
            summary_only,
            reason_id: Some("no-execution-option".into()),
            text_prompt: "Neither direct execution nor delegated executors are currently authorized and available.".into(),
            options,
            can_remember_for_project: false,
            preference_saved: false,
        };
    }
    ExecutionResolution {
        kind: ExecutionResolutionKind::NeedsChoice,
        effective_preference: eff_pref,
        source,
        selected_mode: None,
        selected_executor_id: None,
        device_label: None,
        read_only_phase,
        delegate_only,
        summary_only,
        reason_id: None,
        text_prompt: build_text_prompt(&options, heading, can_remember),
        options,
        can_remember_for_project: can_remember,
        preference_saved: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::delegation::{
        ExecutorCapabilities, ProjectExecutionPreference, ProjectRemoteAccess,
    };
    use crate::model::delivery::AgentBrand;
    use crate::model::env::EnvId;

    fn exec(id: &str, online: bool) -> Executor {
        Executor {
            id: id.into(),
            device_id: "dev_main".into(),
            device_label: "主力电脑".into(),
            env_id: EnvId::windows(),
            agent: AgentBrand::Codex,
            label: "Codex".into(),
            binary_path: Some("codex.exe".into()),
            version: Some("0.160.0".into()),
            enabled: true,
            online,
            available: true,
            remote: false,
            experimental: false,
            endpoint_url: None,
            ssh_asset_id: None,
            capabilities: ExecutorCapabilities {
                can_start: true,
                can_query: true,
                can_cancel: true,
                can_resume: true,
                enforces_scope: true,
                returns_diff: true,
                supports_summary_only: true,
            },
            unavailable_reason: None,
            verified_at: Some("2026-12-17T00:00:00Z".into()),
            evidence: Some("verified".into()),
        }
    }

    fn project_with(
        pref: Option<ExecutionPreference>,
        delegate_only: bool,
        summary_only: bool,
    ) -> Project {
        Project {
            id: "prj_1".into(),
            name: "Website".into(),
            summary: String::new(),
            revision: 1,
            workspaces: vec![],
            links: vec![],
            remote_access: ProjectRemoteAccess {
                enabled: true,
                allow_metadata: true,
                allow_ws_read: !delegate_only,
                allow_ws_edit: !delegate_only,
                allow_ws_exec: !delegate_only,
                allow_delegate: true,
                delegate_only,
                summary_only,
            },
            execution_pref: ProjectExecutionPreference {
                mode: pref,
                default_device_id: None,
                default_executor_id: None,
            },
            created_at: "2026-12-17T00:00:00Z".into(),
            updated_at: "2026-12-17T00:00:00Z".into(),
        }
    }

    #[test]
    fn paused_delegation_never_selects_delegate_and_preserves_delegate_only_guard() {
        let global = GlobalExecutionConfig {
            default_preference: ExecutionPreference::PreferDirect,
            default_device_id: None,
            default_executor_id: Some("ex_codex".into()),
            allow_remote_delegation: true,
            revision: 1,
        };
        let prj = project_with(Some(ExecutionPreference::PreferDelegate), false, false);
        let executors = vec![exec("ex_codex", true)];

        // Explicit direct works when project is not delegate-only
        let r1 = resolve_execution(
            &global,
            Some(&prj),
            None,
            &executors,
            &ExecutionDecisionContext {
                explicit_mode: Some(ExecutionModeChoice::Direct),
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(r1.kind, ExecutionResolutionKind::Direct);
        assert_eq!(r1.source, ExecutionPreferenceSource::Explicit);

        // Stored project prefer-delegate never launches delegation while paused; falls back to direct if authorized
        let r2 = resolve_execution(
            &global,
            Some(&prj),
            None,
            &executors,
            &ExecutionDecisionContext {
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(r2.kind, ExecutionResolutionKind::Direct);
        assert!(!r2.options.iter().any(|o| o.action == ExecutionOptionAction::Delegate));

        // Explicit delegate request returns delegation-paused
        let r3 = resolve_execution(
            &global,
            Some(&prj),
            None,
            &executors,
            &ExecutionDecisionContext {
                explicit_mode: Some(ExecutionModeChoice::Delegate),
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(r3.kind, ExecutionResolutionKind::Unavailable);
        assert_eq!(r3.reason_id.as_deref(), Some("delegation-paused"));
        assert!(!r3.options.iter().any(|o| o.action == ExecutionOptionAction::Delegate));
    }

    #[test]
    fn plain_read_only_query_runs_directly_and_explicit_delegate_is_paused() {
        let global = GlobalExecutionConfig {
            default_preference: ExecutionPreference::PreferDelegate,
            default_device_id: None,
            default_executor_id: Some("ex_codex".into()),
            allow_remote_delegation: true,
            revision: 1,
        };
        let executors = vec![exec("ex_codex", true)];
        let auto_query = resolve_execution(
            &global,
            None,
            None,
            &executors,
            &ExecutionDecisionContext {
                is_plain_read_only_query: true,
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(auto_query.kind, ExecutionResolutionKind::Direct);

        let explicit_delegate_query = resolve_execution(
            &global,
            None,
            None,
            &executors,
            &ExecutionDecisionContext {
                is_plain_read_only_query: true,
                explicit_mode: Some(ExecutionModeChoice::Delegate),
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(explicit_delegate_query.kind, ExecutionResolutionKind::Unavailable);
        assert_eq!(explicit_delegate_query.reason_id.as_deref(), Some("delegation-paused"));
    }

    #[test]
    fn delegate_only_still_blocks_direct_without_widening_permissions_while_paused() {
        let global = GlobalExecutionConfig {
            default_preference: ExecutionPreference::AskAsNeeded,
            default_device_id: None,
            default_executor_id: Some("ex_codex".into()),
            allow_remote_delegation: true,
            revision: 1,
        };
        let prj = project_with(None, true, true);
        let online = vec![exec("ex_codex", true)];
        let direct_try = resolve_execution(
            &global,
            Some(&prj),
            None,
            &online,
            &ExecutionDecisionContext {
                explicit_mode: Some(ExecutionModeChoice::Direct),
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(direct_try.kind, ExecutionResolutionKind::Unavailable);
        assert_eq!(direct_try.reason_id.as_deref(), Some("delegate-only-blocked"));
        assert!(direct_try.delegate_only);
        assert!(direct_try.summary_only);
        assert!(direct_try.options.is_empty());

        let delegate_try = resolve_execution(
            &global,
            Some(&prj),
            None,
            &online,
            &ExecutionDecisionContext {
                explicit_mode: Some(ExecutionModeChoice::Delegate),
                explicit_executor_id: Some("ex_codex".into()),
                direct_authorized: true,
                ..Default::default()
            },
        );
        assert_eq!(delegate_try.kind, ExecutionResolutionKind::Unavailable);
        assert_eq!(delegate_try.reason_id.as_deref(), Some("delegation-paused"));
        assert!(delegate_try.delegate_only);
        assert!(!delegate_try.options.iter().any(|o| o.action == ExecutionOptionAction::Direct));
    }
}
