//! CloudLink low-privilege Linux telemetry probe (P15a).
//! Strictly scoped to local collection, SQLite WAL storage, and restricted read-only SSH queries.
//! No web UI, no public listener, no generic remote execution.

mod collector;
mod storage;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use cloudlink_core::monitor_contract::{
    PROBE_DEFAULT_BUDGET_MIB, PROBE_DEFAULT_FLUSH_SECS, PROBE_DEFAULT_INTERVAL_SECS,
    PROBE_DEFAULT_RETENTION_DAYS, PROBE_PROTOCOL_VERSION, ProbeHealthReport, ProbeVersionInfo,
    clamp_budget_mib, clamp_retention_days,
};

use crate::collector::{CollectorState, collect_capabilities, collect_host_sample, current_arch};
use crate::storage::{PROBE_DB_SCHEMA_VERSION, ProbeStorage, disk_usage_bytes};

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
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let sub = args.first().map(String::as_str).unwrap_or("version");
    match sub {
        "--version" | "-V" | "version" => {
            let json = args.iter().skip(1).any(|a| a == "--json");
            Ok(Command::Version { json })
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
        other => Err(format!("unsupported command: {other}")),
    }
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
    let capabilities = collect_capabilities().await;
    let now_secs = cloudlink_core::time::now_secs();
    let fresh = match (&latest_sample, max_age_secs) {
        (Some(sample), Some(limit)) => {
            let age = now_secs.saturating_sub(sample.collected_at_ms / 1000);
            age <= limit as i64
        }
        (Some(_), None) => true,
        (None, _) => false,
    };
    let ok = db_schema_version == PROBE_DB_SCHEMA_VERSION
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
                println!("{} {} ({}/{})", info.name, info.version, info.platform, info.arch.as_str());
            }
            Ok(true)
        }
        Command::CollectOnce { db, json } => {
            let mut storage = ProbeStorage::open_rw(&db)?;
            let mut state = CollectorState::default();
            // First tick establishes CPU/I/O baseline; brief 200ms pause yields a real CPU percentage.
            let _ = collect_host_sample(&mut state, storage.db_bytes())?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let sample = collect_host_sample(&mut state, storage.db_bytes())?;
            storage.insert_samples(std::slice::from_ref(&sample))?;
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
            retention_days: _,
            budget_mib: _,
        } => {
            let mut storage = ProbeStorage::open_rw(&db)?;
            let mut state = CollectorState::default();
            // Establish baseline and persist one verified initial sample immediately on startup.
            let _ = collect_host_sample(&mut state, storage.db_bytes())?;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let initial = collect_host_sample(&mut state, disk_usage_bytes(&db))?;
            storage.insert_samples(&[initial])?;

            let flush_batch = (flush_secs / interval_secs).max(1) as usize;
            let mut pending = Vec::with_capacity(flush_batch);
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.tick().await; // consume immediate tick

            let shutdown = wait_shutdown_signal();
            tokio::pin!(shutdown);

            loop {
                tokio::select! {
                    _ = &mut shutdown => {
                        if !pending.is_empty() {
                            let _ = storage.insert_samples(&pending);
                        }
                        break;
                    }
                    _ = ticker.tick() => {
                        match collect_host_sample(&mut state, disk_usage_bytes(&db)) {
                            Ok(sample) => {
                                pending.push(sample);
                                if pending.len() >= flush_batch {
                                    if let Err(err) = storage.insert_samples(&pending) {
                                        eprintln!("flush samples failed: {err}");
                                    } else {
                                        pending.clear();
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

        assert!(parse_args(&["exec".into(), "id".into()]).is_err());
        assert!(parse_args(&["run".into()]).is_err());
    }
}
