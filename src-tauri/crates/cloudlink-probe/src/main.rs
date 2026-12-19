//! CloudLink low-privilege Linux telemetry probe (P15a / P15b).
//! Strictly scoped to local collection, SQLite WAL v2 tiered storage, and restricted read-only SSH sync.
//! No web UI, no public listener, no generic remote execution.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cloudlink_core::monitor_contract::{
    PROBE_DEFAULT_BUDGET_MIB, PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS, PROBE_DEFAULT_RETENTION_DAYS,
    PROBE_PROTOCOL_VERSION, ProbeHealthReport, ProbeVersionInfo, SyncRequest, clamp_budget_mib, clamp_retention_days,
};
use cloudlink_probe::anomaly::HostAnomalyTracker;
use cloudlink_probe::cgroup::{CgroupTracker, scan_cgroup_v2_containers};
use cloudlink_probe::collector::{
    CollectorState, collect_capabilities, collect_host_sample, current_arch, read_host_oom_kills,
};
use cloudlink_probe::storage::{PROBE_DB_SCHEMA_VERSION, ProbeStorage, disk_usage_bytes};
use cloudlink_probe::systemd::{SystemdWatchBatch, start_systemd_watchers};
use tokio::sync::mpsc;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version {
        json: bool,
    },
    CollectOnce {
        db: PathBuf,
        json: bool,
    },
    Run {
        db: PathBuf,
        interval_secs: u64,
        flush_secs: u64,
        retention_days: u32,
        budget_mib: u32,
    },
    Health {
        db: PathBuf,
        max_age_secs: u64,
        json: bool,
    },
    Snapshot {
        db: PathBuf,
        json: bool,
    },
    Query {
        db: PathBuf,
        since_ms: Option<i64>,
        limit: usize,
        stream: bool,
    },
    Sync {
        db: PathBuf,
        request_stdin: bool,
        request_json: Option<String>,
    },
    DockerEvents {
        db: PathBuf,
        enabled: bool,
    },
    SetPolicy {
        db: PathBuf,
        retention_days: u32,
        budget_mib: Option<u32>,
        json: bool,
    },
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let sub = args.first().map(String::as_str).unwrap_or("version");
    match sub {
        "--version" | "-V" | "version" => {
            let json = args.iter().skip(1).any(|a| a == "--json");
            Ok(Command::Version { json })
        }
        "docker-events" if args.len() == 4 && args[1] == "--db" => {
            let enabled = match args[3].as_str() {
                "--enable" => true,
                "--disable" => false,
                _ => return Err("invalid docker-events action".into()),
            };
            Ok(Command::DockerEvents {
                db: PathBuf::from(&args[2]),
                enabled,
            })
        }
        "collect-once" => {
            let mut db = None;
            let mut json = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for collect-once: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "collect-once requires --db <path>".to_string())?;
            Ok(Command::CollectOnce { db, json })
        }
        "run" => {
            let mut db = None;
            let mut interval_secs = PROBE_DEFAULT_INTERVAL_SECS;
            let mut flush_secs = PROBE_DEFAULT_FLUSH_SECS;
            let mut retention_days = PROBE_DEFAULT_RETENTION_DAYS;
            let mut budget_mib = PROBE_DEFAULT_BUDGET_MIB;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--interval-secs" => {
                        i += 1;
                        interval_secs = args
                            .get(i)
                            .and_then(|v| v.parse::<u64>().ok())
                            .ok_or_else(|| "invalid --interval-secs".to_string())?
                            .clamp(1, 3600);
                    }
                    "--flush-secs" => {
                        i += 1;
                        flush_secs = args
                            .get(i)
                            .and_then(|v| v.parse::<u64>().ok())
                            .ok_or_else(|| "invalid --flush-secs".to_string())?
                            .clamp(1, 3600);
                    }
                    "--retention-days" => {
                        i += 1;
                        retention_days = clamp_retention_days(
                            args.get(i)
                                .and_then(|v| v.parse::<u32>().ok())
                                .ok_or_else(|| "invalid --retention-days".to_string())?,
                        );
                    }
                    "--budget-mib" => {
                        i += 1;
                        budget_mib = clamp_budget_mib(
                            args.get(i)
                                .and_then(|v| v.parse::<u32>().ok())
                                .ok_or_else(|| "invalid --budget-mib".to_string())?,
                        );
                    }
                    other => return Err(format!("unknown flag for run: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "run requires --db <path>".to_string())?;
            Ok(Command::Run {
                db,
                interval_secs,
                flush_secs,
                retention_days,
                budget_mib,
            })
        }
        "health" => {
            let mut db = None;
            let mut max_age_secs = 120u64;
            let mut json = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--max-age-secs" => {
                        i += 1;
                        max_age_secs = args
                            .get(i)
                            .and_then(|v| v.parse::<u64>().ok())
                            .ok_or_else(|| "invalid --max-age-secs".to_string())?;
                    }
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for health: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "health requires --db <path>".to_string())?;
            Ok(Command::Health { db, max_age_secs, json })
        }
        "snapshot" => {
            let mut db = None;
            let mut json = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for snapshot: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "snapshot requires --db <path>".to_string())?;
            Ok(Command::Snapshot { db, json })
        }
        "query" => {
            let mut db = None;
            let mut since_ms = None;
            let mut limit = 500usize;
            let mut stream = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--since-ms" => {
                        i += 1;
                        since_ms = Some(
                            args.get(i)
                                .and_then(|v| v.parse::<i64>().ok())
                                .ok_or_else(|| "invalid --since-ms".to_string())?,
                        );
                    }
                    "--limit" => {
                        i += 1;
                        limit = args
                            .get(i)
                            .and_then(|v| v.parse::<usize>().ok())
                            .ok_or_else(|| "invalid --limit".to_string())?;
                    }
                    "--stream" => stream = true,
                    other => return Err(format!("unknown flag for query: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "query requires --db <path>".to_string())?;
            Ok(Command::Query {
                db,
                since_ms,
                limit,
                stream,
            })
        }
        "sync" => {
            let mut db = None;
            let mut request_stdin = false;
            let mut request_json = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--request-stdin" => request_stdin = true,
                    "--request-json" => {
                        i += 1;
                        request_json = args.get(i).cloned();
                    }
                    other => return Err(format!("unknown flag for sync: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "sync requires --db <path>".to_string())?;
            Ok(Command::Sync {
                db,
                request_stdin,
                request_json,
            })
        }
        "set-policy" => {
            let mut db = None;
            let mut retention_days = None;
            let mut budget_mib = None;
            let mut json = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--db" => {
                        i += 1;
                        db = args.get(i).map(PathBuf::from);
                    }
                    "--retention-days" => {
                        i += 1;
                        retention_days = Some(clamp_retention_days(
                            args.get(i)
                                .and_then(|v| v.parse::<u32>().ok())
                                .ok_or_else(|| "invalid --retention-days".to_string())?,
                        ));
                    }
                    "--budget-mib" => {
                        i += 1;
                        budget_mib = Some(clamp_budget_mib(
                            args.get(i)
                                .and_then(|v| v.parse::<u32>().ok())
                                .ok_or_else(|| "invalid --budget-mib".to_string())?,
                        ));
                    }
                    "--json" => json = true,
                    other => return Err(format!("unknown flag for set-policy: {other}")),
                }
                i += 1;
            }
            let db = db.ok_or_else(|| "set-policy requires --db <path>".to_string())?;
            let retention_days =
                retention_days.ok_or_else(|| "set-policy requires --retention-days <7..90>".to_string())?;
            Ok(Command::SetPolicy {
                db,
                retention_days,
                budget_mib,
                json,
            })
        }
        other => Err(format!("unsupported command: {other}")),
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn version_info() -> ProbeVersionInfo {
    ProbeVersionInfo {
        name: "cloudlink-probe".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROBE_PROTOCOL_VERSION,
        platform: std::env::consts::OS.to_string(),
        arch: current_arch(),
    }
}

