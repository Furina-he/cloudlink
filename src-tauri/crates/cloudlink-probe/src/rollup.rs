//! Tiered metric rollup aggregation engine for `cloudlink-probe` (PRD §8.9 #4).
//! Preserves extremes (min/max), weighted averages, sample counts, expected counts, and coverage ratio.
//! Never fabricates zeros across gaps or counter resets.

use cloudlink_core::monitor_contract::{
    ContainerRollupSample, ContainerSample, HostRollupSample, HostSample, MetricLayer, PROBE_1M_BUCKET_MS,
    PROBE_5M_BUCKET_MS,
};

#[inline]
pub fn align_bucket_start(ts_ms: i64, bucket_ms: i64) -> i64 {
    ts_ms.div_euclid(bucket_ms) * bucket_ms
}

#[inline]
pub fn expected_samples_in_bucket(bucket_ms: i64, interval_secs: u64) -> u32 {
    let step_ms = (interval_secs.max(1) as i64) * 1000;
    ((bucket_ms / step_ms).max(1)) as u32
}

/// Aggregates raw `HostSample` rows within a single time bucket into a `HostRollupSample`.
pub fn aggregate_host_raw_bucket(
    layer: MetricLayer,
    bucket_start_ms: i64,
    bucket_ms: i64,
    samples: &[HostSample],
    interval_secs: u64,
    rollup_revision: u64,
) -> Option<HostRollupSample> {
    if samples.is_empty() {
        return None;
    }
    let count = samples.len() as u32;
    let expected = expected_samples_in_bucket(bucket_ms, interval_secs);
    let coverage_ratio = ((count as f64) / (expected as f64)).clamp(0.0, 1.0);

    let mut cpu_sum = 0.0f64;
    let mut cpu_n = 0u32;
    let mut cpu_min = f64::INFINITY;
    let mut cpu_max = f64::NEG_INFINITY;

    let mut load_sum = 0.0f64;
    let mut load_max = f64::NEG_INFINITY;

    let mut mem_sum = 0u128;
    let mut mem_min = u64::MAX;
    let mut mem_max = 0u64;
    let mut mem_total = 0u64;

    let mut swap_used_max = 0u64;
    let mut swap_total = 0u64;

    let mut disk_used_sum = 0u128;
    let mut disk_used_max = 0u64;
    let mut disk_total = 0u64;

    let mut dr_sum = 0.0f64;
    let mut dr_n = 0u32;
    let mut dr_max = f64::NEG_INFINITY;

    let mut dw_sum = 0.0f64;
    let mut dw_n = 0u32;
    let mut dw_max = f64::NEG_INFINITY;

    let mut nr_sum = 0.0f64;
    let mut nr_n = 0u32;
    let mut nr_max = f64::NEG_INFINITY;

    let mut nt_sum = 0.0f64;
    let mut nt_n = 0u32;
    let mut nt_max = f64::NEG_INFINITY;

    let mut clock_jumped = false;
    let mut counter_reset = false;

    for s in samples {
        if let Some(c) = s.cpu_usage_pct {
            cpu_sum += c;
            cpu_n += 1;
            if c < cpu_min {
                cpu_min = c;
            }
            if c > cpu_max {
                cpu_max = c;
            }
        }
        load_sum += s.load_1m;
        if s.load_1m > load_max {
            load_max = s.load_1m;
        }
        mem_sum += u128::from(s.mem_used_bytes);
        mem_min = mem_min.min(s.mem_used_bytes);
        mem_max = mem_max.max(s.mem_used_bytes);
        mem_total = mem_total.max(s.mem_total_bytes);

        swap_used_max = swap_used_max.max(s.swap_used_bytes);
        swap_total = swap_total.max(s.swap_total_bytes);

        disk_used_sum += u128::from(s.disk_root_used_bytes);
        disk_used_max = disk_used_max.max(s.disk_root_used_bytes);
        disk_total = disk_total.max(s.disk_root_total_bytes);

        if let Some(v) = s.disk_read_bytes_per_sec {
            dr_sum += v;
            dr_n += 1;
            dr_max = dr_max.max(v);
        }
        if let Some(v) = s.disk_write_bytes_per_sec {
            dw_sum += v;
            dw_n += 1;
            dw_max = dw_max.max(v);
        }
        if let Some(v) = s.net_rx_bytes_per_sec {
            nr_sum += v;
            nr_n += 1;
            nr_max = nr_max.max(v);
        }
        if let Some(v) = s.net_tx_bytes_per_sec {
            nt_sum += v;
            nt_n += 1;
            nt_max = nt_max.max(v);
        }
        clock_jumped |= s.clock_jumped;
        counter_reset |= s.counter_reset;
    }

    Some(HostRollupSample {
        layer,
        bucket_start_ms,
        bucket_end_ms: bucket_start_ms + bucket_ms,
        rollup_revision,
        sample_count: count,
        expected_count: expected,
        coverage_ratio,
        cpu_avg_pct: (cpu_n > 0).then_some(cpu_sum / f64::from(cpu_n)),
        cpu_min_pct: (cpu_n > 0).then_some(cpu_min),
        cpu_max_pct: (cpu_n > 0).then_some(cpu_max),
        load_1m_avg: load_sum / f64::from(count),
        load_1m_max: load_max,
        mem_used_avg_bytes: (mem_sum / u128::from(count)) as u64,
        mem_used_min_bytes: mem_min,
        mem_used_max_bytes: mem_max,
        mem_total_bytes: mem_total,
        swap_used_max_bytes: swap_used_max,
        swap_total_bytes: swap_total,
        disk_root_used_avg_bytes: (disk_used_sum / u128::from(count)) as u64,
        disk_root_used_max_bytes: disk_used_max,
        disk_root_total_bytes: disk_total,
        disk_read_avg_bps: (dr_n > 0).then_some(dr_sum / f64::from(dr_n)),
        disk_read_max_bps: (dr_n > 0).then_some(dr_max),
        disk_write_avg_bps: (dw_n > 0).then_some(dw_sum / f64::from(dw_n)),
        disk_write_max_bps: (dw_n > 0).then_some(dw_max),
        net_rx_avg_bps: (nr_n > 0).then_some(nr_sum / f64::from(nr_n)),
        net_rx_max_bps: (nr_n > 0).then_some(nr_max),
        net_tx_avg_bps: (nt_n > 0).then_some(nt_sum / f64::from(nt_n)),
        net_tx_max_bps: (nt_n > 0).then_some(nt_max),
        clock_jumped,
        counter_reset,
    })
}

