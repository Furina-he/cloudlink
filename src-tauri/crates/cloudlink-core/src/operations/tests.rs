use std::fs::{self, OpenOptions};
use std::io::Write;

use super::*;
use crate::model::guard::{GuardReasonId, OperationQuery};
use crate::model::misc::ActivityQuery;

fn setup() -> (tempfile::TempDir, Paths, Db, i64) {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::isolated_in(temp.path());
    fs::create_dir_all(log_dir(&paths)).unwrap();
    fs::write(
        paths.data_dir.join(".cloudlink.json"),
        r#"{"managedBy":"cloudlink","kind":"data"}"#,
    )
    .unwrap();
    fs::write(
        log_dir(&paths).join(".cloudlink.json"),
        r#"{"managedBy":"cloudlink","kind":"operation-log"}"#,
    )
    .unwrap();
    let db = Db::open_in_memory().unwrap();
    db.upsert_asset(&Asset::Vps(crate::testkit::hk_edge())).unwrap();
    let now = time::parse_rfc3339("2026-11-04T12:00:00Z").unwrap();
    (temp, paths, db, now)
}

fn operation(id: &str, at: &str) -> Operation {
    Operation {
        id: id.into(),
        asset_id: crate::testkit::hk_edge().id,
        env_id: EnvId::windows(),
        at: at.into(),
        session_id: "session_1".into(),
        cwd: "D:/project".into(),
        command: "ssh hk-edge uptime".into(),
        decision: OperationDecision::Allowed,
        reason_id: None,
        risk_reason_id: None,
        source: None,
        caller: None,
        checked: None,
        execution_state: None,
        request_id: None,
        epoch: None,
        exit_code: None,
        duration_ms: None,
        client_id: None,
        client_name: None,
        task_id: None,
        run_id: None,
        workspace_id: None,
        diff: None,
        return_scope: None,
    }
}

fn append(paths: &Paths, op: &Operation) {
    let path = log_dir(paths).join("2026-11-04.jsonl");
    let mut file = OpenOptions::new().create(true).append(true).open(path).unwrap();
    writeln!(file, "{}", serde_json::to_string(op).unwrap()).unwrap();
}

fn all(db: &Db) -> Vec<Operation> {
    db.list_operations(&OperationQuery {
        limit: 10_000,
        ..Default::default()
    })
    .unwrap()
}

fn activity(db: &Db) -> Vec<ActivityItem> {
    db.list_activity(&ActivityQuery {
        asset_id: None,
        before: None,
        limit: 10_000,
        kinds: None,
    })
    .unwrap()
}

#[test]
fn operation_and_activity_are_imported_once_and_both_are_fully_redacted() {
    let (_temp, paths, db, now) = setup();
    let mut op = operation("op_redacted", &time::format_rfc3339(now));
    op.command = "ssh hk-edge 'echo password=do-not-persist token=also-secret'".into();
    op.cwd = "D:/project/password=badpath".into();
    op.session_id = "token=bad-session".into();
    op.decision = OperationDecision::Denied;
    op.reason_id = Some(GuardReasonId::CredentialRead);
    append(&paths, &op);
    append(&paths, &op);
    let result = ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    assert_eq!(result[0].count, 1);
    assert_eq!(result[0].denied, 1);
    assert_eq!(result[0].activity.len(), 1);
    assert_eq!(all(&db).len(), 1);
    assert_eq!(activity(&db).len(), 1);
    let encoded = serde_json::to_string(&(all(&db), activity(&db))).unwrap();
    for secret in ["do-not-persist", "also-secret", "badpath", "bad-session"] {
        assert!(!encoded.contains(secret), "{secret} must not persist");
    }
    assert!(encoded.contains("[已隐藏]"));
    assert_eq!(denied_today(&db, &EnvId::windows(), now).unwrap(), 1);
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap().is_empty());
    assert!(db.ingest_claims("operation").unwrap().is_empty());
}

