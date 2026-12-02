use crate::db::QuotaReading;
use crate::quota_units::{TokenMix, UnitWeights};
use serde::Serialize;

pub const MIN_INTERVALS: usize = 30;
pub const MAX_CONDITION: f64 = 30.0;
pub const MAX_RELATIVE_ERROR: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    Input,
    CacheWrite,
    CacheRead,
    Output,
    Request,
    Seconds,
}

impl Column {
    pub const TOKENS: [Column; 4] = [Column::Input, Column::CacheWrite, Column::CacheRead, Column::Output];

    pub fn parse(name: &str) -> Option<Column> {
        match name {
            "request" => Some(Column::Request),
            "seconds" => Some(Column::Seconds),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Column::Input => "input",
            Column::CacheWrite => "cache_write",
            Column::CacheRead => "cache_read",
            Column::Output => "output",
            Column::Request => "request",
            Column::Seconds => "per_second",
        }
    }

    fn pick(self, mix: &TokenMix) -> f64 {
        match self {
            Column::Input => mix.fresh,
            Column::CacheWrite => mix.cache_write,
            Column::CacheRead => mix.cache_read,
            Column::Output => mix.output,
            Column::Request => mix.requests,
            Column::Seconds => mix.seconds,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RequestUse {
    pub completed_ms: i64,
    pub mix: TokenMix,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub delta_pct: f64,
    pub mix: TokenMix,
}

fn clipped(r: &QuotaReading) -> bool {
    r.used_pct >= 100.0 && r.status == "rejected"
}

fn add(total: &mut TokenMix, mix: &TokenMix) {
    total.fresh += mix.fresh;
    total.cache_write += mix.cache_write;
    total.cache_read += mix.cache_read;
    total.output += mix.output;
    total.requests += mix.requests;
    total.seconds += mix.seconds;
}

pub fn consumed_pct(readings: &[QuotaReading]) -> f64 {
    let mut total = 0.0;
    let mut prev: Option<&QuotaReading> = None;
    for r in readings {
        if let Some(p) = prev {
            let same_cycle = r.status != crate::db::RESET_STATUS && p.resets_at_ms == r.resets_at_ms;
            if same_cycle && r.used_pct > p.used_pct {
                total += r.used_pct - p.used_pct;
            }
        }
        prev = Some(r);
    }
    total
}

pub fn build_intervals(readings: &[QuotaReading], requests: &[RequestUse]) -> Vec<Interval> {
    let mut out = Vec::new();
    for pair in readings.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let usable = b.status != crate::db::RESET_STATUS
            && a.resets_at_ms == b.resets_at_ms
            && b.used_pct >= a.used_pct
            && !clipped(a)
            && !clipped(b);
        if !usable {
            continue;
        }
        let mut mix = TokenMix::default();
        for r in requests.iter().filter(|r| r.completed_ms > a.sampled_at_ms && r.completed_ms <= b.sampled_at_ms) {
            add(&mut mix, &r.mix);
        }
        out.push(Interval { delta_pct: b.used_pct - a.used_pct, mix });
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub struct FitOptions<'a> {
    pub columns: &'a [Column],
    pub min_intervals: usize,
    pub max_condition: f64,
}

impl Default for FitOptions<'static> {
    fn default() -> Self {
        Self { columns: &Column::TOKENS, min_intervals: MIN_INTERVALS, max_condition: MAX_CONDITION }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReferenceFit {
    pub column: String,
    pub capacity_units: f64,
    pub weights: std::collections::BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FitResult {
    pub reference: Option<ReferenceFit>,
    pub intervals: usize,
    pub weights: Option<UnitWeights>,
    pub capacity_units: Option<f64>,
    pub r_squared: Option<f64>,
    pub condition_number: Option<f64>,
    pub warnings: Vec<String>,
}

fn solve(mut g: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let pivot = (col..n).max_by(|&i, &j| g[i][col].abs().total_cmp(&g[j][col].abs()))?;
        if g[pivot][col].abs() < 1e-12 {
            return None;
        }
        g.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..n {
            let f = g[row][col] / g[col][col];
            for k in col..n {
                g[row][k] -= f * g[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let tail: f64 = (row + 1..n).map(|k| g[row][k] * x[k]).sum();
        x[row] = (b[row] - tail) / g[row][row];
    }
    Some(x)
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn nnls(cols: &[Vec<f64>], y: &[f64]) -> Vec<f64> {
    let n = cols.len();
    let mut best = vec![0.0; n];
    let mut best_rss = dot(y, y);
    for mask in 1u32..(1 << n) {
        let idx: Vec<usize> = (0..n).filter(|i| mask & (1 << i) != 0).collect();
        let g: Vec<Vec<f64>> = idx.iter().map(|&i| idx.iter().map(|&j| dot(&cols[i], &cols[j])).collect()).collect();
        let b: Vec<f64> = idx.iter().map(|&i| dot(&cols[i], y)).collect();
        let Some(x) = solve(g, b) else { continue };
        if x.iter().any(|v| *v < 0.0) {
            continue;
        }
        let rss = (0..y.len())
            .map(|r| {
                let pred: f64 = idx.iter().zip(&x).map(|(&i, v)| cols[i][r] * v).sum();
                (y[r] - pred).powi(2)
            })
            .sum::<f64>();
        if rss < best_rss - 1e-12 * best_rss.abs() {
            best_rss = rss;
            best = vec![0.0; n];
            for (&i, v) in idx.iter().zip(&x) {
                best[i] = *v;
            }
        }
    }
    best
}

fn eigenvalues(mut a: Vec<Vec<f64>>) -> Vec<f64> {
    let n = a.len();
    for _ in 0..100 {
        let mut off = 0.0;
        for p in 0..n {
            for q in p + 1..n {
                off += a[p][q] * a[p][q];
            }
        }
        if off < 1e-24 {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q].abs() < 1e-30 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (akp, akq) = (a[k][p], a[k][q]);
                    a[k][p] = c * akp - s * akq;
                    a[k][q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let (apk, aqk) = (a[p][k], a[q][k]);
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
            }
        }
    }
    (0..n).map(|i| a[i][i]).collect()
}

fn condition_number(cols: &[Vec<f64>]) -> Option<f64> {
    let gram: Vec<Vec<f64>> = cols.iter().map(|a| cols.iter().map(|b| dot(a, b)).collect()).collect();
    let eig = eigenvalues(gram);
    let max = eig.iter().cloned().fold(f64::MIN, f64::max);
    let min = eig.iter().cloned().fold(f64::MAX, f64::min);
    if min <= max * 1e-12 {
        return None;
    }
    Some((max / min).sqrt())
}

fn relative_errors(cols: &[Vec<f64>], coef: &[f64], y: &[f64], rss: f64) -> Vec<Option<f64>> {
    let active: Vec<usize> = (0..cols.len()).filter(|&i| coef[i] > 0.0).collect();
    let mut out = vec![None; cols.len()];
    if y.len() <= active.len() || active.is_empty() {
        return out;
    }
    let sigma = (rss.max(0.0) / (y.len() - active.len()) as f64).sqrt();
    let gram: Vec<Vec<f64>> = active.iter().map(|&i| active.iter().map(|&j| dot(&cols[i], &cols[j])).collect()).collect();
    for (k, &i) in active.iter().enumerate() {
        let mut unit = vec![0.0; active.len()];
        unit[k] = 1.0;
        if let Some(inv_col) = solve(gram.clone(), unit) {
            let variance = inv_col[k].max(0.0);
            out[i] = Some(sigma * variance.sqrt() / coef[i]);
        }
    }
    out
}

pub fn fit(intervals: &[Interval], options: FitOptions<'_>) -> FitResult {
    let mut warnings = Vec::new();
    let mut result = FitResult {
        reference: None,
        intervals: intervals.len(),
        weights: None,
        capacity_units: None,
        r_squared: None,
        condition_number: None,
        warnings: Vec::new(),
    };
    if intervals.len() < options.min_intervals {
        warnings.push(format!(
            "only {} usable intervals, at least {} are needed for a trustworthy fit",
            intervals.len(),
            options.min_intervals
        ));
    }
    let y: Vec<f64> = intervals.iter().map(|i| i.delta_pct).collect();
    let mut kept: Vec<(Column, f64, Vec<f64>)> = Vec::new();
    for &column in options.columns {
        let raw: Vec<f64> = intervals.iter().map(|i| column.pick(&i.mix)).collect();
        let norm = dot(&raw, &raw).sqrt();
        if norm > 0.0 {
            kept.push((column, norm, raw.iter().map(|v| v / norm).collect()));
        } else {
            warnings.push(format!("no {column:?} usage in any interval, its weight is not fitted"));
        }
    }
    if kept.is_empty() || y.is_empty() {
        result.warnings = warnings;
        return result;
    }
    let cols: Vec<Vec<f64>> = kept.iter().map(|k| k.2.clone()).collect();
    let coef = nnls(&cols, &y);
    let predicted = |r: usize| -> f64 { cols.iter().zip(&coef).map(|(c, v)| c[r] * v).sum() };
    let rss: f64 = (0..y.len()).map(|r| (y[r] - predicted(r)).powi(2)).sum();
    let mean = y.iter().sum::<f64>() / y.len() as f64;
    let tss: f64 = y.iter().map(|v| (v - mean).powi(2)).sum();
    result.r_squared = (tss > 0.0).then(|| 1.0 - rss / tss);
    result.condition_number = condition_number(&cols);
    let collinear = match result.condition_number {
        None => {
            warnings.push("token types are collinear: the design is singular, weights cannot be separated".into());
            true
        }
        Some(c) if c > options.max_condition => {
            warnings.push(format!(
                "token types are collinear: condition number {c:.1} is over {}, weights cannot be separated",
                options.max_condition
            ));
            true
        }
        Some(_) => false,
    };
    let per_pct = |column: Column| -> f64 {
        kept.iter().zip(&coef).find(|(k, _)| k.0 == column).map_or(0.0, |(k, v)| v / k.1)
    };
    let errors = relative_errors(&cols, &coef, &y, rss);
    let determined: Vec<(Column, f64)> = kept
        .iter()
        .zip(&errors)
        .filter_map(|(k, e)| e.filter(|e| *e <= MAX_RELATIVE_ERROR).map(|e| (k.0, e)))
        .collect();
    let input_determined = determined.iter().any(|(c, _)| *c == Column::Input);
    let input = per_pct(Column::Input);
    if input <= 0.0 {
        warnings.push("fresh input is not determined by this data (no fitted effect), so weights relative to it are meaningless".into());
    } else if !input_determined {
        let shown = kept.iter().zip(&errors).find(|(k, _)| k.0 == Column::Input).and_then(|(_, e)| *e);
        warnings.push(match shown {
            Some(e) => format!("fresh input is not determined by this data (relative error {:.0}%), so weights relative to it are meaningless", e * 100.0),
            None => "fresh input is not determined by this data, so weights relative to it are meaningless".into(),
        });
    }
    if let Some((reference, _)) = determined.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
        let base = per_pct(*reference);
        let weights = determined.iter().map(|(c, _)| (c.name().to_string(), per_pct(*c) / base)).collect();
        result.reference = Some(ReferenceFit { column: reference.name().to_string(), capacity_units: 100.0 / base, weights });
    }
    let trustworthy = !collinear && intervals.len() >= options.min_intervals && input > 0.0 && input_determined;
    if trustworthy {
        result.weights = Some(UnitWeights {
            input: 1.0,
            cache_write: per_pct(Column::CacheWrite) / input,
            cache_read: per_pct(Column::CacheRead) / input,
            output: per_pct(Column::Output) / input,
            request: per_pct(Column::Request) / input,
            per_second: per_pct(Column::Seconds) / input,
        });
        result.capacity_units = Some(100.0 / input);
    }
    result.warnings = warnings;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
        }
    }

    fn mix(fresh: f64, write: f64, read: f64, output: f64) -> TokenMix {
        TokenMix { fresh, cache_write: write, cache_read: read, output, requests: 1.0, seconds: 1.0 }
    }

    fn synthetic(n: usize, truth: &UnitWeights, capacity: f64, noise: f64, spread: bool) -> Vec<Interval> {
        let mut rng = Lcg(42);
        (0..n)
            .map(|_| {
                let volume = 1.0 + rng.next() * 1_000_000.0;
                let m = if spread {
                    mix(volume * rng.next(), volume * rng.next() * 0.3, volume * rng.next() * 8.0, volume * rng.next() * 0.05)
                } else {
                    mix(volume * 0.03, volume * 0.01, volume * 0.96, volume * 0.01)
                };
                let exact = truth.units(&m) / capacity * 100.0;
                Interval { delta_pct: exact * (1.0 + noise * (rng.next() - 0.5)), mix: m }
            })
            .collect()
    }

    #[test]
    fn known_weights_are_recovered_from_independent_token_mixes() {
        let truth = UnitWeights::default();
        let result = fit(&synthetic(60, &truth, 650_000_000.0, 0.0, true), FitOptions::default());
        let w = result.weights.expect("weights");
        assert!((w.cache_write - 1.25).abs() < 1e-6, "{w:?}");
        assert!((w.cache_read - 0.1).abs() < 1e-6, "{w:?}");
        assert!((w.output - 5.0).abs() < 1e-6, "{w:?}");
        assert!((result.capacity_units.unwrap() / 650_000_000.0 - 1.0).abs() < 1e-6);
        assert!(result.r_squared.unwrap() > 0.999999);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    }

    #[test]
    fn one_percent_noise_stays_within_five_percent() {
        let truth = UnitWeights { input: 1.0, cache_write: 2.0, cache_read: 0.3, output: 4.0, request: 0.0, per_second: 0.0 };
        let result = fit(&synthetic(200, &truth, 1_000_000.0, 0.02, true), FitOptions::default());
        let w = result.weights.expect("weights");
        for (got, want) in [(w.cache_write, 2.0), (w.cache_read, 0.3), (w.output, 4.0)] {
            assert!((got / want - 1.0).abs() < 0.05, "{got} vs {want}");
        }
        assert!(result.r_squared.unwrap() > 0.99);
    }

    #[test]
    fn collinear_real_shaped_data_warns_and_gives_no_weights() {
        let truth = UnitWeights::default();
        let result = fit(&synthetic(16, &truth, 650_000_000.0, 0.0, false), FitOptions::default());
        assert!(result.weights.is_none());
        assert!(result.capacity_units.is_none());
        assert!(result.warnings.iter().any(|w| w.contains("only 16 usable intervals")), "{:?}", result.warnings);
        assert!(result.warnings.iter().any(|w| w.contains("collinear")), "{:?}", result.warnings);
    }

    #[test]
    fn collinear_data_warns_even_with_plenty_of_intervals() {
        let truth = UnitWeights::default();
        let result = fit(&synthetic(100, &truth, 650_000_000.0, 0.0, false), FitOptions::default());
        assert!(result.weights.is_none());
        assert!(result.warnings.iter().any(|w| w.contains("collinear")));
        assert!(!result.warnings.iter().any(|w| w.contains("usable intervals")));
    }

    #[test]
    fn too_few_intervals_warn_and_hold_back_the_weights() {
        let result = fit(&synthetic(10, &UnitWeights::default(), 1e6, 0.0, true), FitOptions::default());
        assert!(result.weights.is_none());
        assert!(result.warnings.iter().any(|w| w.contains("only 10 usable intervals")));
    }

    #[test]
    fn negative_least_squares_never_returns_a_negative_weight() {
        let mut rng = Lcg(7);
        let intervals: Vec<Interval> = (0..50)
            .map(|_| {
                let m = mix(rng.next() * 1e5, rng.next() * 1e5, rng.next() * 1e6, rng.next() * 1e4);
                Interval { delta_pct: (m.fresh + 3.0 * m.output) / 1e5, mix: m }
            })
            .collect();
        let result = fit(&intervals, FitOptions { min_intervals: 1, max_condition: 1e9, ..Default::default() });
        let w = result.weights.unwrap();
        assert!(w.cache_write >= 0.0 && w.cache_read >= 0.0 && w.output >= 0.0, "{w:?}");
        assert!((w.output - 3.0).abs() < 1e-6, "{w:?}");
    }

    fn reading(at: i64, pct: f64, status: &str, resets: i64) -> QuotaReading {
        QuotaReading {
            provider: "p".into(),
            window: "7d".into(),
            sampled_at_ms: at,
            used_pct: pct,
            remaining: None,
            limit_units: None,
            resets_at_ms: Some(resets),
            status: status.into(),
        }
    }

    fn request(at: i64, output: f64) -> RequestUse {
        RequestUse { completed_ms: at, mix: mix(0.0, 0.0, 0.0, output) }
    }

    fn real_shaped(n: usize) -> Vec<Interval> {
        let mut rng = Lcg(5);
        let truth = UnitWeights::default();
        let mut intervals = Vec::new();
        for _ in 0..n {
            let volume = 200_000.0 + rng.next() * 3_000_000.0;
            let jitter = |rng: &mut Lcg| 0.6 + rng.next() * 0.8;
            let m = mix(
                volume * 0.00002 * jitter(&mut rng),
                volume * 0.04 * jitter(&mut rng),
                volume * 0.95 * (0.9 + rng.next() * 0.2),
                volume * 0.01 * jitter(&mut rng),
            );
            let pct = truth.units(&m) / 650_000_000.0 * 100.0 * (1.0 + 0.1 * (rng.next() - 0.5));
            intervals.push(Interval { delta_pct: pct, mix: m });
        }
        intervals
    }

    #[test]
    fn real_shaped_data_with_tiny_fresh_input_gives_no_input_relative_weights_and_warns() {
        let result = fit(&real_shaped(120), FitOptions::default());
        println!("{result:?}");
        assert!(result.weights.is_none(), "{result:?}");
        assert!(result.capacity_units.is_none(), "{result:?}");
        assert!(result.warnings.iter().any(|w| w.contains("fresh input") && w.contains("not determined")), "{:?}", result.warnings);
    }

    #[test]
    fn real_shaped_data_reports_weights_relative_to_the_best_determined_column() {
        let result = fit(&real_shaped(120), FitOptions::default());
        let reference = result.reference.expect("reference");
        assert_eq!(reference.column, "cache_read");
        assert!(reference.capacity_units > 0.0);
        assert_eq!(reference.weights.get("cache_read"), Some(&1.0));
    }

    #[test]
    fn consumed_pct_sums_positive_deltas_and_restarts_after_each_reset() {
        let readings = [
            reading(1000, 10.0, "allowed", 5000),
            reading(2000, 30.0, "allowed", 5000),
            reading(5000, 0.0, crate::db::RESET_STATUS, 9000),
            reading(5500, 5.0, "allowed", 9000),
            reading(6000, 25.0, "allowed", 9000),
            reading(9000, 0.0, crate::db::RESET_STATUS, 13000),
            reading(9500, 2.5, "allowed", 13000),
            reading(9800, 1.0, "allowed", 13000),
            reading(9900, 4.0, "allowed", 13000),
        ];
        let got = consumed_pct(&readings);
        assert!((got - (20.0 + 5.0 + 20.0 + 2.5 + 3.0)).abs() < 1e-9, "{got}");
    }

    #[test]
    fn intervals_split_at_a_reset_and_recover_known_weights() {
        let mut rng = Lcg(9);
        let mut readings = Vec::new();
        let mut requests = Vec::new();
        let (mut at, mut pct, mut resets) = (1000i64, 0.0f64, 1_000_000i64);
        readings.push(reading(at, pct, "allowed", resets));
        for step in 0..120 {
            if step % 40 == 39 {
                at += 10;
                resets += 1_000_000;
                pct = 0.0;
                readings.push(reading(at, 0.0, crate::db::RESET_STATUS, resets));
            }
            at += 1000;
            let volume = 1.0 + rng.next() * 100_000.0;
            let m = mix(volume * rng.next(), volume * rng.next() * 0.3, volume * rng.next() * 8.0, volume * rng.next() * 0.05);
            pct += UnitWeights::default().units(&m) / 1_000_000.0 * 100.0;
            requests.push(RequestUse { completed_ms: at - 1, mix: m });
            readings.push(reading(at, pct, "allowed", resets));
        }
        let intervals = build_intervals(&readings, &requests);
        assert!(intervals.len() >= 117);
        let result = fit(&intervals, FitOptions::default());
        let w = result.weights.expect("weights");
        assert!((w.cache_write - 1.25).abs() < 1e-6, "{w:?}");
        assert!((w.cache_read - 0.1).abs() < 1e-6, "{w:?}");
        assert!((w.output - 5.0).abs() < 1e-6, "{w:?}");
        assert!((result.capacity_units.unwrap() - 1_000_000.0).abs() < 1.0);
    }

    #[test]
    fn intervals_skip_resets_clipped_readings_and_other_windows() {
        let readings = [
            reading(1000, 10.0, "allowed", 9000),
            reading(2000, 12.0, "allowed", 9000),
            reading(3000, 100.0, "rejected", 9000),
            reading(4000, 100.0, "rejected", 9000),
            reading(9000, 0.0, crate::db::RESET_STATUS, 19000),
            reading(9500, 1.0, "allowed", 19000),
            reading(9700, 2.0, "allowed", 29000),
        ];
        let requests = [request(1500, 10.0), request(1600, 5.0), request(2500, 7.0), request(9400, 3.0)];
        let intervals = build_intervals(&readings, &requests);
        assert_eq!(intervals.len(), 2);
        assert_eq!((intervals[0].delta_pct, intervals[0].mix.output), (2.0, 15.0));
        assert_eq!((intervals[1].delta_pct, intervals[1].mix.output), (1.0, 3.0));
    }

    #[test]
    fn a_request_on_the_boundary_belongs_to_the_later_interval_only() {
        let readings = [reading(1000, 1.0, "allowed", 9000), reading(2000, 2.0, "allowed", 9000), reading(3000, 3.0, "allowed", 9000)];
        let intervals = build_intervals(&readings, &[request(2000, 4.0), request(1000, 99.0)]);
        assert_eq!(intervals[0].mix.output, 4.0);
        assert_eq!(intervals[1].mix.output, 0.0);
    }
}
