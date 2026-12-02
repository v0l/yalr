use crate::db::QuotaReading;
use serde::{Deserialize, Serialize};

const HOUR_MS: i64 = 3_600_000;
const SHORT_SPAN_MS: i64 = HOUR_MS;
const MEDIUM_SPAN_MS: i64 = 6 * HOUR_MS;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaOutlook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_pct_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_1h_pct_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_6h_pct_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_window_pct_per_hour: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exhausts_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exhausts_hours_before_reset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spare_pct_at_reset: Option<f64>,
}

impl QuotaOutlook {
    pub fn runs_out_before_reset(&self) -> bool {
        self.exhausts_hours_before_reset.is_some_and(|h| h > 0.0)
    }

    pub fn warns(&self, warn_hours: Option<f64>) -> bool {
        match (warn_hours, self.exhausts_hours_before_reset) {
            (Some(limit), Some(hours)) => hours >= limit,
            _ => false,
        }
    }
}

fn rate_over(readings: &[&QuotaReading], now_ms: i64, span_ms: i64) -> Option<f64> {
    let latest = readings.last()?;
    let from = now_ms - span_ms;
    let base = readings.iter().rev().find(|r| r.sampled_at_ms <= from).or_else(|| readings.first())?;
    let hours = (latest.sampled_at_ms - base.sampled_at_ms) as f64 / HOUR_MS as f64;
    if hours <= 0.0 || latest.sampled_at_ms < from {
        return None;
    }
    Some(((latest.used_pct - base.used_pct) / hours).max(0.0))
}

pub async fn worst_outlook(
    db: &crate::db::Database,
    provider: &str,
    quotas: &[crate::providers::provider_trait::QuotaSnapshot],
    now_ms: i64,
) -> Option<(crate::providers::provider_trait::QuotaSnapshot, QuotaOutlook)> {
    let snapshot = crate::providers::quota::worst_quota(quotas)?;
    let used = crate::providers::quota::quota_used_pct(&snapshot).map(f64::from);
    let (Some(window), Some(used)) = (snapshot.window.clone(), used) else {
        return Some((snapshot, QuotaOutlook::default()));
    };
    let readings = db.quota_readings(provider, &window, now_ms - 8 * 86_400_000).await.unwrap_or_default();
    let estimate = outlook(&readings, snapshot.resets_at, used, now_ms);
    Some((snapshot, estimate))
}