#[test]
fn imported_callers_are_preserved_but_historical_hook_records_stay_unknown() {
    use crate::model::delivery::AgentBrand;
    use crate::model::guard::{InvocationProvenance, InvocationSource, OperationSource};

    let (_temp, paths, db, now) = setup();
    let mut historical = operation("op_old_hook", &time::format_rfc3339(now));
    historical.source = Some(OperationSource::Hook);
    append(&paths, &historical);
    let mut hook = operation("op_known_hook", &time::format_rfc3339(now));
    hook.source = Some(OperationSource::Hook);
    hook.caller = Some(InvocationSource {
        agent: Some(AgentBrand::ClaudeCode),
        provenance: InvocationProvenance::Hook,
    });
    append(&paths, &hook);
    let mut runner = operation("exec_req_source", &time::format_rfc3339(now));
    runner.source = Some(OperationSource::Runner);
    runner.caller = Some(InvocationSource {
        agent: Some(AgentBrand::Codex),
        provenance: InvocationProvenance::SelfReported,
    });
    runner.checked = Some(true);
    runner.request_id = Some("req_source".into());
    runner.epoch = Some("fixture-epoch".into());
    runner.execution_state = Some(crate::model::execution::ExecutionState::Succeeded);
    runner.exit_code = Some(0);
    runner.duration_ms = Some(42);
    append(&paths, &runner);
    ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    let records = all(&db);
    assert_eq!(records.len(), 3);
    assert!(
        records
            .iter()
            .find(|op| op.id == historical.id)
            .unwrap()
            .caller
            .is_none()
    );
    assert_eq!(records.iter().find(|op| op.id == hook.id).unwrap().caller, hook.caller);
    assert_eq!(
        records.iter().find(|op| op.id == runner.id).unwrap().caller,
        runner.caller
    );
    assert_eq!(
        records.iter().find(|op| op.id == runner.id).unwrap().session_id,
        runner.session_id
    );
}

#[test]
fn runner_start_and_completion_are_one_audit_and_paused_requests_stay_unstarted() {
    use crate::model::execution::ExecutionState;
    use crate::model::guard::OperationSource;
    let (_temp, paths, db, now) = setup();
    let mut runner = operation("exec_first", &time::format_rfc3339(now));
    runner.source = Some(OperationSource::Runner);
    runner.epoch = Some("fixture".into());
    runner.checked = Some(true);
    runner.request_id = Some("first".into());
    runner.execution_state = Some(ExecutionState::Unknown);
    append(&paths, &runner);
    runner.execution_state = Some(ExecutionState::Succeeded);
    runner.session_id = "later-session".into();
    runner.exit_code = Some(0);
    append(&paths, &runner);
    append(&paths, &runner);
    runner.id = "exec_second".into();
    runner.request_id = Some("second".into());
    runner.execution_state = Some(ExecutionState::Paused);
    runner.decision = OperationDecision::Denied;
    runner.reason_id = Some(GuardReasonId::ExecutionConsentUnverified);
    runner.exit_code = None;
    append(&paths, &runner);
    runner.execution_state = Some(ExecutionState::Succeeded);
    runner.decision = OperationDecision::Allowed;
    runner.exit_code = Some(0);
    append(&paths, &runner);
    let imported = ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    assert_eq!(imported[0].count, 2);
    assert_eq!(imported[0].denied, 1);
    assert_eq!(imported[0].activity.len(), 2);
    let rows = all(&db);
    assert_eq!(rows.len(), 2);
    assert_eq!(activity(&db).len(), 2);
    let first = rows.iter().find(|row| row.id == "exec_first").unwrap();
    assert_eq!(first.execution_state, Some(ExecutionState::Succeeded));
    assert_eq!(first.session_id, "session_1");
    let second = rows.iter().find(|row| row.id == "exec_second").unwrap();
    assert_eq!(second.execution_state, Some(ExecutionState::Paused));
    assert_eq!(second.exit_code, None);
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap().is_empty());
}

