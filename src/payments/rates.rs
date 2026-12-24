use async_trait::async_trait;

#[async_trait]
pub trait BtcRates: Send + Sync {
    async fn btc_rate(&self, currency: &str) -> Option<f64>;
}