pub fn outlook(readings: &[QuotaReading], resets_at_ms: Option<i64>, used_pct: f64, now_ms: i64) -> QuotaOutlook {
    let current: Vec<&QuotaReading> = readings
        .iter()
        .filter(|r| r.status != crate::db::RESET_STATUS || r.resets_at_ms == resets_at_ms)
        .filter(|r| r.resets_at_ms == resets_at_ms)
        .collect();
    let mut out = QuotaOutlook {
        burn_1h_pct_per_hour: rate_over(&current, now_ms, SHORT_SPAN_MS),
        burn_6h_pct_per_hour: rate_over(&current, now_ms, MEDIUM_SPAN_MS),
        burn_window_pct_per_hour: rate_over(&current, now_ms, i64::MAX / 2),
        ..Default::default()
    };
    out.burn_pct_per_hour = out.burn_1h_pct_per_hour.or(out.burn_6h_pct_per_hour).or(out.burn_window_pct_per_hour);
    let Some(rate) = out.burn_pct_per_hour else { return out };
    let remaining = (100.0 - used_pct).max(0.0);
    if rate > 0.0 {
        let hours_left = remaining / rate;
        out.exhausts_at_ms = Some(now_ms + (hours_left * HOUR_MS as f64) as i64);
        if let Some(reset) = resets_at_ms.filter(|r| *r > now_ms) {
            let hours_to_reset = (reset - now_ms) as f64 / HOUR_MS as f64;
            out.spare_pct_at_reset = Some(100.0 - used_pct - rate * hours_to_reset);
            if hours_left < hours_to_reset {
                out.exhausts_hours_before_reset = Some(hours_to_reset - hours_left);
            }
        }
    } else if let Some(reset) = resets_at_ms.filter(|r| *r > now_ms) {
        let _ = reset;
        out.spare_pct_at_reset = Some(remaining);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000_000_000;
    const RESET: i64 = NOW + 10 * HOUR_MS;

    fn at(hours_ago: f64, pct: f64) -> QuotaReading {
        QuotaReading {
            provider: "p".into(),
            window: "7d".into(),
            sampled_at_ms: NOW - (hours_ago * HOUR_MS as f64) as i64,
            used_pct: pct,
            remaining: None,
            limit_units: None,
            resets_at_ms: Some(RESET),
            status: "allowed".into(),
        }
    }

    #[test]
    fn rates_over_one_hour_six_hours_and_the_window_are_separate() {
        let readings = [at(20.0, 10.0), at(6.0, 30.0), at(1.0, 40.0), at(0.0, 45.0)];
        let o = outlook(&readings, Some(RESET), 45.0, NOW);
        assert_eq!(o.burn_1h_pct_per_hour, Some(5.0));
        assert!((o.burn_6h_pct_per_hour.unwrap() - 15.0 / 6.0).abs() < 1e-9);
        assert!((o.burn_window_pct_per_hour.unwrap() - 35.0 / 20.0).abs() < 1e-9);
        assert_eq!(o.burn_pct_per_hour, Some(5.0));
    }

    #[test]
    fn exhaustion_time_is_remaining_over_rate_and_compared_with_the_reset() {
        let readings = [at(1.0, 40.0), at(0.0, 50.0)];
        let o = outlook(&readings, Some(RESET), 50.0, NOW);
        assert_eq!(o.exhausts_at_ms, Some(NOW + 5 * HOUR_MS));
        assert!((o.exhausts_hours_before_reset.unwrap() - 5.0).abs() < 1e-9);
        assert!((o.spare_pct_at_reset.unwrap() - (50.0 - 10.0 * 10.0)).abs() < 1e-9);
        assert!(o.runs_out_before_reset());
    }

    #[test]
    fn a_slow_burn_lasts_to_the_reset_with_spare() {
        let readings = [at(1.0, 40.0), at(0.0, 41.0)];
        let o = outlook(&readings, Some(RESET), 41.0, NOW);
        assert_eq!(o.exhausts_hours_before_reset, None);
        assert!((o.spare_pct_at_reset.unwrap() - (59.0 - 10.0)).abs() < 1e-9);
        assert!(!o.runs_out_before_reset());
        assert!(o.exhausts_at_ms.unwrap() > RESET);
    }

    #[test]
    fn an_idle_meter_never_exhausts() {
        let readings = [at(3.0, 20.0), at(0.5, 20.0)];
        let o = outlook(&readings, Some(RESET), 20.0, NOW);
        assert_eq!(o.burn_pct_per_hour, Some(0.0));
        assert_eq!(o.exhausts_at_ms, None);
        assert_eq!(o.spare_pct_at_reset, Some(80.0));
    }

    #[test]
    fn readings_from_a_previous_window_are_ignored() {
        let mut old = at(3.0, 95.0);
        old.resets_at_ms = Some(NOW - HOUR_MS);
        let readings = [old, at(1.0, 2.0), at(0.0, 3.0)];
        let o = outlook(&readings, Some(RESET), 3.0, NOW);
        assert_eq!(o.burn_window_pct_per_hour, Some(1.0));
    }

    #[test]
    fn one_reading_gives_no_rate_and_no_estimate() {
        let o = outlook(&[at(0.0, 10.0)], Some(RESET), 10.0, NOW);
        assert_eq!(o, QuotaOutlook::default());
    }

    #[test]
    fn stale_readings_give_no_current_rate() {
        let o = outlook(&[at(30.0, 10.0), at(29.0, 12.0)], Some(RESET), 12.0, NOW);
        assert_eq!(o.burn_1h_pct_per_hour, None);
        assert_eq!(o.burn_6h_pct_per_hour, None);
    }

    #[test]
    fn the_warning_level_comes_only_from_the_setting() {
        let o = QuotaOutlook { exhausts_hours_before_reset: Some(4.0), ..Default::default() };
        assert!(!o.warns(None));
        assert!(o.warns(Some(4.0)));
        assert!(!o.warns(Some(4.5)));
    }
}
