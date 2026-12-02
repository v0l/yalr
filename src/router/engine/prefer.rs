use super::*;
use crate::api::public_models_math::price_of;
use crate::router::preference::{reorder, resolve, Preference, Stat, MIN_SPEED_SAMPLES};

const SPEED_TTL: Duration = Duration::from_secs(60);
const PRICE_TTL: Duration = Duration::from_secs(30);
const SPEED_WINDOW_MS: i64 = 24 * 3_600_000;

type Speeds = HashMap<(String, String), (Option<f64>, Option<f64>)>;

#[derive(Default)]
pub(crate) struct SpeedBoard {
    refreshed: Option<Instant>,
    by_route: Speeds,
    prices: HashMap<String, (Instant, HashMap<i64, f64>)>,
    pub(crate) refreshing: bool,
    pub(crate) refreshes: usize,
    #[cfg(test)]
    pub(crate) delay: Duration,
}

impl SpeedBoard {
    fn stale(&self) -> bool {
        self.refreshed.map_or(true, |t| t.elapsed() > SPEED_TTL)
    }
}

impl Router {
    fn schedule_speed_refresh(&self) {
        {
            let mut board = match self.speeds.try_write() {
                Ok(board) => board,
                Err(_) => return,
            };
            if !board.stale() || board.refreshing {
                return;
            }
            board.refreshing = true;
            board.refreshes += 1;
        }
        let speeds = self.speeds.clone();
        let db = self.db.clone();
        tokio::spawn(async move {
            #[cfg(test)]
            {
                let delay = speeds.read().await.delay;
                tokio::time::sleep(delay).await;
            }
            let since = chrono::Utc::now().timestamp_millis() - SPEED_WINDOW_MS;
            let rows = db.speed_rollup(since, MIN_SPEED_SAMPLES).await.unwrap_or_default();
            let by_route = rows
                .into_iter()
                .map(|r| ((r.provider, r.model.to_lowercase()), (r.tokens_per_second, r.ttft_ms)))
                .collect();
            let mut board = speeds.write().await;
            board.by_route = by_route;
            board.refreshed = Some(Instant::now());
            board.refreshing = false;
        });
    }

    async fn pool_prices(&self, model: &str, ids: &HashMap<String, i64>) -> HashMap<i64, f64> {
        let key = model.to_lowercase();
        if let Some((at, cached)) = self.speeds.read().await.prices.get(&key) {
            if at.elapsed() < PRICE_TTL {
                return cached.clone();
            }
        }
        let fresh = self.load_pool_prices(model, ids).await;
        self.speeds.write().await.prices.insert(key, (Instant::now(), fresh.clone()));
        fresh
    }

    async fn load_pool_prices(&self, model: &str, ids: &HashMap<String, i64>) -> HashMap<i64, f64> {
        let rows = self.db.list_model_pricings_by_name(model).await.unwrap_or_default();
        let fallback = rows.iter().find(|r| r.provider_id.is_none());
        let priced: Vec<(i64, crate::api::public_models_math::Price)> = ids
            .values()
            .filter_map(|id| {
                let row = rows.iter().find(|r| r.provider_id == Some(*id)).or(fallback)?;
                price_of(row).map(|p| (*id, p))
            })
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (_, p) in &priced {
            *counts.entry(p.currency.as_str()).or_default() += 1;
        }
        let Some(currency) = counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0))).map(|c| c.0.to_string())
        else {
            return HashMap::new();
        };
        priced
            .into_iter()
            .filter(|(_, p)| p.currency == currency)
            .map(|(id, p)| (id, p.input_per_1m + p.output_per_1m))
            .collect()
    }

    async fn stored_preference(&self, viewer: Option<i64>, model: &str) -> (Option<Preference>, Option<Preference>) {
        let Some(user) = viewer else { return (None, None) };
        let Ok(prefs) = self.db.routing_preferences(user).await else { return (None, None) };
        let per_model = prefs
            .models
            .iter()
            .find(|(m, _)| m.eq_ignore_ascii_case(model))
            .and_then(|(_, p)| Preference::from_setting(p));
        (per_model, prefs.default.as_deref().and_then(Preference::from_setting))
    }

    async fn preference_with_source(
        &self,
        viewer: Option<i64>,
        model: &str,
        requested: Option<Preference>,
    ) -> (Preference, &'static str) {
        let (per_model, default) = self.stored_preference(viewer, model).await;
        let source = if requested.is_some() {
            "request"
        } else if per_model.is_some() {
            "model"
        } else if default.is_some() {
            "user"
        } else {
            "default"
        };
        (resolve(requested, per_model, default), source)
    }

    pub(crate) async fn apply_preference(
        &self,
        model: &str,
        ids: &HashMap<String, i64>,
        viewer: Option<i64>,
        requested: Option<Preference>,
        session: Option<&SessionKey>,
        candidates: &mut Vec<Candidate>,
    ) -> Applied {
        let (preference, source) = self.preference_with_source(viewer, model, requested).await;
        let (prices, speeds) = match preference {
            Preference::Balanced => (HashMap::new(), None),
            Preference::Cheapest => (self.pool_prices(model, ids).await, None),
            Preference::Fastest | Preference::Latency => {
                self.schedule_speed_refresh();
                (HashMap::new(), Some(()))
            }
        };
        let board = self.speeds.read().await;
        let key = model.to_lowercase();
        let limits = self.provider_limits.read().unwrap().clone();
        let mut stats = Vec::with_capacity(candidates.len());
        for c in candidates.iter() {
            let name = c.provider.name();
            let mut stat = Stat::default();
            if let Some(id) = ids.get(name) {
                stat.price = prices.get(id).copied();
            }
            if speeds.is_some() {
                if let Some((tps, ttft)) = board.by_route.get(&(name.to_string(), key.clone())) {
                    stat.tokens_per_second = *tps;
                    stat.ttft_ms = *ttft;
                }
            }
            if let Some(limit) = limits.get(c.provider.slug()) {
                stat.at_capacity = self.metrics_store.get_in_flight(name).await >= *limit;
            }
            stats.push(stat);
        }
        let pin_name = session.and_then(|k| self.sticky.provider_for(k));
        let pinned = pin_name.as_ref().and_then(|pin| candidates.iter().position(|c| c.provider.name() == pin));
        let order = reorder(preference, &stats, pinned);
        let full: Vec<Skipped> = stats
            .iter()
            .zip(candidates.iter())
            .filter(|(s, _)| s.at_capacity)
            .map(|(_, c)| Skipped::new(c.provider.name(), "at max_concurrency"))
            .collect();
        let mut slots: Vec<Option<Candidate>> = std::mem::take(candidates).into_iter().map(Some).collect();
        *candidates = order.into_iter().filter_map(|i| slots[i].take()).collect();
        Applied {
            preference: PreferenceUsed { value: preference.as_str().to_string(), source: source.to_string() },
            pin: pin_name,
            at_capacity: full,
        }
    }
}

pub(crate) struct Applied {
    pub(crate) preference: PreferenceUsed,
    pub(crate) pin: Option<String>,
    pub(crate) at_capacity: Vec<Skipped>,
}
