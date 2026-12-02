import type { MetricsSnapshot, QuotaSnapshot } from '../types'
import { quotaUsedPct } from './quota'

export const QUOTA_PREFIX = 'quota|'

export type QuotaGroup = '5h' | '7d' | 'other'

export const QUOTA_GROUPS: { id: QuotaGroup; title: string }[] = [
  { id: '5h', title: 'Quota Usage % 5h' },
  { id: '7d', title: 'Quota Usage % 7d' },
  { id: 'other', title: 'Quota Usage % other' },
]

export function quotaGroup(window: string): QuotaGroup {
  if (window.startsWith('5h')) return '5h'
  if (window.startsWith('7d')) return '7d'
  return 'other'
}

export function quotaKey(provider: string, window: string): string {
  return `${QUOTA_PREFIX}${provider}|${window}`
}

export function parseQuotaKey(key: string): { provider: string; window: string } {
  const [provider, window] = key.slice(QUOTA_PREFIX.length).split('|')
  return { provider, window }
}

export function quotaLineName(key: string): string {
  const { provider, window } = parseQuotaKey(key)
  return `${provider} ${window}`
}

function windowsOf(h: { quota?: QuotaSnapshot; quotas?: QuotaSnapshot[] }): QuotaSnapshot[] {
  if (h.quotas && h.quotas.length > 0) return h.quotas
  return h.quota ? [h.quota] : []
}

function wasReset(prev: { pct: number; resetsAt?: number } | undefined, pct: number, resetsAt?: number): boolean {
  if (!prev) return false
  if (pct < prev.pct) return true
  return prev.resetsAt !== undefined && resetsAt !== undefined && resetsAt !== prev.resetsAt && pct <= prev.pct
}

export function quotaSeries(hist: MetricsSnapshot[], selP: string | null): Record<string, number | null>[] {
  const last = new Map<string, { pct: number; resetsAt?: number }>()
  return hist.map(snap => {
    const out: Record<string, number | null> = {}
    for (const h of snap.provider_health ?? []) {
      if (selP && h.provider !== selP) continue
      for (const q of windowsOf(h)) {
        const pct = quotaUsedPct(q)
        if (pct === null) continue
        const key = quotaKey(h.provider, q.window ?? 'quota')
        out[key] = wasReset(last.get(key), pct, q.resets_at) ? null : pct
        last.set(key, { pct, resetsAt: q.resets_at })
      }
    }
    return out
  })
}
