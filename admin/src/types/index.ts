export interface Provider {
  id: number
  name: string
  slug: string
  base_url: string
  provider_type: string
  owner_user_id?: number | null
  owner_username?: string | null
  status?: import('./verification').ProviderStatus
  status_reason?: string | null
  status_locked?: boolean
  is_reference?: boolean
  max_concurrency?: number | null
  verifications?: import('./verification').VerificationSummary[]
  created_at: string
  updated_at: string
  health?: ProviderHealthEntry
  payment_options: PaymentOption[]
  is_oauth?: boolean
  oauth?: OAuthStatus
  client_version?: string
  default_client_version?: string
  extra_body?: Record<string, unknown>
}

export interface OAuthStatus {
  connected: boolean
  expires_at?: number
  expired: boolean
}

/** OAuth subscription provider kinds the server can connect. */
export type OAuthProviderKind = 'anthropic' | 'openai'

export interface OAuthStartResponse {
  authorize_url: string
  state: string
  instructions: string
}

export interface OAuthCompleteResponse {
  id: number
  name: string
  slug: string
  provider_type: string
}

export interface ProviderFormData {
  name: string
  slug: string
  base_url: string
  api_key: string
  provider_type: string
  client_version?: string
  extra_body?: string
  owner_user_id?: number | null
  max_concurrency?: string
}

export interface PaymentOption {
  currency: 'msats' | 'sats' | 'usd_micro'
  payment_method: 'lightning' | 'redirect' | 'manual' | 'payment_link'
}

export interface TopupRequest {
  amount: number
  currency: 'msats' | 'sats' | 'usd_micro'
  preferred_method?: 'lightning' | 'redirect' | 'manual' | 'payment_link'
}

export interface Model {
  id: string
  object: string
  created: number
  owned_by: string
  /// Pricing per RIP-05 (present when payments enabled)
  pricing?: ModelPricingInfo
  context_length?: number
  max_output_tokens?: number
  architecture?: {
    input_modalities?: string[]
    output_modalities?: string[]
  }
}

export interface ModelPricingInfo {
  prompt: number
  completion: number
  cache_read: number
  cache_write: number
  request: number
  unit: string
}

export interface ProviderMetricsSummary {
  provider: string
  p90_tokens_per_second: number | null
  p90_input_tokens_per_second: number | null
  p90_ttft_ms: number | null
  avg_latency_ms: number | null
  success_rate: number | null
  health_state: string | null
  consecutive_failures: number | null
  in_flight: number | null
  max_concurrency: number | null
  backoff_ms: number | null
  load_score: number | null
  available: boolean | null
  health?: ProviderHealthEntry
}

export interface HealthReason {
  cause: string
  fault_ratio: number
  attempts: number
  provider_faults: number
  unknown_faults: number
  request_faults: number
  capped_faults: number
  consecutive_provider_faults: number
  probe_passes: number
  probe_passes_needed: number
  recent_faults: { ago_ms: number; attribution: 'provider' | 'request' | 'unknown'; message: string }[]
}

export interface ProviderHealthEntry {
  provider: string
  health_state: string
  consecutive_failures: number
  in_flight: number
  max_concurrency: number | null
  load_score: number | null
  backoff_ms: number
  available: boolean
  last_failure_ago_ms: number | null
  rate_limited: boolean
  reason?: HealthReason
  balance?: CurrencyAmount
  /** Most-consumed quota window ("first to stop"), for compact display. */
  quota?: QuotaSnapshot
  /** All enforced quota windows, for the detail modal. */
  quotas?: QuotaSnapshot[]
}

export interface QuotaSnapshot {
  remaining?: number
  limit?: number
  used_pct?: number
  resets_at?: number
  window?: string
  status?: string
  credit?: QuotaCredit
  burn_pct_per_hour?: number
  burn_1h_pct_per_hour?: number
  burn_6h_pct_per_hour?: number
  burn_window_pct_per_hour?: number
  exhausts_at_ms?: number
  exhausts_hours_before_reset?: number
  spare_pct_at_reset?: number
  exhaustion_warning?: boolean
}

export interface QuotaCredit {
  currency: string
  decimals: number
  used_minor: number
  limit_minor?: number
  balance_minor?: number
}

export interface CurrencyAmount {
  currency: 'msats' | 'sats' | 'usd_micro'
  amount: number
}

export interface HealthOverviewResponse {
  providers: ProviderHealthEntry[]
  provider_count: number
  unhealthy_count: number
  degraded_count: number
}

export interface MetricsSnapshotEntry {
  provider: string
  model: string
  p50_ttft_ms: number | null
  p90_ttft_ms: number | null
  p50_output_tps: number | null
  p90_output_tps: number | null
  p50_input_tps: number | null
  p90_input_tps: number | null
  avg_latency_ms: number | null
  success_rate: number | null
}

