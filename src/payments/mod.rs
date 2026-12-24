pub mod balance;
pub mod account;
pub mod anonymous;
pub mod biller;
pub mod gateway;
pub mod guard;
pub mod instructions;
pub mod lnd;
pub mod pricing;
pub mod provider;
pub mod rates;
pub mod routstr;
#[cfg(test)]
mod failover_billing_tests;
#[cfg(test)]
mod settlement_tests;

use std::sync::Arc;
use crate::db::Database;
use crate::config::PaymentsConfig;
use provider::PaymentProvider;
use rates::BtcRates;

#[derive(Clone)]
pub struct PaymentsState {
    pub config: PaymentsConfig,
    pub balance_service: Arc<balance::BalanceService>,
    pub pricing_resolver: Arc<pricing::PricingResolver>,
    pub gateway: Option<Arc<gateway::GatewayService>>,
    pub lnd: Option<Arc<lnd::LndService>>,
    pub rates: Option<Arc<dyn BtcRates>>,
}

impl PaymentsState {
    pub async fn new(
        payments_config: PaymentsConfig,
        db: Arc<Database>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let balance_service = Arc::new(balance::BalanceService::new(db.clone()));
        let pricing_resolver = Arc::new(pricing::PricingResolver::new(
            db.clone(),
            payments_config.default_pricing.clone(),
        ));

        let selected = payments_config.validate()?;
        if selected == Some(provider::ProviderKind::Lnd) {
            let settings = payments_config.lnd.clone().expect("validated lnd section");
            let service = Arc::new(lnd::LndService::connect(settings, db.clone()).await?);
            lnd::spawn_watcher(service.clone());
            let rates = gateway_rate_source(payments_config.gateway.clone(), gateway::GatewaySecrets::from_env(), db.clone());
            tracing::info!(network = %service.settings.network, rate_source = rates.is_some(), "Lightning top-ups through LND enabled; card payments need payments.gateway");
            return Ok(Self { config: payments_config, balance_service, pricing_resolver, gateway: None, lnd: Some(service), rates });
        }

        let gateway = match payments_config.gateway.clone() {
            None => None,
            Some(settings) => match gateway::GatewaySecrets::from_env() {
                Some(secrets) => {
                    let service = Arc::new(gateway::GatewayService::new(settings, secrets, db.clone())?);
                    gateway::spawn_runner(service.clone());
                    tracing::info!(mode = service.mode(), "Payment gateway enabled");
                    Some(service)
                }
                None => {
                    tracing::warn!("payments.gateway is configured but GATEWAY_API_KEY or GATEWAY_WEBHOOK_SECRET is missing, top-ups disabled");
                    None
                }
            },
        };

        let rates = gateway.clone().map(|service| service as Arc<dyn BtcRates>);
        Ok(Self { config: payments_config, balance_service, pricing_resolver, gateway, lnd: None, rates })
    }

    pub fn btc_rates(&self) -> Option<Arc<dyn BtcRates>> {
        self.rates.clone()
    }

    pub async fn btc_rate(&self, currency: &str) -> Option<f64> {
        self.btc_rates()?.btc_rate(currency).await
    }

    pub fn provider(&self) -> Option<Arc<dyn PaymentProvider>> {
        if let Some(lnd) = self.lnd.clone() {
            return Some(lnd as Arc<dyn PaymentProvider>);
        }
        self.gateway.clone().map(|g| g as Arc<dyn PaymentProvider>)
    }
}

fn gateway_rate_source(settings: Option<crate::config::GatewaySettings>, secrets: Option<gateway::GatewaySecrets>, db: Arc<Database>) -> Option<Arc<dyn BtcRates>> {
    let Some(settings) = settings.filter(|s| !s.url.trim().is_empty()) else {
        return None;
    };
    let Some(secrets) = secrets else {
        tracing::warn!("payments.gateway is configured but GATEWAY_API_KEY or GATEWAY_WEBHOOK_SECRET is missing, BTC rates unavailable");
        return None;
    };
    match gateway::GatewayService::new(settings, secrets, db) {
        Ok(service) => Some(Arc::new(service)),
        Err(error) => {
            tracing::warn!(%error, "payments.gateway could not start for BTC rates");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GatewaySettings;
    use crate::payments::gateway::fake::{FakeGateway, WEBHOOK_SECRET};
    use crate::payments::gateway::GatewaySecrets;
    use crate::payments::rates::BtcRates;

    fn secrets() -> GatewaySecrets {
        GatewaySecrets { api_key: "pgw_test".into(), webhook_secret: WEBHOOK_SECRET.into() }
    }

    #[tokio::test]
    async fn a_configured_gateway_is_the_rate_source() {
        let fake = FakeGateway::start().await;
        fake.state.lock().unwrap().btc_usd = Some(100_000.0);
        let db = Arc::new(Database::test().await);
        let settings = GatewaySettings { url: fake.url.clone(), sandbox: true, ..Default::default() };
        let rates = gateway_rate_source(Some(settings), Some(secrets()), db).expect("gateway rate source");
        assert_eq!(rates.btc_rate("USD").await, Some(100_000.0));
        assert_eq!(rates.btc_rate("EUR").await, Some(90_000.0));
        assert_eq!(fake.state.lock().unwrap().rate_calls, 1);
    }

    #[tokio::test]
    async fn no_gateway_section_and_no_secrets_give_no_rate_source() {
        let db = Arc::new(Database::test().await);
        assert!(gateway_rate_source(None, Some(secrets()), db.clone()).is_none());
        let settings = GatewaySettings { url: "https://pay.example".into(), sandbox: true, ..Default::default() };
        assert!(gateway_rate_source(Some(settings.clone()), None, db.clone()).is_none());
        let blank = GatewaySettings { url: " ".into(), ..Default::default() };
        assert!(gateway_rate_source(Some(blank), Some(secrets()), db).is_none());
    }
}