#[test]
fn p8_sidecar_reason_ids_are_imported_without_dropping_records() {
    let (_temp, paths, db, now) = setup();
    let assets = [Asset::Vps(crate::testkit::hk_edge())];
    for reason in ["runtime-protected", "github-default-force", "github-dangerous"] {
        let mut value = serde_json::to_value(operation("op_p8_reason", &time::format_rfc3339(now))).unwrap();
        value["decision"] = serde_json::json!("denied");
        value["reasonId"] = serde_json::json!(reason);
        let bytes = serde_json::to_vec(&value).unwrap();
        let (parsed, _) = parse_operation(&bytes, &assets, &[EnvId::windows()], now)
            .unwrap_or_else(|| panic!("sidecar reason {reason} must not discard the operation"));
        assert_eq!(serde_json::to_value(parsed).unwrap()["reasonId"], reason);
    }
    for (legacy, current) in [
        ("runtime-protection", "runtime-protected"),
        ("github-default-branch", "github-default-force"),
    ] {
        let reason: GuardReasonId = serde_json::from_value(serde_json::json!(legacy)).unwrap();
        assert_eq!(serde_json::to_value(reason).unwrap(), current);
    }
    assert!(all(&db).is_empty());
    assert!(source_names(&paths).unwrap().is_empty());
}

#[test]
fn full_redaction_cleans_more_than_eight_secrets_and_whole_private_key() {
    let input = (0..20).map(|i| format!("password=credential{i} ")).collect::<String>();
    let cleaned = redact_text(&input);
    assert!(!cleaned.contains("credential"));
    assert_eq!(cleaned.matches("[已隐藏]").count(), 20);
    assert_eq!(
        redact_text("before -----BEGIN PRIVATE KEY-----\nBASE64SECRET\n-----END PRIVATE KEY----- after"),
        "before [已隐藏] after"
    );
    assert_eq!(
        redact_text("-----BEGIN OPENSSH PRIVATE KEY-----\\nBASE64SECRET"),
        "[已隐藏]"
    );
    assert_eq!(redact_text("password=[REDACTED]"), "password=[已隐藏]");
}

#[test]
fn rejects_unknown_resource_environment_dates_and_oversized_metadata() {
    let (_temp, paths, db, now) = setup();
    for (index, key, value) in [
        (0, "assetId", serde_json::json!("unmanaged")),
        (1, "envId", serde_json::json!("wsl:Unknown")),
        (2, "at", serde_json::json!("2026-11-04T29:10:00Z")),
        (3, "at", serde_json::json!("2026-02-30T12:00:00Z")),
        (4, "at", serde_json::json!("2026-11-05T12:00:00Z")),
        (5, "cwd", serde_json::json!("x".repeat(5000))),
        (6, "id", serde_json::json!("op_../../escape")),
    ] {
        let mut op =
            serde_json::to_value(operation(&format!("op_invalid{index}"), &time::format_rfc3339(now))).unwrap();
        op[key] = value;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir(&paths).join("2026-11-04.jsonl"))
            .unwrap();
        writeln!(file, "{op}").unwrap();
    }
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap().is_empty());
    assert!(all(&db).is_empty());
    assert!(activity(&db).is_empty());
}

#[test]
fn thirty_day_retention_prunes_both_existing_tables_and_old_incoming_rows() {
    let (_temp, paths, db, now) = setup();
    let old = operation("op_old", &time::format_rfc3339(now - RETENTION_SECS - 1));
    db.add_operation(&old).unwrap();
    db.add_activity(&ActivityItem {
        id: "act_old".into(),
        kind: ActivityKind::AgentOp,
        at: old.at.clone(),
        asset_id: Some(old.asset_id.clone()),
        message_id: ActivityMessageId::AgentOpAllowed,
        params: None,
        duration_ms: None,
        detail: None,
        ok: true,
    })
    .unwrap();
    append(&paths, &old);
    let mut kept = operation("op_boundary", &time::format_rfc3339(now - RETENTION_SECS));
    append(&paths, &kept); // Legacy bytes have no execution fields.
    ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    kept.source = Some(crate::model::guard::OperationSource::Hook);
    kept.checked = Some(true);
    assert_eq!(all(&db), [kept]);
    assert_eq!(activity(&db).len(), 1);
    assert_eq!(activity(&db)[0].id, "act_op_boundary");
}