export interface ProviderHealthSnapshot {
  provider: string
  balance?: CurrencyAmount
  quota?: QuotaSnapshot
  quotas?: QuotaSnapshot[]
}

export interface MetricsSnapshot {
  timestamp_ms: number
  providers: MetricsSnapshotEntry[]
  provider_health?: ProviderHealthSnapshot[]
}

export interface MetricsResponse {
  providers: ProviderMetricsSummary[]
  recent_events: Record<string, unknown>[]
  total_requests: number
  total_successes: number
  total_failures: number
}

// WebSocket real-time metrics event types (matching Rust backend)

export interface WsProviderMetrics {
  provider: string
  model: string
  timestamp_ms: number
  event: WsMetricsEvent
  user?: MetricsUser | null
}

export interface MetricsUser {
  id?: number | null
  name?: string | null
  api_key_id?: number | null
  api_key_name?: string | null
}

export type WsMetricsEvent =
  | { TTFT: number }
  | { OutputTokensPerSecond: number }
  | { InputTokensPerSecond: number }
  | { TotalLatency: number }
  | { InputTokens: number }
  | { CachedInputTokens: number }
  | { CacheWriteInputTokens: number }
  | { OutputTokens: number }
  | 'Success'
  | { Failure: WsFailureDetails }
  | { ProviderLoad: { in_flight: number; max_concurrency: number | null } }
  | { Balance: CurrencyAmount }
  | { Quota: QuotaSnapshot[] }

export interface WsFailureDetails {
  error_type: 'RateLimit' | 'ServerError' | 'Timeout' | 'Authentication' | 'NotFound' | 'Other'
  error_code: string | null
  error_message: string
  retry_after_ms: number | null
  status_code: number | null
}

export interface WsLagMessage {
  type: 'lag'
  skipped: number
}

export interface HealthResponse {
  status: string
  timestamp: number
}

export interface ProviderCreateRequest {
  name: string
  slug: string
  base_url: string
  api_key: string
  provider_type: string
  extra_body?: Record<string, unknown>
}

export interface ProviderUpdateRequest {
  name?: string
  slug?: string
  base_url?: string
  api_key?: string
  provider_type?: string
  client_version?: string
  extra_body?: Record<string, unknown>
  owner_user_id?: number | null
  max_concurrency?: number | null
}

export interface ModelSyncReport {
  model_name: string
  provider_name: string
  discrepancies: ModelDiscrepancy[]
  is_synced: boolean
}

export interface ModelDiscrepancy {
  field: string
  database_value: string | null
  api_value: string | null
  severity: 'info' | 'warning' | 'error'
}

export interface ApiKey {
  id: number
  name: string
  key?: string
  last_four: string
  created_at: string
  expires_at: string | null
  is_active?: boolean
}

export interface ApiKeyUsage {
  requests: number
  prompt_tokens: number
  completion_tokens: number
  cached_tokens: number
  cache_write_tokens: number
  cost_msat: number
}

export interface ModelUsage extends ApiKeyUsage {
  model: string
}

export interface HourUsage extends ApiKeyUsage {
  hour: string
}

export interface UsageReport {
  hours: number
  total: ApiKeyUsage
  by_model: ModelUsage[]
  by_hour: HourUsage[]
}

export interface ApiKeyListItem {
  usage: ApiKeyUsage
  id: number
  name: string
  last_four: string
  created_at: string
  expires_at: string | null
  is_active: boolean
}

export interface ProviderMetrics {
  p90_ttft_ms: number | null
  p90_output_tokens_per_second: number | null
  p90_input_tokens_per_second: number | null
  avg_latency_ms: number | null
  success_rate: number | null
}

export interface RouterConfigProvider {
  name: string
  slug: string
  base_url: string
  list_url: string
  metrics: ProviderMetrics
}

export interface RoutingConfig {
  name: string
  strategy: string
  providers: RouterConfigProvider[]
  provider_count: number
}

export interface RouterConfig {
  routing_configs: RoutingConfig[]
}

export interface RoutingConfigProvider {
  id: number
  routing_config_id: number
  kind: 'provider' | 'config'
  provider_id?: number
  provider_name?: string
  provider_slug?: string
  config_id?: number
  config_name?: string
  model: string | null
  weight: number
  is_active: boolean
  extra_body?: Record<string, unknown>
  created_at: string
  updated_at: string
}

export interface RoutingConfigFull {
  id: number
  name: string
  strategy: string
  health_check_enabled: boolean
  health_check_interval_seconds: number
  health_check_timeout_seconds: number
  owner_user_id?: number | null
  created_at: string
  updated_at: string
  input_modalities?: Modality[]
  output_modalities?: Modality[]
  quota_tiebreak?: boolean
  quota_warn_hours?: number | null
  providers: RoutingConfigProvider[]
}