/// Aggregates 1-minute `HostRollupSample` rows into a 5-minute `HostRollupSample`,
/// using sample-count weighted averages and exact min/max extremes.
pub fn aggregate_host_1m_to_5m(
    bucket_start_ms: i64,
    rollups_1m: &[HostRollupSample],
    interval_secs: u64,
    rollup_revision: u64,
) -> Option<HostRollupSample> {
    if rollups_1m.is_empty() {
        return None;
    }
    let total_samples: u32 = rollups_1m.iter().map(|r| r.sample_count).sum();
    if total_samples == 0 {
        return None;
    }
    let expected = expected_samples_in_bucket(PROBE_5M_BUCKET_MS, interval_secs);
    let coverage_ratio = ((total_samples as f64) / (expected as f64)).clamp(0.0, 1.0);

    let mut cpu_wsum = 0.0f64;
    let mut cpu_w = 0u32;
    let mut cpu_min = f64::INFINITY;
    let mut cpu_max = f64::NEG_INFINITY;

    let mut load_wsum = 0.0f64;
    let mut load_max = f64::NEG_INFINITY;

    let mut mem_wsum = 0u128;
    let mut mem_min = u64::MAX;
    let mut mem_max = 0u64;
    let mut mem_total = 0u64;

    let mut swap_used_max = 0u64;
    let mut swap_total = 0u64;

    let mut disk_wsum = 0u128;
    let mut disk_max = 0u64;
    let mut disk_total = 0u64;

    let mut dr_wsum = 0.0f64;
    let mut dr_w = 0u32;
    let mut dr_max = f64::NEG_INFINITY;

    let mut dw_wsum = 0.0f64;
    let mut dw_w = 0u32;
    let mut dw_max = f64::NEG_INFINITY;

    let mut nr_wsum = 0.0f64;
    let mut nr_w = 0u32;
    let mut nr_max = f64::NEG_INFINITY;

    let mut nt_wsum = 0.0f64;
    let mut nt_w = 0u32;
    let mut nt_max = f64::NEG_INFINITY;

    let mut clock_jumped = false;
    let mut counter_reset = false;

    for r in rollups_1m {
        let w = r.sample_count.max(1);
        let wf = f64::from(w);
        if let Some(avg) = r.cpu_avg_pct {
            cpu_wsum += avg * wf;
            cpu_w += w;
        }
        if let Some(mn) = r.cpu_min_pct {
            cpu_min = cpu_min.min(mn);
        }
        if let Some(mx) = r.cpu_max_pct {
            cpu_max = cpu_max.max(mx);
        }
        load_wsum += r.load_1m_avg * wf;
        load_max = load_max.max(r.load_1m_max);

        mem_wsum += u128::from(r.mem_used_avg_bytes) * u128::from(w);
        mem_min = mem_min.min(r.mem_used_min_bytes);
        mem_max = mem_max.max(r.mem_used_max_bytes);
        mem_total = mem_total.max(r.mem_total_bytes);

        swap_used_max = swap_used_max.max(r.swap_used_max_bytes);
        swap_total = swap_total.max(r.swap_total_bytes);

        disk_wsum += u128::from(r.disk_root_used_avg_bytes) * u128::from(w);
        disk_max = disk_max.max(r.disk_root_used_max_bytes);
        disk_total = disk_total.max(r.disk_root_total_bytes);

        if let Some(v) = r.disk_read_avg_bps {
            dr_wsum += v * wf;
            dr_w += w;
        }
        if let Some(v) = r.disk_read_max_bps {
            dr_max = dr_max.max(v);
        }
        if let Some(v) = r.disk_write_avg_bps {
            dw_wsum += v * wf;
            dw_w += w;
        }
        if let Some(v) = r.disk_write_max_bps {
            dw_max = dw_max.max(v);
        }
        if let Some(v) = r.net_rx_avg_bps {
            nr_wsum += v * wf;
            nr_w += w;
        }
        if let Some(v) = r.net_rx_max_bps {
            nr_max = nr_max.max(v);
        }
        if let Some(v) = r.net_tx_avg_bps {
            nt_wsum += v * wf;
            nt_w += w;
        }
        if let Some(v) = r.net_tx_max_bps {
            nt_max = nt_max.max(v);
        }
        clock_jumped |= r.clock_jumped;
        counter_reset |= r.counter_reset;
    }

    Some(HostRollupSample {
        layer: MetricLayer::Rollup5m,
        bucket_start_ms,
        bucket_end_ms: bucket_start_ms + PROBE_5M_BUCKET_MS,
        rollup_revision,
        sample_count: total_samples,
        expected_count: expected,
        coverage_ratio,
        cpu_avg_pct: (cpu_w > 0).then_some(cpu_wsum / f64::from(cpu_w)),
        cpu_min_pct: cpu_min.is_finite().then_some(cpu_min),
        cpu_max_pct: cpu_max.is_finite().then_some(cpu_max),
        load_1m_avg: load_wsum / f64::from(total_samples),
        load_1m_max: load_max,
        mem_used_avg_bytes: (mem_wsum / u128::from(total_samples)) as u64,
        mem_used_min_bytes: mem_min,
        mem_used_max_bytes: mem_max,
        mem_total_bytes: mem_total,
        swap_used_max_bytes: swap_used_max,
        swap_total_bytes: swap_total,
        disk_root_used_avg_bytes: (disk_wsum / u128::from(total_samples)) as u64,
        disk_root_used_max_bytes: disk_max,
        disk_root_total_bytes: disk_total,
        disk_read_avg_bps: (dr_w > 0).then_some(dr_wsum / f64::from(dr_w)),
        disk_read_max_bps: dr_max.is_finite().then_some(dr_max),
        disk_write_avg_bps: (dw_w > 0).then_some(dw_wsum / f64::from(dw_w)),
        disk_write_max_bps: dw_max.is_finite().then_some(dw_max),
        net_rx_avg_bps: (nr_w > 0).then_some(nr_wsum / f64::from(nr_w)),
        net_rx_max_bps: nr_max.is_finite().then_some(nr_max),
        net_tx_avg_bps: (nt_w > 0).then_some(nt_wsum / f64::from(nt_w)),
        net_tx_max_bps: nt_max.is_finite().then_some(nt_max),
        clock_jumped,
        counter_reset,
    })
}