#[test]
fn partial_final_record_is_preserved_and_old_open_writer_can_finish_it() {
    let (_temp, paths, db, now) = setup();
    let op = operation("op_partial", &time::format_rfc3339(now));
    let encoded = serde_json::to_string(&op).unwrap();
    let half = encoded.len() / 2;
    fs::write(log_dir(&paths).join("2026-11-04.jsonl"), &encoded[..half]).unwrap();
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap().is_empty());
    let claims = db.ingest_claims("operation").unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].byte_offset, 0);
    let path = io::claim_path(&log_dir(&paths), &claims[0]).unwrap();
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", &encoded[half..]).unwrap();
    drop(file);
    append(&paths, &operation("op_new_file", &time::format_rfc3339(now)));
    assert_eq!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap()[0].count, 2);
    assert_eq!(all(&db).len(), 2);
}

#[test]
fn large_logs_are_streamed_past_eight_mebibytes_without_allocating_the_line() {
    let (_temp, paths, db, now) = setup();
    let path = log_dir(&paths).join("2026-11-04.jsonl");
    let mut file = fs::File::create(path).unwrap();
    let chunk = [b'x'; 4096];
    for _ in 0..2304 {
        file.write_all(&chunk).unwrap();
    }
    file.write_all(b"\n").unwrap();
    drop(file);
    append(&paths, &operation("op_after_large_line", &time::format_rfc3339(now)));
    assert_eq!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap()[0].count, 1);
    assert_eq!(all(&db)[0].id, "op_after_large_line");
}

#[test]
fn recent_queries_return_fifty_and_complete_activity_can_filter_resources() {
    let (_temp, paths, db, now) = setup();
    for i in 0..60 {
        append(
            &paths,
            &operation(&format!("op_{i:03}"), &time::format_rfc3339(now - i)),
        );
    }
    ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    let query = OperationQuery {
        asset_id: Some(crate::testkit::hk_edge().id),
        limit: 50,
        ..Default::default()
    };
    let recent = db.list_operations(&query).unwrap();
    assert_eq!(recent.len(), 50);
    assert_eq!(recent[0].id, "op_000");
    assert_eq!(recent[49].id, "op_049");
    assert_eq!(activity(&db).len(), 60);
}

#[test]
fn cleanup_only_removes_dated_logs_and_recorded_claims_without_parent_marker() {
    let (_temp, paths, db, now) = setup();
    append(&paths, &operation("op_cleanup", &time::format_rfc3339(now)));
    fs::write(log_dir(&paths).join("personal.txt"), "user content").unwrap();
    let fake = log_dir(&paths).join(".cloudlink-log-00000000000000000000000000.jsonl");
    fs::write(&fake, "foreign claim").unwrap();
    let invalid_date = log_dir(&paths).join("2026-02-30.jsonl");
    fs::write(&invalid_date, "foreign dated file").unwrap();
    preflight_cleanup(&paths, &db).unwrap();
    cleanup(&paths, &db).unwrap();
    assert_eq!(
        fs::read_to_string(log_dir(&paths).join("personal.txt")).unwrap(),
        "user content"
    );
    assert_eq!(fs::read_to_string(fake).unwrap(), "foreign claim");
    assert_eq!(fs::read_to_string(invalid_date).unwrap(), "foreign dated file");
    assert!(!log_dir(&paths).join("2026-11-04.jsonl").exists());
}

#[test]
fn missing_or_foreign_ownership_never_claims_a_log() {
    let (_temp, paths, db, now) = setup();
    append(&paths, &operation("op_untouched", &time::format_rfc3339(now)));
    fs::write(
        log_dir(&paths).join(".cloudlink.json"),
        r#"{"managedBy":"other","kind":"operation-log"}"#,
    )
    .unwrap();
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).is_err());
    assert!(cleanup(&paths, &db).is_err());
    assert!(log_dir(&paths).join("2026-11-04.jsonl").exists());
}