export type Modality = 'text' | 'image' | 'audio' | 'video'

export interface RoutingConfigCreateRequest {
  name: string
  strategy: string
  health_check_enabled: boolean
  health_check_interval_seconds: number
  health_check_timeout_seconds: number
  input_modalities: Modality[]
  output_modalities: Modality[]
  quota_tiebreak?: boolean
  quota_warn_hours?: number
}

export interface RoutingConfigUpdateRequest {
  name?: string
  strategy?: string
  health_check_enabled?: boolean
  health_check_interval_seconds?: number
  health_check_timeout_seconds?: number
  input_modalities?: Modality[]
  output_modalities?: Modality[]
  quota_tiebreak?: boolean
  quota_warn_hours?: number
}

export interface RoutingConfigProviderCreateRequest {
  routing_config_id: number
  provider_id?: number
  config_id?: number
  model: string | null
  weight: number
  is_active: boolean
  extra_body?: Record<string, unknown>
}

export interface RoutingConfigProviderUpdateRequest {
  model?: string | null
  weight?: number
  is_active?: boolean
  extra_body?: Record<string, unknown>
}

export interface ProviderListItem {
  id: number
  name: string
  slug: string
  base_url: string
  owner_user_id?: number | null
  owner_username?: string | null
  status?: import('./verification').ProviderStatus
}

export interface User {
  id: number
  username: string | null
  display_name?: string
  picture?: string | null
  nip05?: string | null
  external_id: string | null
  user_type: 'internal' | 'nostr' | 'oauth'
  is_admin: boolean
  created_at: string
  updated_at: string
  balance_msat?: number
}

export interface CreateUserRequest {
  username?: string
  password?: string
  external_id?: string
  user_type: 'internal' | 'nostr' | 'oauth'
  is_admin: boolean
}

export interface UpdateUserRequest {
  username?: string
  password?: string
  is_admin?: boolean
}

export interface UserApiKeyListItem {
  usage: ApiKeyUsage
  id: number
  name: string
  last_four: string
  created_at: string
  expires_at: string | null
  is_active: boolean
}

export interface UserDetailResponse {
  user: User
  api_keys: UserApiKeyListItem[]
}

// ── Payments / Balance ────────────────────────────────────────────────

export interface UserBalanceEntry {
  id: number
  user_id: number
  balance_msat: number
  lifetime_deposited_msat: number
  created_at: string
  updated_at: string
  username: string
  currencies?: { currency: string; balance_milli: number; lifetime_deposited_milli: number }[]
}

export interface BalanceTransaction {
  id: number
  user_id: number
  amount_msat: number
  currency: string
  amount_milli: number
  transaction_type: string
  reference_id: string | null
  metadata: string | null
  created_at: string
}

export interface UserBalanceDetail {
  user_id: number
  balance_msat: number
  lifetime_deposited_msat: number
  transactions: BalanceTransaction[]
}

// ── Model Access Control ─────────────────────────────────────────────

export interface UserModelPermission {
  id: number
  user_id: number
  model: string
  allow: boolean
  created_at: string
  updated_at: string
}

export interface CreateUserModelPermission {
  user_id: number
  model: string
  allow: boolean
}

export interface DeleteUserModelPermissionResponse {
  message: string
  user_id: number
  model: string
}

export type GatewayPaymentStatus = 'pending' | 'completed' | 'failed' | 'cancelled' | 'expired'

export interface GatewayPayment {
  id: number
  public_id: string
  gateway_payment_id: string | null
  user_id: number
  kind: string
  purpose: string | null
  currency: string
  amount_milli: number
  status: GatewayPaymentStatus
  bolt11: string | null
  payment_hash: string | null
  pay_url: string | null
  failure_reason: string | null
  created_at: string
  updated_at: string
  expires_at: string | null
  completed_at: string | null
}

export interface GatewayPaymentWithUser extends GatewayPayment {
  username: string
}

// Payment Instruction Types for Top-up
export interface TopupResponse {
  provider: {
    slug: string
    name: string
  }
  instruction: PaymentInstruction
  message?: string
}

export type PaymentInstruction =
  | LightningBolt11Instruction
  | RedirectInstruction
  | ManualInstruction
  | PaymentLinkInstruction

export interface LightningBolt11Instruction {
  type: 'lightning_bolt11'
  bolt11: string
  payment_hash: string
  amount_sats: number
  amount_msat: number
  memo?: string
  expires_at?: number // Unix timestamp
  invoice_id?: number
}

export interface RedirectInstruction {
  type: 'redirect'
  url: string
  amount_usd?: number
  session_token?: string
}

export interface ManualInstruction {
  type: 'manual'
  instructions: string
  amount_usd?: number
  reference_code?: string
}

