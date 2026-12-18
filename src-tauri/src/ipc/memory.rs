//! P11c 共享记忆与任务交接 IPC 协调：
//! - 记忆读写、修订回退、旧笔记并入、任务交接全部走 SQLite 与 `~/.cloudlink/memory/`，绝不触发 Skill 重编译。
//! - 启动时执行幂等旧笔记迁移与 L1 自动维护；资源/项目删除或探测完成后同步刷新过期标记。

use super::backend::Backend;
use crate::error::{AppError, Result};
use crate::memory::{self, VisibilityScope, tasks};
use crate::model::memory::*;
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::task::*;
use crate::params;

impl Backend {
    // A collection refresh (migration, maintenance or reset) has its own sequence,
    // independent of each entry's optimistic revision.
    pub(super) fn emit_memory_snapshot(&self, include_tasks: bool) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let revision = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        self.emit(
            "memory://changed",
            &serde_json::json!({"entryId":"*", "revision":revision}),
        );
        if include_tasks {
            self.emit(
                "tasks://changed",
                &serde_json::json!({"taskId":"*", "revision":revision}),
            );
        }
    }

    /// 读取桌面端共享记忆全量总览（含控预算后的 `MEMORY.md` 索引与 L2 整理建议）。
    pub fn get_memory_overview(&self) -> Result<MemoryOverview> {
        let now = crate::time::now_secs();
        let db = self.database()?;
        let assets = db.list_assets()?;
        let projects = db.list_projects()?;
        let entries = db.list_memory_entries()?;
        let index = memory::build_index(&db, &VisibilityScope::desktop(), None, &assets, &projects, now)?;
        let migration = db.get_memory_migration()?;
        Ok(MemoryOverview {
            sync_pending: db.memory_sync_pending()?,
            entries,
            index,
            migration,
        })
    }

    pub fn list_memory_revisions(&self, entry_id: &str) -> Result<Vec<MemoryRevision>> {
        let db = self.database()?;
        memory::list_visible_revisions(&db, &VisibilityScope::desktop(), entry_id)
    }

    /// P14b/c：构建桌面端全量或单节点 1-hop 局部记忆图谱快照（实时解析最新标题与同名消歧）。
    pub fn get_memory_graph(
        &self,
        focus_kind: Option<MemoryNodeKind>,
        focus_id: Option<String>,
    ) -> Result<MemoryGraphSnapshot> {
        let focus = match (focus_kind, focus_id.as_deref()) {
            (Some(k), Some(id)) if !id.trim().is_empty() => Some((k, id.trim())),
            (None, None) => None,
            _ => return Err(AppError::ipc(IpcErrorId::SettingsInvalid)),
        };
        let now = crate::time::now_secs();
        let db = self.database()?;
        memory::build_graph(&db, &VisibilityScope::desktop(), focus, now)
    }

    /// P14b/c：按关键词、作用域、项目、资源、主题或邻接节点检索共享知识页。
    pub fn search_memory(&self, query: MemorySearchQuery) -> Result<MemorySearchResult> {
        let now = crate::time::now_secs();
        let db = self.database()?;
        memory::search_entries(&db, &VisibilityScope::desktop(), &query, now)
    }

    /// P14b/c：读取单篇知识页的完整详情（正文、双向关联与不可变修订历史）。
    pub fn get_memory_detail(&self, entry_id: &str) -> Result<MemoryEntryDetail> {
        let now = crate::time::now_secs();
        let db = self.database()?;
        memory::entry_detail(&db, &VisibilityScope::desktop(), entry_id, now)
    }

    /// P14b/c：新建或更新一条显式知识关联（绝不伪造项目绑定或触发 Skill 重编译）。
    pub fn save_memory_link(&self, input: MemoryLinkInput) -> Result<MemoryLink> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let link = {
            let db = self.database()?;
            memory::save_link(
                &self.paths,
                &db,
                input,
                MemoryLinkSource::User,
                None,
                &VisibilityScope::desktop(),
                now,
            )?
        };
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemoryLinkSaved,
            (link.from_kind == MemoryNodeKind::Asset)
                .then_some(link.from_id.as_str())
                .or((link.to_kind == MemoryNodeKind::Asset).then_some(link.to_id.as_str())),
            params! {
                "relation" => link.relation.as_str(),
                "from" => link.from_id.clone(),
                "to" => link.to_id.clone()
            },
            true,
        );
        let entry_id = if link.from_kind == MemoryNodeKind::Memory {
            link.from_id.as_str()
        } else if link.to_kind == MemoryNodeKind::Memory {
            link.to_id.as_str()
        } else {
            "*"
        };
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": entry_id, "revision": link.revision }),
        );
        Ok(link)
    }

    /// P14b/c：移除一条显式知识关联（只删链接本身，绝不触碰项目绑定、资源或授权）。
    pub fn delete_memory_link(&self, id: &str) -> Result<()> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let existing = {
            let db = self.database()?;
            let existing = db
                .get_memory_link(id)?
                .ok_or_else(|| AppError::ipc_with(IpcErrorId::NotFound, params! { "id" => id }))?;
            memory::delete_link(&self.paths, &db, id, &VisibilityScope::desktop(), now)?;
            existing
        };
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemoryLinkDeleted,
            (existing.from_kind == MemoryNodeKind::Asset)
                .then_some(existing.from_id.as_str())
                .or((existing.to_kind == MemoryNodeKind::Asset).then_some(existing.to_id.as_str())),
            params! {
                "relation" => existing.relation.as_str(),
                "from" => existing.from_id.clone(),
                "to" => existing.to_id.clone()
            },
            true,
        );
        let entry_id = if existing.from_kind == MemoryNodeKind::Memory {
            existing.from_id.as_str()
        } else if existing.to_kind == MemoryNodeKind::Memory {
            existing.to_id.as_str()
        } else {
            "*"
        };
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": entry_id, "revision": existing.revision + 1 }),
        );
        Ok(())
    }

    /// 新建或编辑共享记忆（写前密钥/注入检测 + 不可变修订，不触发 Skill 重编译）。
    pub fn save_memory_entry(&self, input: MemoryEntryInput) -> Result<MemoryEntry> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (entry, activity) = {
            let db = self.database()?;
            memory::save_entry_with_activity(
                &self.paths,
                &db,
                input,
                MemorySource::User,
                None,
                &VisibilityScope::desktop(),
                now,
            )?
        };
        if let Some(item) = activity {
            self.emit("activity://new", &serde_json::json!({ "item": item }));
        }
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": entry.id, "revision":entry.revision }),
        );
        Ok(entry)
    }

    /// 回退记忆到历史修订（生成新修订，保留原历史，不触发 Skill 重编译）。
    pub fn revert_memory_entry(&self, req: MemoryRevertRequest) -> Result<MemoryEntry> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let target_revision = req.target_revision;
        let entry = {
            let db = self.database()?;
            memory::revert_entry(&self.paths, &db, req, now)?
        };
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemoryReverted,
            entry.asset_id.as_deref(),
            params! {
                "title" => entry.title.clone(),
                "from" => target_revision as i64,
                "revision" => entry.revision as i64
            },
            true,
        );
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": entry.id, "revision":entry.revision }),
        );
        Ok(entry)
    }

    /// 删除共享记忆（不触发 Skill 重编译）。
    pub fn delete_memory_entry(&self, id: &str, expected_revision: Option<u64>) -> Result<()> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (title, asset_id, revision) = {
            let db = self.database()?;
            let existing = db.require_memory_entry(id)?;
            memory::delete_entry(&self.paths, &db, id, expected_revision, now)?;
            (existing.title, existing.asset_id, existing.revision + 1)
        };
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemoryDeleted,
            asset_id.as_deref(),
            params! { "title" => title },
            true,
        );
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": id, "revision":revision }),
        );
        Ok(())
    }

    /// 手动触发 L1 维护（可选标记已完成 L2 整理，重置写入计数），返回最新总览。
    pub fn run_memory_maintenance(&self, req: Option<MemoryMaintenanceRequest>) -> Result<MemoryOverview> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let mark_organized = req.and_then(|r| r.mark_organized).unwrap_or(false);
        let overview = {
            let db = self.database()?;
            let index = memory::run_l1_maintenance(&self.paths, &db, mark_organized, now)?;
            let entries = db.list_memory_entries()?;
            let migration = db.get_memory_migration()?;
            MemoryOverview {
                sync_pending: db.memory_sync_pending()?,
                entries,
                index,
                migration,
            }
        };
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemoryMaintained,
            None,
            params! {
                "entries" => overview.entries.len(),
                "organized" => if mark_organized { "yes" } else { "no" }
            },
            true,
        );
        self.emit_memory_snapshot(true);
        Ok(overview)
    }

    /// 将旧收件箱待处理笔记核对并入共享记忆（免重编译 Skill）。
    pub fn promote_legacy_note(&self, req: PromoteLegacyNoteRequest) -> Result<MemoryEntry> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let entry = {
            let db = self.database()?;
            memory::promote_legacy_note(&self.paths, &db, req, now)?
        };
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        let _ = self.activity(
            ActivityKind::Memory,
            ActivityMessageId::MemorySaved,
            entry.asset_id.as_deref(),
            params! {
                "title" => entry.title.clone(),
                "scope" => entry.scope.as_str(),
                "revision" => entry.revision as i64
            },
            true,
        );
        if let Some(asset_id) = &entry.asset_id {
            self.emit("notes://new", &serde_json::json!({ "assetId": asset_id, "count": 0 }));
        }
        self.emit(
            "memory://changed",
            &serde_json::json!({ "entryId": entry.id, "revision":entry.revision }),
        );
        Ok(entry)
    }

    /// 查询持久化任务列表（先同步后台委派状态与等待设备任务，支持按项目、资源、是否含已结束/已归档筛选）。
    pub fn list_tasks(&self, query: Option<TaskQuery>) -> Result<Vec<Task>> {
        let _ = self.sync_delegated_runs();
        let db = self.database()?;
        tasks::list_tasks(&db, &VisibilityScope::desktop(), &query.unwrap_or_default())
    }

    /// 查询任务详情（先同步后台委派状态与本机操作日志，使关联审计记录即时可见）。
    pub fn get_task_detail(&self, id: &str) -> Result<TaskDetail> {
        let _ = self.sync_delegated_runs();
        let _edit = self.edit()?;
        let _ = self.import_operations_locked();
        let db = self.database()?;
        tasks::get_task_detail(&db, &VisibilityScope::desktop(), id)
    }

    /// 创建或更新任务与交接快照（不触发 Skill 重编译）。
    pub fn save_task(&self, input: TaskInput) -> Result<Task> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (task, _, activity) = {
            let db = self.database()?;
            tasks::save_task_with_activity(&self.paths, &db, input, &VisibilityScope::desktop(), now)?
        };
        self.emit_task_save(&task, activity);
        Ok(task)
    }

    fn emit_task_save(&self, task: &Task, activity: Option<crate::model::misc::ActivityItem>) {
        if let Some(item) = activity {
            self.emit("activity://new", &serde_json::json!({ "item": item }));
        }
        self.emit(
            "tasks://changed",
            &serde_json::json!({ "taskId": task.id, "revision":task.revision }),
        );
        self.emit_memory_snapshot(false);
    }

    /// 快捷更新任务状态（核实结果、继续/切换执行者、标记完成、取消等）。
    pub fn update_task_status(&self, req: TaskStatusUpdateRequest) -> Result<Task> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (task, activity) = {
            let db = self.database()?;
            tasks::update_task_status_with_activity(&self.paths, &db, req, now)?
        };
        self.emit_task_save(&task, activity);
        Ok(task)
    }

    /// 删除任务及其交接文件。
    pub fn delete_task(&self, id: &str) -> Result<()> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (title, asset_id, revision) = {
            let db = self.database()?;
            let existing = db.require_task(id)?;
            tasks::delete_task(&self.paths, &db, id, now)?;
            (
                existing.title,
                existing.asset_ids.first().cloned(),
                existing.revision + 1,
            )
        };
        let _ = self.activity(
            ActivityKind::Task,
            ActivityMessageId::TaskDeleted,
            asset_id.as_deref(),
            params! { "title" => title },
            true,
        );
        self.emit(
            "tasks://changed",
            &serde_json::json!({ "taskId": id, "revision":revision }),
        );
        self.emit_memory_snapshot(false);
        Ok(())
    }

    /// 启动时执行幂等旧笔记迁移与 L1 维护（失败只记录日志，绝不阻塞启动）。
    pub(super) fn migrate_memory_on_startup(&self) -> Result<()> {
        let _edit = self.edit()?;
        let now = crate::time::now_secs();
        let (migrated_total, status) = {
            let db = self.database()?;
            let before = db.get_memory_migration()?;
            let status = memory::migrate_legacy_notes(&self.paths, &db, now)?;
            memory::run_l1_maintenance(&self.paths, &db, false, now)?;
            let delta = status.migrated_asset_notes.saturating_sub(before.migrated_asset_notes)
                + status.migrated_inbox_notes.saturating_sub(before.migrated_inbox_notes);
            (delta, status)
        };
        if migrated_total > 0 {
            let _ = self.activity(
                ActivityKind::Memory,
                ActivityMessageId::MemoryMigrated,
                None,
                params! {
                    "count" => migrated_total,
                    "skipped" => status.skipped_flagged_notes
                },
                true,
            );
        }
        self.emit_memory_snapshot(true);
        Ok(())
    }

    /// 持修改锁状态下顺带刷新 L1 过期标记与 14 天已结束交接归档（不阻断主操作）。
    pub(super) fn maintain_memory_locked(&self) {
        let now = crate::time::now_secs();
        let result = (|| -> Result<()> {
            let db = self.database()?;
            memory::run_l1_maintenance(&self.paths, &db, false, now)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.remote.overview_cache.clear();
                self.emit_memory_snapshot(true);
            }
            Err(err) => {
                log::warn!("CloudLink L1 memory maintenance skipped: {err}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ipc::tests::Fixture;
    use crate::model::asset::Asset;
    use crate::model::delivery::AgentBrand;
    use crate::model::guard::{InvocationProvenance, InvocationSource};
    use crate::model::memory::*;
    use crate::model::misc::IpcErrorId;
    use crate::model::notes::{AgentNote, AgentNoteStatus};
    use crate::model::task::*;
    use crate::testkit;

    #[test]
    fn memory_and_task_updates_never_recompile_skill_and_reset_cleans_memory_dir() {
        let fx = Fixture::unstarted();
        let mut hk = testkit::hk_edge();
        hk.notes = "- 2026-10-20: OpenResty config is under /opt/1panel/apps/openresty".into();
        let hk_id = hk.id.clone();
        fx.backend.database().unwrap().upsert_asset(&Asset::Vps(hk)).unwrap();
        fx.backend.start(crate::ipc::startup::Start::Inline).unwrap();
        fx.backend.set_distribute(&hk_id, "claude-code", true).unwrap();

        let before_statuses = fx.backend.get_compile_status().unwrap();
        let before_compiled_at = before_statuses[0].compiled_at.clone();

        // 1. 幂等迁移旧笔记（重复执行不产生重复条目）
        fx.backend.migrate_memory_on_startup().unwrap();
        fx.backend.migrate_memory_on_startup().unwrap();
        let overview = fx.backend.get_memory_overview().unwrap();
        assert_eq!(overview.entries.len(), 1);
        assert!(fx.paths.memory_dir().join("MEMORY.md").is_file());

        // 2. 新建、编辑、回退共享记忆均不触发 Skill 重编译
        let saved = fx
            .backend
            .save_memory_entry(MemoryEntryInput {
                idempotency_key: None,
                id: None,
                expected_revision: None,
                scope: MemoryScope::Asset,
                topic: Some("deploy".into()),
                asset_id: Some(hk_id.clone()),
                asset_ids: vec![hk_id.clone()],
                project_id: None,
                title: "Docker compose order".into(),
                content: "Always reload openresty after api container is healthy".into(),
                kind: MemoryKind::UserConvention,
                verification_evidence: Some("Manual rule".into()),
                verified: Some(true),
                task_id: None,
                operation_id: None,
                conflicts_with: None,
                resolve_conflicts: None,
                links: None,
                remove_link_ids: None,
            })
            .unwrap();
        assert_eq!(saved.revision, 1);

        let edited = fx
            .backend
            .save_memory_entry(MemoryEntryInput {
                idempotency_key: None,
                id: Some(saved.id.clone()),
                expected_revision: Some(1),
                scope: MemoryScope::Asset,
                topic: Some("deploy".into()),
                asset_id: Some(hk_id.clone()),
                asset_ids: vec![hk_id.clone()],
                project_id: None,
                title: "Docker compose order".into(),
                content: "Updated deploy order".into(),
                kind: MemoryKind::UserConvention,
                verification_evidence: None,
                verified: Some(true),
                task_id: None,
                operation_id: None,
                conflicts_with: None,
                resolve_conflicts: None,
                links: None,
                remove_link_ids: None,
            })
            .unwrap();
        assert_eq!(edited.revision, 2);

        let reverted = fx
            .backend
            .revert_memory_entry(MemoryRevertRequest {
                entry_id: saved.id.clone(),
                target_revision: 1,
                expected_revision: Some(2),
            })
            .unwrap();
        assert_eq!(reverted.revision, 3);
        assert_eq!(
            reverted.content,
            "Always reload openresty after api container is healthy"
        );
        let revs = fx.backend.list_memory_revisions(&saved.id).unwrap();
        assert_eq!(revs.len(), 3);
        assert_eq!(revs[0].reverted_from_revision, Some(1));

        // 3. 旧待处理笔记通过 promote_legacy_note 并入共享记忆
        let legacy_note = AgentNote {
            id: "note_legacy_1".into(),
            asset_id: hk_id.clone(),
            text: "Check certbot timer every month".into(),
            written_at: "2026-10-25T10:00:00Z".into(),
            status: AgentNoteStatus::Pending,
            flags: Vec::new(),
        };
        fx.backend.database().unwrap().upsert_note(&legacy_note).unwrap();
        let promoted = fx
            .backend
            .promote_legacy_note(PromoteLegacyNoteRequest {
                id: "note_legacy_1".into(),
                text: None,
            })
            .unwrap();
        assert_eq!(promoted.source, MemorySource::MigrationInbox);
        assert!(fx.backend.list_notes(None).unwrap().is_empty());

        // 4. 任务与交接生命周期
        let task = fx
            .backend
            .save_task(TaskInput {
                id: None,
                expected_revision: None,
                idempotency_key: Some("ipc-task-1".into()),
                title: "Upgrade TLS ciphers".into(),
                goal: Some("Harden TLS on hk-edge".into()),
                project_id: None,
                asset_ids: vec![hk_id.clone()],
                status: Some(TaskStatus::NeedsVerification),
                device_label: Some("本机".into()),
                env_id: None,
                verified_results: Some(vec!["nginx -t ok".into()]),
                excluded_items: None,
                decisions: None,
                changes_summary: Some(vec!["Updated ssl_ciphers".into()]),
                last_real_outcome: Some("Timed out reloading".into()),
                result_unknown: Some(true),
                open_questions: Some(vec!["Confirm live TLS 1.3 handshake".into()]),
                user_conventions: Some(vec!["Backup nginx.conf first".into()]),
                next_steps: Some(vec!["Run read-only TLS check".into()]),
                operation_ids: Vec::new(),
                delivery: None,
                run_summary: Some("Initial run".into()),
                executor: Some(InvocationSource {
                    agent: Some(AgentBrand::ClaudeCode),
                    provenance: InvocationProvenance::SelfReported,
                }),
                channel: Some(TaskChannel::Desktop),
            })
            .unwrap();
        assert!(task.result_unknown);
        let detail = fx.backend.get_task_detail(&task.id).unwrap();
        assert_eq!(detail.handoff_revisions.len(), 1);
        assert!(!detail.related_memory.is_empty());

        let verified_task = fx
            .backend
            .update_task_status(TaskStatusUpdateRequest {
                id: task.id.clone(),
                expected_revision: Some(task.revision),
                status: TaskStatus::Completed,
                result_unknown: Some(false),
                last_real_outcome: Some("Verified HTTPS 200".into()),
                run_summary: Some("User verified live endpoint".into()),
                next_steps: Some(Vec::new()),
                delivery: None,
                executor: Some(InvocationSource {
                    agent: Some(AgentBrand::Codex),
                    provenance: InvocationProvenance::SelfReported,
                }),
            })
            .unwrap();
        assert_eq!(verified_task.status, TaskStatus::Completed);
        assert!(!verified_task.result_unknown);
        assert_eq!(verified_task.runs.len(), 2);

        // 验证上述所有记忆与任务操作从未触发 Skill 重编译
        let after_statuses = fx.backend.get_compile_status().unwrap();
        assert_eq!(after_statuses[0].compiled_at, before_compiled_at);

        // 5. 写前密钥拦截
        let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
        let err = fx
            .backend
            .save_memory_entry(MemoryEntryInput {
                idempotency_key: None,
                id: None,
                expected_revision: None,
                scope: MemoryScope::Global,
                topic: None,
                asset_id: None,
                asset_ids: Vec::new(),
                project_id: None,
                title: "Bad secret".into(),
                content: format!("token={secret}"),
                kind: MemoryKind::Experience,
                verification_evidence: None,
                verified: None,
                task_id: None,
                operation_id: None,
                conflicts_with: None,
                resolve_conflicts: None,
                links: None,
                remove_link_ids: None,
            })
            .unwrap_err();
        assert!(err.is_ipc(IpcErrorId::MemoryHasSecret));

        // 6. 删除资源后 L1 维护自动将关联记忆标为 possibly-stale
        fx.backend.delete_asset(&hk_id, false).unwrap();
        let after_delete = fx.backend.get_memory_overview().unwrap();
        let stale_mem = after_delete.entries.iter().find(|e| e.id == saved.id).unwrap();
        assert_eq!(stale_mem.status, MemoryStatus::PossiblyStale);
        assert_eq!(
            stale_mem.stale_reason.as_ref().map(|r| r.id),
            Some(MemoryStaleReasonId::AssetMissing)
        );

        // 7. reset_data 彻底清理 memory 目录与表
        fx.backend.reset_data().unwrap();
        assert!(!fx.paths.memory_dir().exists());
        assert!(fx.backend.get_memory_overview().unwrap().entries.is_empty());
        assert!(
            fx.backend
                .list_tasks(Some(TaskQuery {
                    include_ended: Some(true),
                    include_archived: Some(true),
                    ..Default::default()
                }))
                .unwrap()
                .is_empty()
        );
    }
}