#[cfg(windows)]
#[test]
fn an_open_sidecar_writer_prevents_early_import_and_deletion_after_rename() {
    let (_temp, paths, db, now) = setup();
    let encoded = serde_json::to_string(&operation("op_open_writer", &time::format_rfc3339(now))).unwrap();
    let half = encoded.len() / 2;
    let mut writer = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir(&paths).join("2026-11-04.jsonl"))
        .unwrap();
    writer.write_all(&encoded.as_bytes()[..half]).unwrap();
    assert!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap().is_empty());
    writer.write_all(&encoded.as_bytes()[half..]).unwrap();
    writer.write_all(b"\n").unwrap();
    drop(writer);
    assert_eq!(ingest(&paths, &db, &[EnvId::windows()], now).unwrap()[0].count, 1);
    assert_eq!(all(&db)[0].id, "op_open_writer");
}

#[test]
fn p16f_hook_asked_decision_and_runner_risk_reason_preservation() {
    use crate::model::execution::ExecutionState;
    use crate::model::guard::OperationSource;

    let (_temp, paths, db, now) = setup();

    // 1. Hook PreToolUse "ask" is stored as Asked + AgentOpAsked (ok=true, not counted as denied)
    let mut hook_ask = operation("op_hook_ask", &time::format_rfc3339(now));
    hook_ask.source = Some(OperationSource::Hook);
    hook_ask.decision = OperationDecision::Asked;
    hook_ask.reason_id = Some(GuardReasonId::CredentialRead);
    hook_ask.risk_reason_id = Some(GuardReasonId::CredentialRead);
    append(&paths, &hook_ask);

    // 2. Runner is NOT allowed to emit decision="asked" (rejected by parse_operation)
    let mut bad_runner = operation("exec_bad_ask", &time::format_rfc3339(now));
    bad_runner.source = Some(OperationSource::Runner);
    bad_runner.checked = Some(true);
    bad_runner.request_id = Some("bad_ask".into());
    bad_runner.epoch = Some("ep1".into());
    bad_runner.decision = OperationDecision::Asked;
    bad_runner.execution_state = Some(ExecutionState::Succeeded);
    bad_runner.exit_code = Some(0);
    append(&paths, &bad_runner);

    // 3. Runner start with risk_reason_id + later failed update with execution-unavailable preserves risk_reason_id
    let mut runner_start = operation("exec_risk_fail", &time::format_rfc3339(now));
    runner_start.source = Some(OperationSource::Runner);
    runner_start.checked = Some(true);
    runner_start.request_id = Some("risk_fail".into());
    runner_start.epoch = Some("ep1".into());
    runner_start.decision = OperationDecision::Allowed;
    runner_start.execution_state = Some(ExecutionState::Unknown);
    runner_start.reason_id = Some(GuardReasonId::Firewall);
    runner_start.risk_reason_id = Some(GuardReasonId::Firewall);
    append(&paths, &runner_start);

    let mut runner_end = runner_start.clone();
    runner_end.execution_state = Some(ExecutionState::Failed);
    runner_end.reason_id = Some(GuardReasonId::ExecutionUnavailable);
    runner_end.risk_reason_id = None;
    append(&paths, &runner_end);

    let imported = ingest(&paths, &db, &[EnvId::windows()], now).unwrap();
    assert_eq!(imported[0].count, 2);
    assert_eq!(imported[0].denied, 0);
    assert_eq!(denied_today(&db, &EnvId::windows(), now).unwrap(), 0);

    let rows = all(&db);
    assert_eq!(rows.len(), 2);
    let asked = rows.iter().find(|r| r.id == "op_hook_ask").unwrap();
    assert_eq!(asked.decision, OperationDecision::Asked);
    assert_eq!(asked.risk_reason_id, Some(GuardReasonId::CredentialRead));

    let failed = rows.iter().find(|r| r.id == "exec_risk_fail").unwrap();
    assert_eq!(failed.execution_state, Some(ExecutionState::Failed));
    assert_eq!(failed.reason_id, Some(GuardReasonId::ExecutionUnavailable));
    assert_eq!(failed.risk_reason_id, Some(GuardReasonId::Firewall));

    let acts = activity(&db);
    let asked_act = acts.iter().find(|a| a.id == "act_op_hook_ask").unwrap();
    assert_eq!(asked_act.message_id, ActivityMessageId::AgentOpAsked);
    assert!(asked_act.ok);
}