/// Aggregates raw `ContainerSample` rows for a single `(container_id, bucket)` into a `ContainerRollupSample`.
pub fn aggregate_container_raw_bucket(
    layer: MetricLayer,
    container_id: &str,
    bucket_start_ms: i64,
    bucket_ms: i64,
    samples: &[ContainerSample],
    interval_secs: u64,
    rollup_revision: u64,
) -> Option<ContainerRollupSample> {
    if samples.is_empty() {
        return None;
    }
    let count = samples.len() as u32;
    let expected = expected_samples_in_bucket(bucket_ms, interval_secs);
    let coverage_ratio = ((count as f64) / (expected as f64)).clamp(0.0, 1.0);

    let mut cpu_sum = 0.0f64;
    let mut cpu_n = 0u32;
    let mut cpu_max = f64::NEG_INFINITY;

    let mut mem_sum = 0u128;
    let mut mem_max = 0u64;
    let mut mem_limit: Option<u64> = None;

    let mut oom_min = u64::MAX;
    let mut oom_max = 0u64;

    for s in samples {
        if let Some(c) = s.cpu_usage_pct {
            cpu_sum += c;
            cpu_n += 1;
            cpu_max = cpu_max.max(c);
        }
        mem_sum += u128::from(s.mem_used_bytes);
        mem_max = mem_max.max(s.mem_used_bytes);
        if let Some(lim) = s.mem_limit_bytes {
            mem_limit = Some(mem_limit.map_or(lim, |prev| prev.max(lim)));
        }
        oom_min = oom_min.min(s.oom_kill_count);
        oom_max = oom_max.max(s.oom_kill_count);
    }

    Some(ContainerRollupSample {
        layer,
        container_id: container_id.to_string(),
        bucket_start_ms,
        bucket_end_ms: bucket_start_ms + bucket_ms,
        rollup_revision,
        sample_count: count,
        expected_count: expected,
        coverage_ratio,
        cpu_avg_pct: (cpu_n > 0).then_some(cpu_sum / f64::from(cpu_n)),
        cpu_max_pct: (cpu_n > 0).then_some(cpu_max),
        mem_used_avg_bytes: (mem_sum / u128::from(count)) as u64,
        mem_used_max_bytes: mem_max,
        mem_limit_bytes: mem_limit,
        oom_kill_delta: oom_max.saturating_sub(oom_min),
    })
}