async fn build_health_report(db: &Path, max_age_secs: Option<u64>) -> Result<ProbeHealthReport, String> {
    let storage = ProbeStorage::open_ro(db)?;
    let db_schema_version = storage.schema_version()?;
    let sample_count = storage.sample_count()?;
    let latest_sample = storage.latest_sample()?;
    let db_bytes = storage.db_bytes();
    let coverage = storage.coverage_info().ok();
    let source_db_id = storage.db_id().ok();
    let host_identity = storage.host_identity().ok();
    let rollup_revision = storage.rollup_revision().ok();
    let mut capabilities = collect_capabilities().await;
    if cloudlink_probe::docker_events::source_available(&storage) {
        capabilities.docker_events = cloudlink_core::monitor_contract::ProbeCapabilityAvailability::Available;
    }
    let now_secs = cloudlink_core::time::now_secs();
    let fresh = match (&latest_sample, max_age_secs) {
        (Some(sample), Some(limit)) => {
            let age = now_secs.saturating_sub(sample.collected_at_ms / 1000);
            (0..=limit as i64).contains(&age)
        }
        (Some(_), None) => true,
        (None, _) => false,
    };
    let invocation_matches = match std::env::var("CLOUDLINK_EXPECT_INVOCATION") {
        Ok(expected) => storage.get_meta("startup_invocation")?.as_deref() == Some(expected.as_str()),
        Err(_) => true,
    };
    let ok = invocation_matches
        && (1..=PROBE_DB_SCHEMA_VERSION).contains(&db_schema_version)
        && sample_count > 0
        && fresh
        && capabilities.listening_sockets == 0;
    Ok(ProbeHealthReport {
        ok,
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROBE_PROTOCOL_VERSION,
        platform: std::env::consts::OS.to_string(),
        arch: current_arch(),
        db_schema_version,
        db_bytes,
        sample_count,
        latest_sample,
        capabilities,
        checked_at: cloudlink_core::time::now_rfc3339(),
        source_db_id,
        host_identity,
        rollup_revision,
        coverage,
    })
}

