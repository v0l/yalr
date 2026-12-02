export interface UnitWeights {
  input: number
  cache_write: number
  cache_read: number
  output: number
  request: number
  per_second: number
}

export interface UnitWeightsView extends UnitWeights {
  is_default: boolean
}

export interface QuotaFitReference {
  column: string
  capacity_units: number
  weights: Record<string, number>
}

export interface QuotaFit {
  reference?: QuotaFitReference | null
  slug: string
  window: string
  days: number
  readings: number
  intervals: number
  weights: UnitWeights | null
  capacity_units: number | null
  r_squared: number | null
  condition_number: number | null
  warnings: string[]
}

export interface QuotaCostRow {
  provider: string
  model: string
  requests: number
  fresh_tokens: number
  cache_write_tokens: number
  cache_read_tokens: number
  output_tokens: number
  list_cost_usd_micro: number
  quota_units: number
  window_pct: number
  metered_requests: number
  cost_usd_per_pct: number | null
  units_per_pct: number | null
  window_readings?: number
  na_reason?: string | null
}

export interface QuotaCostReport {
  window: string
  days: number
  rows: QuotaCostRow[]
}