/// Aggregates 1m `ContainerRollupSample` rows into a 5m `ContainerRollupSample` with weighted averages.
pub fn aggregate_container_1m_to_5m(
    container_id: &str,
    bucket_start_ms: i64,
    rollups_1m: &[ContainerRollupSample],
    interval_secs: u64,
    rollup_revision: u64,
) -> Option<ContainerRollupSample> {
    if rollups_1m.is_empty() {
        return None;
    }
    let total_samples: u32 = rollups_1m.iter().map(|r| r.sample_count).sum();
    if total_samples == 0 {
        return None;
    }
    let expected = expected_samples_in_bucket(PROBE_5M_BUCKET_MS, interval_secs);
    let coverage_ratio = ((total_samples as f64) / (expected as f64)).clamp(0.0, 1.0);

    let mut cpu_wsum = 0.0f64;
    let mut cpu_w = 0u32;
    let mut cpu_max = f64::NEG_INFINITY;
    let mut mem_wsum = 0u128;
    let mut mem_max = 0u64;
    let mut mem_limit: Option<u64> = None;
    let mut oom_delta = 0u64;

    for r in rollups_1m {
        let w = r.sample_count.max(1);
        if let Some(c) = r.cpu_avg_pct {
            cpu_wsum += c * f64::from(w);
            cpu_w += w;
        }
        if let Some(mx) = r.cpu_max_pct {
            cpu_max = cpu_max.max(mx);
        }
        mem_wsum += u128::from(r.mem_used_avg_bytes) * u128::from(w);
        mem_max = mem_max.max(r.mem_used_max_bytes);
        if let Some(lim) = r.mem_limit_bytes {
            mem_limit = Some(mem_limit.map_or(lim, |prev| prev.max(lim)));
        }
        oom_delta = oom_delta.saturating_add(r.oom_kill_delta);
    }

    Some(ContainerRollupSample {
        layer: MetricLayer::Rollup5m,
        container_id: container_id.to_string(),
        bucket_start_ms,
        bucket_end_ms: bucket_start_ms + PROBE_5M_BUCKET_MS,
        rollup_revision,
        sample_count: total_samples,
        expected_count: expected,
        coverage_ratio,
        cpu_avg_pct: (cpu_w > 0).then_some(cpu_wsum / f64::from(cpu_w)),
        cpu_max_pct: cpu_max.is_finite().then_some(cpu_max),
        mem_used_avg_bytes: (mem_wsum / u128::from(total_samples)) as u64,
        mem_used_max_bytes: mem_max,
        mem_limit_bytes: mem_limit,
        oom_kill_delta: oom_delta,
    })
}