async fn wait_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[derive(Default)]
struct PendingBuffers {
    host: Vec<cloudlink_core::monitor_contract::HostSample>,
    containers: Vec<cloudlink_core::monitor_contract::ContainerSample>,
    services: Vec<cloudlink_core::monitor_contract::ServiceStateRecord>,
    events: Vec<cloudlink_core::monitor_contract::MonitorEvent>,
    gaps: Vec<cloudlink_core::monitor_contract::CollectionGap>,
}

impl PendingBuffers {
    fn is_empty(&self) -> bool {
        self.host.is_empty()
            && self.containers.is_empty()
            && self.services.is_empty()
            && self.events.is_empty()
            && self.gaps.is_empty()
    }

    fn flush(&mut self, storage: &mut ProbeStorage) -> Result<usize, String> {
        if self.is_empty() {
            return Ok(0);
        }
        let n = storage.commit_telemetry(&self.host, &self.containers, &self.services, &self.events, &self.gaps)?;
        self.host.clear();
        self.containers.clear();
        self.services.clear();
        self.events.clear();
        self.gaps.clear();
        Ok(n)
    }
}

async fn run_command(cmd: Command) -> Result<bool, String> {
    match cmd {
        Command::Version { json } => {
            let info = version_info();
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&info).map_err(|e| format!("serialize version failed: {e}"))?
                );
            } else {
                println!(
                    "{} {} ({}/{})",
                    info.name,
                    info.version,
                    info.platform,
                    info.arch.as_str()
                );
            }
            Ok(true)
        }
        Command::DockerEvents { db, enabled } => {
            let storage = ProbeStorage::open_rw(&db)?;
            if enabled && !cloudlink_probe::docker_events::source_available(&storage) {
                let cursor = cloudlink_probe::docker_events::verify_journal().await?;
                storage.set_meta("docker_cursor", &cursor)?;
                storage.set_meta("docker_events", "journald")?;
                for _ in 0..30 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if cloudlink_probe::docker_events::source_available(&storage) {
                        break;
                    }
                }
                if !cloudlink_probe::docker_events::source_available(&storage) {
                    storage.set_meta("docker_events", "off")?;
                    return Err("docker-source-unavailable".into());
                }
            } else if !enabled {
                storage.set_meta("docker_events", "off")?;
                storage.set_meta("docker_connected", "0")?;
            }
            println!("CLOUDLINK_DOCKER_EVENTS={}", u8::from(enabled));
            Ok(true)
        }
        Command::CollectOnce { db, json } => {
            let mut storage = ProbeStorage::open_rw(&db)?;
            let (last_ms, last_boot) = storage.last_collected_state()?;
            let mut state = CollectorState::default();
            let mut anomaly = HostAnomalyTracker::new(PROBE_DEFAULT_INTERVAL_SECS, last_ms, last_boot);
            let mut cgroups = CgroupTracker::default();

            // First tick establishes CPU/I/O baseline; brief 200ms pause yields a real CPU percentage.
            let _ = collect_host_sample(&mut state, storage.db_bytes())?;
            let _ = cgroups.observe(&scan_cgroup_v2_containers(), now_epoch_ms());
            tokio::time::sleep(Duration::from_millis(200)).await;

            let sample = collect_host_sample(&mut state, storage.db_bytes())?;
            let anom = anomaly.observe(&sample, read_host_oom_kills());
            let (ctr_samples, mut ctr_events) = cgroups.observe(&scan_cgroup_v2_containers(), sample.collected_at_ms);
            let mut all_events = anom.events;
            all_events.append(&mut ctr_events);
            storage.commit_telemetry(
                std::slice::from_ref(&sample),
                &ctr_samples,
                &[],
                &all_events,
                &anom.gaps,
            )?;
            let _ = storage.run_maintenance(sample.collected_at_ms, PROBE_DEFAULT_INTERVAL_SECS);
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&sample).map_err(|e| format!("serialize sample failed: {e}"))?
                );
            }
            Ok(true)
        }
        Command::Run {
            db,
            interval_secs,
            flush_secs,
            retention_days,
            budget_mib,
        } => {
            let mut storage = ProbeStorage::open_rw(&db)?;
            storage.apply_cli_policy_defaults(retention_days, budget_mib)?;
            let (last_ms, last_boot) = storage.last_collected_state()?;

            let mut state = CollectorState::default();
            let mut anomaly = HostAnomalyTracker::new(interval_secs, last_ms, last_boot);
            let mut cgroups = CgroupTracker::default();

            let (sd_tx, mut sd_rx) = mpsc::channel::<SystemdWatchBatch>(128);
            let watcher_handles = start_systemd_watchers(sd_tx, 60);
            let docker_watcher = tokio::spawn(cloudlink_probe::docker_events::watch_journal(db.clone()));

            // Establish baseline and persist one verified initial sample immediately on startup.
            let _ = collect_host_sample(&mut state, storage.db_bytes())?;
            let _ = cgroups.observe(&scan_cgroup_v2_containers(), now_epoch_ms());
            tokio::time::sleep(Duration::from_millis(250)).await;
            let initial = collect_host_sample(&mut state, disk_usage_bytes(&db))?;
            let init_anom = anomaly.observe(&initial, read_host_oom_kills());
            let (init_ctrs, mut init_ctr_ev) = cgroups.observe(&scan_cgroup_v2_containers(), initial.collected_at_ms);
            let mut init_events = init_anom.events;
            init_events.append(&mut init_ctr_ev);
            storage.commit_telemetry(
                std::slice::from_ref(&initial),
                &init_ctrs,
                &[],
                &init_events,
                &init_anom.gaps,
            )?;
            storage.set_meta(
                "startup_invocation",
                &std::env::var("INVOCATION_ID").unwrap_or_default(),
            )?;
            let _ = storage.run_maintenance(initial.collected_at_ms, interval_secs);

            let flush_batch = (flush_secs / interval_secs).max(1) as usize;
            let flush_window = Duration::from_secs(flush_secs.max(1));
            let maint_window = Duration::from_secs(60);
            let mut pending = PendingBuffers::default();
            let mut last_flush = Instant::now();
            let mut last_maint = Instant::now();

            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.tick().await; // consume immediate tick

            let shutdown = wait_shutdown_signal();
            tokio::pin!(shutdown);

            loop {
                tokio::select! {
                    _ = &mut shutdown => {
                        docker_watcher.abort();
                        let _ = storage.set_meta("docker_connected", "0");
                        for handle in &watcher_handles {
                            handle.abort();
                        }
                        while let Ok(batch) = sd_rx.try_recv() {
                            pending.services.extend(batch.states);
                            pending.events.extend(batch.events);
                            pending.gaps.extend(batch.gaps);
                        }
                        let _ = pending.flush(&mut storage);
                        break;
                    }
                    maybe_sd = sd_rx.recv() => {
                        if let Some(batch) = maybe_sd {
                            let urgent = batch.immediate_flush;
                            pending.services.extend(batch.states);
                            pending.events.extend(batch.events);
                            pending.gaps.extend(batch.gaps);
                            if urgent || last_flush.elapsed() >= flush_window {
                                if let Err(err) = pending.flush(&mut storage) {
                                    eprintln!("flush systemd telemetry failed: {err}");
                                } else {
                                    last_flush = Instant::now();
                                }
                            }
                        }
                    }
                    _ = ticker.tick() => {
                        match collect_host_sample(&mut state, disk_usage_bytes(&db)) {
                            Ok(sample) => {
                                let ts_ms = sample.collected_at_ms;
                                let anom = anomaly.observe(&sample, read_host_oom_kills());
                                let (ctr_samples, ctr_events) =
                                    cgroups.observe(&scan_cgroup_v2_containers(), ts_ms);
                                let urgent = anom.immediate_flush || !ctr_events.is_empty();

                                pending.host.push(sample);
                                pending.containers.extend(ctr_samples);
                                pending.events.extend(anom.events);
                                pending.events.extend(ctr_events);
                                pending.gaps.extend(anom.gaps);

                                let should_flush = urgent
                                    || pending.host.len() >= flush_batch
                                    || last_flush.elapsed() >= flush_window;
                                if should_flush {
                                    if let Err(err) = pending.flush(&mut storage) {
                                        eprintln!("flush telemetry failed: {err}");
                                    } else {
                                        last_flush = Instant::now();
                                        if last_maint.elapsed() >= maint_window {
                                            if let Err(err) = storage.run_maintenance(ts_ms, interval_secs) {
                                                eprintln!("maintenance failed: {err}");
                                            }
                                            last_maint = Instant::now();
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                eprintln!("collect sample failed: {err}");
                            }
                        }
                    }
                }
            }
            Ok(true)
        }
        Command::Health { db, max_age_secs, json } => {
            let report = build_health_report(&db, Some(max_age_secs)).await?;
            let ok = report.ok;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&report).map_err(|e| format!("serialize health failed: {e}"))?
                );
            }
            Ok(ok)
        }
        Command::Snapshot { db, json } => {
            let report = build_health_report(&db, None).await?;
            let ok = report.latest_sample.is_some();
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&report).map_err(|e| format!("serialize snapshot failed: {e}"))?
                );
            }
            Ok(ok)
        }
        Command::Query {
            db,
            since_ms,
            limit,
            stream,
        } => {
            let storage = ProbeStorage::open_ro(&db)?;
            let samples = storage.query_samples(since_ms, limit)?;
            if stream {
                for sample in samples {
                    println!(
                        "{}",
                        serde_json::to_string(&sample).map_err(|e| format!("serialize sample failed: {e}"))?
                    );
                }
            } else {
                println!(
                    "{}",
                    serde_json::to_string(&samples).map_err(|e| format!("serialize samples failed: {e}"))?
                );
            }
            Ok(true)
        }
        Command::Sync {
            db,
            request_stdin,
            request_json,
        } => {
            let raw_req = if request_stdin {
                let mut buf = String::new();
                io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("read sync request from stdin failed: {e}"))?;
                buf
            } else {
                request_json.unwrap_or_default()
            };
            let req: SyncRequest = if raw_req.trim().is_empty() {
                SyncRequest::default()
            } else {
                serde_json::from_str(raw_req.trim()).map_err(|e| format!("parse sync request failed: {e}"))?
            };
            let storage = ProbeStorage::open_ro(&db)?;
            let mut capabilities = collect_capabilities().await;
            if cloudlink_probe::docker_events::source_available(&storage) {
                capabilities.docker_events = cloudlink_core::monitor_contract::ProbeCapabilityAvailability::Available;
            }
            let stdout = io::stdout();
            let mut lock = stdout.lock();
            storage.write_sync_ndjson(&req, capabilities, &mut lock)?;
            Ok(true)
        }
        Command::SetPolicy {
            db,
            retention_days,
            budget_mib,
            json,
        } => {
            let mut storage = ProbeStorage::open_rw(&db)?;
            storage.set_policy(retention_days, budget_mib)?;
            let _ = storage.run_maintenance(now_epoch_ms(), PROBE_DEFAULT_INTERVAL_SECS)?;
            let coverage = storage.coverage_info()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&coverage).map_err(|e| format!("serialize coverage failed: {e}"))?
                );
            }
            Ok(true)
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("cloudlink-probe: {msg}");
            return ExitCode::from(2);
        }
    };
    match run_command(cmd).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("cloudlink-probe: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_subcommands_and_clamps_limits() {
        let cmd = parse_args(&["version".into(), "--json".into()]).expect("version");
        assert_eq!(cmd, Command::Version { json: true });

        let run = parse_args(&[
            "run".into(),
            "--db".into(),
            "/var/lib/cloudlink-probe/probe.db".into(),
            "--interval-secs".into(),
            "15".into(),
            "--flush-secs".into(),
            "60".into(),
            "--retention-days".into(),
            "365".into(),
            "--budget-mib".into(),
            "128".into(),
        ])
        .expect("run");
        assert_eq!(
            run,
            Command::Run {
                db: PathBuf::from("/var/lib/cloudlink-probe/probe.db"),
                interval_secs: 15,
                flush_secs: 60,
                retention_days: 90,
                budget_mib: 128,
            }
        );

        let sync = parse_args(&[
            "sync".into(),
            "--db".into(),
            "/var/lib/cloudlink-probe/probe.db".into(),
            "--request-stdin".into(),
        ])
        .expect("sync");
        assert_eq!(
            sync,
            Command::Sync {
                db: PathBuf::from("/var/lib/cloudlink-probe/probe.db"),
                request_stdin: true,
                request_json: None,
            }
        );

        let policy = parse_args(&[
            "set-policy".into(),
            "--db".into(),
            "/var/lib/cloudlink-probe/probe.db".into(),
            "--retention-days".into(),
            "3".into(),
            "--budget-mib".into(),
            "1024".into(),
        ])
        .expect("set-policy");
        assert_eq!(
            policy,
            Command::SetPolicy {
                db: PathBuf::from("/var/lib/cloudlink-probe/probe.db"),
                retention_days: 7,
                budget_mib: Some(512),
                json: true,
            }
        );

        assert!(parse_args(&["exec".into(), "id".into()]).is_err());
        assert!(parse_args(&["run".into()]).is_err());
        assert!(parse_args(&["sync".into()]).is_err());
        assert!(parse_args(&["set-policy".into(), "--db".into(), "/tmp/p.db".into()]).is_err());
    }
}
