import type { QuotaSnapshot } from '../types'

/** A quota window is exhausted when it is (or the next request would be) blocked. */
export function quotaExhausted(q: QuotaSnapshot): boolean {
  const pct = typeof q.used_pct === 'number' ? q.used_pct : null
  return (
    q.status === 'rejected' ||
    q.status === 'exceeded' ||
    q.status === 'rate_limited' ||
    (pct !== null && pct >= 100) ||
    (typeof q.remaining === 'number' && typeof q.limit === 'number' && q.limit > 0 && q.remaining <= 0)
  )
}

/** Percent consumed for a window, derived from used_pct or remaining/limit. */
export function quotaUsedPct(q: QuotaSnapshot): number | null {
  if (typeof q.used_pct === 'number') return Math.min(100, Math.max(0, q.used_pct))
  if (typeof q.remaining === 'number' && typeof q.limit === 'number' && q.limit > 0) {
    return Math.min(100, Math.max(0, ((q.limit - q.remaining) / q.limit) * 100))
  }
  return null
}

/** Severity ranking — exhausted windows always sort highest. */
function severity(q: QuotaSnapshot): number {
  if (quotaExhausted(q)) return Infinity
  return quotaUsedPct(q) ?? 0
}

export const EXTRA_USAGE_WINDOW = 'extra'

export function isExtraUsage(q: QuotaSnapshot): boolean {
  return q.window === EXTRA_USAGE_WINDOW
}

export function extraUsageAvailable(quotas: QuotaSnapshot[]): boolean {
  return quotas.some(q => isExtraUsage(q) && !quotaExhausted(q))
}

/** Pick the most-consumed window — the one most likely to throttle next. */
export function worstQuota(quotas?: QuotaSnapshot[] | null): QuotaSnapshot | null {
  if (!quotas || quotas.length === 0) return null
  const planExhausted = quotas.some(q => !isExtraUsage(q) && quotaExhausted(q))
  if (planExhausted && extraUsageAvailable(quotas)) return quotas.find(isExtraUsage) ?? null
  const plan = quotas.filter(q => !isExtraUsage(q))
  const candidates = plan.length > 0 ? plan : quotas
  return candidates.reduce((worst, q) => (severity(q) > severity(worst) ? q : worst))
}

function formatMinor(amount: number, currency: string, decimals: number): string {
  const value = amount / 10 ** decimals
  try {
    return new Intl.NumberFormat(undefined, { style: 'currency', currency, minimumFractionDigits: decimals, maximumFractionDigits: decimals }).format(value)
  } catch {
    return `${value.toFixed(decimals)} ${currency}`
  }
}

export function formatCredit(q: QuotaSnapshot): string | null {
  const c = q.credit
  if (!c) return null
  if (typeof c.balance_minor === 'number') {
    return `${formatMinor(c.balance_minor, c.currency, c.decimals)} left`
  }
  if (typeof c.limit_minor === 'number') {
    const left = Math.max(0, c.limit_minor - c.used_minor)
    return `${formatMinor(left, c.currency, c.decimals)} left of ${formatMinor(c.limit_minor, c.currency, c.decimals)}`
  }
  return `${formatMinor(c.used_minor, c.currency, c.decimals)} used`
}

/** Human-friendly window label. */
export function quotaWindowLabel(window?: string): string {
  if (!window) return 'quota'
  switch (window) {
    case '5h': return '5-hour'
    case '7d': return '7-day'
    case '7d_sonnet': return '7-day (Sonnet)'
    case '7d_opus': return '7-day (Opus)'
    case EXTRA_USAGE_WINDOW: return 'Extra usage'
    default: return window
  }
}

export function exhaustionText(q: QuotaSnapshot): string | null {
  if (typeof q.burn_pct_per_hour !== 'number') return null
  if (q.burn_pct_per_hour <= 0) return 'idle, no burn'
  const before = q.exhausts_hours_before_reset
  if (typeof before === 'number' && before > 0) return `exhausts ${formatHours(before)} before reset`
  if (typeof q.spare_pct_at_reset === 'number') return `lasts to reset, ${q.spare_pct_at_reset.toFixed(0)}% spare`
  return null
}

export function burnText(q: QuotaSnapshot): string | null {
  if (typeof q.burn_pct_per_hour !== 'number') return null
  return `${q.burn_pct_per_hour.toFixed(2)}%/h`
}

function formatHours(hours: number): string {
  if (hours < 1) return `${Math.max(1, Math.round(hours * 60))}m`
  if (hours < 48) return `${hours.toFixed(1)}h`
  return `${(hours / 24).toFixed(1)}d`
}

export function formatResetsIn(resetsAt?: number): string | null {
  if (!resetsAt) return null
  const ms = resetsAt - Date.now()
  if (ms <= 0) return 'now'
  const mins = Math.round(ms / 60000)
  if (mins < 60) return `${mins}m`
  const hrs = Math.floor(mins / 60)
  const rem = mins % 60
  if (hrs < 24) return rem ? `${hrs}h ${rem}m` : `${hrs}h`
  const days = Math.floor(hrs / 24)
  const remH = hrs % 24
  return remH ? `${days}d ${remH}h` : `${days}d`
}