export interface PaymentLinkInstruction {
  type: 'payment_link'
  url: string
  amount_usd?: number
  label?: string
}

export type BalanceAdjustKind = 'credit' | 'debit'

export interface AdjustBalanceRequest {
  user_id: number
  currency: string
  amount_milli: number
  reason?: string
}

export interface AdjustBalanceResponse {
  success: boolean
  user_id: number
  currency: string
  amount_milli: number
  new_balance_milli: number
  reason: string
}

export interface CurrencyOption {
  code: string
  milli_per_unit: number
}

export interface ModelPricingEntry {
  id: number
  model_name: string
  is_advertised: boolean
  is_free: boolean
  price_per_1m_input_sats: number | null
  price_per_1m_output_sats: number | null
  price_per_1m_cache_read_sats: number | null
  price_per_1m_cache_write_sats: number | null
  price_per_request_sats: number | null
  context_window: number | null
  max_output_tokens: number | null
  currency: string
  price_per_1m_input_milli: number | null
  price_per_1m_output_milli: number | null
  price_per_1m_cache_read_milli: number | null
  price_per_1m_cache_write_milli: number | null
  price_per_request_milli: number | null
  owner_user_id: number | null
  owner_username: string | null
  provider_id: number | null
  provider_slug: string | null
  created_at: string
  updated_at: string
}

export interface FiatPriceFields {
  price_per_1m_input_milli?: number | null
  price_per_1m_output_milli?: number | null
  price_per_1m_cache_read_milli?: number | null
  price_per_1m_cache_write_milli?: number | null
  price_per_request_milli?: number | null
}

export interface ModelPricingCreateRequest extends FiatPriceFields {
  model_name: string
  provider_slug?: string | null
  currency?: string
  is_advertised: boolean
  is_free: boolean
  price_per_1m_input_sats?: number | null
  price_per_1m_output_sats?: number | null
  price_per_1m_cache_read_sats?: number | null
  price_per_1m_cache_write_sats?: number | null
  price_per_request_sats?: number | null
  context_window?: number | null
  max_output_tokens?: number | null
}

export interface ModelPricingUpdateRequest extends FiatPriceFields {
  currency?: string
  is_advertised?: boolean
  is_free?: boolean
  price_per_1m_input_sats?: number | null
  price_per_1m_output_sats?: number | null
  price_per_1m_cache_read_sats?: number | null
  price_per_1m_cache_write_sats?: number | null
  price_per_request_sats?: number | null
  context_window?: number | null
  max_output_tokens?: number | null
}

export interface RequestLogSummary {
  id: number
  request_id: string
  started_at_ms: number
  model: string
  stream: boolean
  provider: string | null
  status: string
  error: string | null
  attempts: number
  user_name: string | null
  api_key_id: number | null
  api_key_name: string | null
  client_ip: string | null
  headers_ms: number | null
  first_event_ms: number | null
  first_thinking_ms: number | null
  first_text_ms: number | null
  total_ms: number | null
  prompt_tokens: number | null
  completion_tokens: number | null
  cached_tokens: number | null
  cache_write_tokens: number | null
  weighted_input_tokens: number | null
  message_count: number | null
  first_diverging_message: number | null
  previous_request_id: string | null
  endpoint: string
  cost_msat: number | null
  failover_note: string | null
}

export interface RequestLogAttempt {
  provider: string
  upstream_url: string | null
  upstream_status: number | null
  error: string | null
  at_ms: number
}

export type HeaderPairs = [string, string][]

export interface RequestLogSelection {
  strategy: string
  preference: { value: string; source: string } | null
  pinned: boolean
  skipped: { provider: string; reason: string }[]
  position: number
}

export interface RequestLogDetail extends RequestLogSummary {
  user_id: number | null
  upstream_url: string | null
  upstream_status: number | null
  finish_reason: string | null
  system_hash: string | null
  tools_hash: string | null
  request_bytes: number | null
  response_bytes: number | null
  client_headers_parsed: HeaderPairs | null
  upstream_request_headers_parsed: HeaderPairs | null
  upstream_response_headers_parsed: HeaderPairs | null
  attempt_log_parsed: RequestLogAttempt[] | null
  selection_parsed: RequestLogSelection | null
  message_hashes_parsed: string[] | null
  has_bodies: boolean
  previous_log_id: number | null
}

export interface RequestLogBodies {
  client_request: unknown
  upstream_request: unknown
  response: unknown
}

export interface RequestLogQuery {
  limit?: number
  before?: number
  model?: string
  status?: string
  user_id?: number
  api_key_id?: number
  endpoint?: string
}

export interface FailoverPenaltyTotal {
  day: string
  failed_provider: string
  currency: string
  requests: number
  penalty_milli: number
  platform_milli: number
}