pub fn bucket_duration_ms(layer: MetricLayer) -> i64 {
    match layer {
        MetricLayer::Raw => 15_000,
        MetricLayer::Rollup1m => PROBE_1M_BUCKET_MS,
        MetricLayer::Rollup5m => PROBE_5M_BUCKET_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_host(ts_ms: i64, cpu: Option<f64>, mem_used: u64) -> HostSample {
        HostSample {
            schema_version: 1,
            sample_id: format!("b:{ts_ms}"),
            source: "probe".into(),
            collected_at: cloudlink_core::time::format_rfc3339(ts_ms / 1000),
            collected_at_ms: ts_ms,
            boot_id: "b".into(),
            uptime_secs: 100,
            cpu_usage_pct: cpu,
            cpu_cores: 4,
            load_1m: 0.5,
            load_5m: 0.4,
            load_15m: 0.3,
            mem_total_bytes: 4_000_000_000,
            mem_used_bytes: mem_used,
            mem_available_bytes: 4_000_000_000 - mem_used,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            disk_root_total_bytes: 40_000_000_000,
            disk_root_used_bytes: 10_000_000_000,
            disk_read_bytes_per_sec: Some(100.0),
            disk_write_bytes_per_sec: Some(200.0),
            net_rx_bytes_per_sec: Some(50.0),
            net_tx_bytes_per_sec: Some(25.0),
            clock_jumped: false,
            counter_reset: false,
            storage_bytes: 4096,
        }
    }

    #[test]
    fn preserves_extremes_weighted_mean_and_coverage_across_1m_and_5m() {
        let base = 1_700_000_100_000i64;
        let b1 = align_bucket_start(base, PROBE_1M_BUCKET_MS);
        // Bucket 1: 4 samples (100% coverage), peak mem 3.7 GB
        let r1 = aggregate_host_raw_bucket(
            MetricLayer::Rollup1m,
            b1,
            PROBE_1M_BUCKET_MS,
            &[
                mk_host(b1, Some(10.0), 1_000_000_000),
                mk_host(b1 + 15_000, Some(20.0), 2_000_000_000),
                mk_host(b1 + 30_000, Some(80.0), 3_700_000_000),
                mk_host(b1 + 45_000, Some(10.0), 1_300_000_000),
            ],
            15,
            1,
        )
        .unwrap();
        assert_eq!(r1.sample_count, 4);
        assert_eq!(r1.coverage_ratio, 1.0);
        assert_eq!(r1.cpu_min_pct, Some(10.0));
        assert_eq!(r1.cpu_max_pct, Some(80.0));
        assert_eq!(r1.cpu_avg_pct, Some(30.0));
        assert_eq!(r1.mem_used_max_bytes, 3_700_000_000);
        assert_eq!(r1.mem_used_min_bytes, 1_000_000_000);
        assert_eq!(r1.mem_used_avg_bytes, 2_000_000_000);

        // Bucket 2: only 1 sample (25% coverage) -> weighted average in 5m must weight 4:1, not 1:1!
        let r2 = aggregate_host_raw_bucket(
            MetricLayer::Rollup1m,
            b1 + 60_000,
            PROBE_1M_BUCKET_MS,
            &[mk_host(b1 + 60_000, Some(80.0), 1_000_000_000)],
            15,
            1,
        )
        .unwrap();
        assert_eq!(r2.sample_count, 1);
        assert_eq!(r2.coverage_ratio, 0.25);

        let b5 = align_bucket_start(b1, PROBE_5M_BUCKET_MS);
        let r5 = aggregate_host_1m_to_5m(b5, &[r1, r2], 15, 2).unwrap();
        assert_eq!(r5.sample_count, 5);
        assert_eq!(r5.expected_count, 20);
        assert!((r5.coverage_ratio - 0.25).abs() < 1e-6);
        // Weighted CPU avg = (30*4 + 80*1) / 5 = 40.0 (NOT unweighted 55.0!)
        assert!((r5.cpu_avg_pct.unwrap() - 40.0).abs() < 1e-6);
        assert_eq!(r5.mem_used_max_bytes, 3_700_000_000);
        // Weighted mem avg = (2B*4 + 1B*1) / 5 = 1.8B
        assert_eq!(r5.mem_used_avg_bytes, 1_800_000_000);
    }
}
