import type { Model, Provider, RequestLogDetail } from '@/types'
import type { ProviderStats } from '@/types/providerStats'
import type { MyApiKey, VerificationDetail } from '@/types/verification'
import type { RoutingSettings } from '@/api/routingApi'

export const apiKeys: MyApiKey[] = [
  { id: 1, name: 'production backend worker key', last_four: 'a1b2', created_at: '2025-01-01T00:00:00Z', expires_at: null, is_active: true },
  { id: 2, name: 'staging', last_four: 'c3d4', created_at: '2025-01-02T00:00:00Z', expires_at: null, is_active: false },
]

export const routingSettings: RoutingSettings = {
  default: 'balanced',
  models: [
    { model: 'anthropic/claude-sonnet-4.5-20250929', preference: 'cheapest' },
    { model: 'openai/gpt-4.1-mini', preference: 'fastest' },
  ],
}

export const models: Model[] = [
  {
    id: 'anthropic/claude-sonnet-4.5-20250929', object: 'model', created: 0, owned_by: 'anthropic', context_length: 200000,
    architecture: { input_modalities: ['text', 'image'], output_modalities: ['text'] },
    pricing: { prompt: 3000, completion: 15000, cache_read: 300, cache_write: 3750, request: 0, unit: 'sats' },
  },
  {
    id: 'openai/gpt-4.1-mini', object: 'model', created: 0, owned_by: 'openai', context_length: 1000000,
    pricing: { prompt: 400, completion: 1600, cache_read: 100, cache_write: 0, request: 1, unit: 'sats' },
  },
]

export const providerStats: ProviderStats = {
  slug: 'alpha',
  name: 'Alpha provider',
  base_url: 'https://api.alpha.example.com/v1',
  owner_user_id: 7,
  days: 30,
  traffic: { requests: 1200, failures: 12, prompt_tokens: 900000, completion_tokens: 400000, cached_tokens: 100000, avg_ttft_ms: 420, output_tokens_per_second: 55.5 },
  models: [
    { model: 'anthropic/claude-sonnet-4.5-20250929', requests: 800, completion_tokens: 300000, output_tokens_per_second: 60.1 },
    { model: 'openai/gpt-4.1-mini', requests: 400, completion_tokens: 100000, output_tokens_per_second: null },
  ],
  earnings: [{ currency: 'sats', earned_milli: 123000, requests: 1200 }],
}

export const providerList: { providers: Provider[] } = {
  providers: [{
    id: 1, name: 'Alpha provider', slug: 'alpha', base_url: 'https://api.alpha.example.com/v1', provider_type: 'openai',
    owner_user_id: 7, status: 'approved', created_at: '2025-01-01T00:00:00Z', updated_at: '2025-01-01T00:00:00Z',
    payment_options: [], verifications: [],
  }],
}

export const verifications: VerificationDetail[] = [{
  run_id: 'run-1', model: 'anthropic/claude-sonnet-4.5-20250929', outcome: 'passed', passed: true, reason: null, scores: null,
  reference_provider_id: 2, checked_at: '2025-01-03T00:00:00Z',
  results: [
    { id: 'probe-one', fixed: true, prompt: 'p', output: 'The quick brown fox jumps over the lazy dog and keeps running far away', reference_output: 'r', prefix_score: 48, logprob_gap: 0.2, divergence: 1.5, prompt_tokens: 12, reference_prompt_tokens: 12, task_passed: true, error: null },
    { id: 'probe-two', fixed: false, prompt: 'p', output: 'o', reference_output: 'r', prefix_score: 3, logprob_gap: null, divergence: 6.2, prompt_tokens: 14, reference_prompt_tokens: 13, task_passed: false, error: null },
  ],
}]

export const requestLogDetail: RequestLogDetail = {
  id: 1, request_id: 'req_0123456789abcdef0123456789abcdef', started_at_ms: 1735689600000, model: 'anthropic/claude-sonnet-4.5-20250929',
  stream: true, provider: 'alpha', status: 'ok', error: null, attempts: 2, user_name: 'kieran', api_key_id: 1, api_key_name: 'production',
  client_ip: '203.0.113.7', headers_ms: 120, first_event_ms: 400, first_thinking_ms: null, first_text_ms: 450, total_ms: 3200,
  prompt_tokens: 1200, completion_tokens: 300, cached_tokens: 100, cache_write_tokens: 0, weighted_input_tokens: 1100,
  message_count: 4, first_diverging_message: null, previous_request_id: null, endpoint: '/v1/chat/completions', cost_msat: 5000, failover_note: null,
  user_id: 7, upstream_url: 'https://api.alpha.example.com/v1/chat/completions', upstream_status: 200, finish_reason: 'stop',
  system_hash: 'abc', tools_hash: null, request_bytes: 4000, response_bytes: 9000,
  client_headers_parsed: [['content-type', 'application/json']], upstream_request_headers_parsed: [], upstream_response_headers_parsed: [],
  selection_parsed: null,
  attempt_log_parsed: [
    { provider: 'beta', upstream_url: 'https://api.beta.example.com/v1', upstream_status: 503, error: 'upstream returned 503 service unavailable from the pool behind the balancer', at_ms: 300 },
    { provider: 'alpha', upstream_url: 'https://api.alpha.example.com/v1', upstream_status: 200, error: null, at_ms: 900 },
  ],
  message_hashes_parsed: null, has_bodies: false, previous_log_id: null,
}
